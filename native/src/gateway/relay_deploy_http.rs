//! Relay deployment (Vercel, Netlify, Cloudflare Workers, Deno Deploy) and relay ping HTTP transport.
//! Reuses shared pure-Rust base64 and multipart builders with strict header/path validation.
//! Never forwards credentials across redirects or retries a transport failure here.
use super::compatible_exit::Exit;
use super::deepai_http::decode_base64;
use super::zai_mail_http::{MultipartPart, build_multipart};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    PlatformApi,
    RelayVerify,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    method: Option<String>,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    body_base64: Option<String>,
    multipart: Option<Vec<MultipartPart>>,
}

fn allowed_platform_path(path: &str) -> bool {
    [
        "/v9/projects",
        "/v13/deployments",
        "/v2/teams",
        "/api/v1/sites",
        "/api/v1/accounts/",
        "/api/v1/deploys/",
        "/client/v4/accounts/",
        "/v2/apps",
        "/v2/revisions/",
    ]
    .iter()
    .any(|prefix| path.starts_with(*prefix))
}

impl Transport {
    fn validate(&self, url: &Url) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        let body_kinds = usize::from(self.body.is_some())
            + usize::from(self.body_base64.is_some())
            + usize::from(self.multipart.is_some());
        if body_kinds > 1 {
            return Err(StatusCode::BAD_REQUEST);
        }
        match self.operation {
            Operation::PlatformApi => self.validate_platform(url),
            Operation::RelayVerify => self.validate_verify(),
        }
    }

    fn validate_platform(
        &self,
        url: &Url,
    ) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        if !allowed_platform_path(url.path()) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let raw_method = self.method.as_deref().unwrap_or("GET");
        let method = match raw_method.to_ascii_uppercase().as_str() {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if matches!(method, Method::GET | Method::DELETE)
            && (self.body.is_some() || self.body_base64.is_some() || self.multipart.is_some())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut headers = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            if !matches!(key.as_str(), "authorization" | "content-type" | "accept") {
                return Err(StatusCode::BAD_REQUEST);
            }
            if key == "content-type"
                && (self.multipart.is_some()
                    || (!value.starts_with("application/json")
                        && !value.starts_with("application/octet-stream")))
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if key == "authorization" {
                field.set_sensitive(true);
            }
            headers.insert(name, field);
        }
        if headers
            .get(header::AUTHORIZATION)
            .is_none_or(|v| v.as_bytes().is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let payload = if let Some(parts) = &self.multipart {
            let (content_type, bytes) = build_multipart(parts)?;
            let value =
                HeaderValue::from_str(&content_type).map_err(|_| StatusCode::BAD_REQUEST)?;
            headers.insert(header::CONTENT_TYPE, value);
            Some(bytes)
        } else if let Some(b64) = &self.body_base64 {
            Some(decode_base64(b64)?)
        } else {
            self.body.as_ref().map(|s| s.as_bytes().to_vec())
        };
        Ok((method, headers, payload))
    }

    fn validate_verify(&self) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        if self
            .method
            .as_deref()
            .is_some_and(|m| !m.eq_ignore_ascii_case("GET"))
            || self.body.is_some()
            || self.body_base64.is_some()
            || self.multipart.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut headers = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            if !matches!(
                key.as_str(),
                "x-relay-key" | "x-relay-control" | "x-relay-target" | "x-relay-path"
            ) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if key == "x-relay-key" {
                field.set_sensitive(true);
            }
            headers.insert(name, field);
        }
        if headers
            .get("x-relay-key")
            .is_none_or(|v| v.as_bytes().is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok((Method::GET, headers, None))
    }
}

pub(super) async fn send(
    client: &reqwest::Client,
    exit: Exit,
    target: String,
    transport: Transport,
) -> Result<reqwest::Response, StatusCode> {
    let mut url = Url::parse(&target).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (method, fields, payload) = transport.validate(&url)?;
    let relay = exit.relay(&mut url)?;
    let mut request = exit
        .client(client)?
        .request(method, url)
        .headers(fields)
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(fields) = relay {
        request = request.headers(fields);
    }
    if let Some(bytes) = payload {
        request = request.body(bytes);
    }
    request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)
}
