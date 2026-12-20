//! Z.ai / QwenWork Cloudflare Mail API and Worker Inbox HTTP transport.
//! Validates method, path, query keys, headers, and multipart fields before applying the exit.
//! Never forwards credentials across redirects or retries a transport failure here.
use super::compatible_exit::Exit;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    CfApi,
    InboxProbe,
    InboxFetch,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MultipartPart {
    name: String,
    filename: Option<String>,
    content_type: Option<String>,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    body: Option<String>,
    multipart: Option<Vec<MultipartPart>>,
}

fn valid_part_token(s: &str, allow_empty: bool) -> bool {
    (allow_empty || !s.is_empty())
        && !s
            .bytes()
            .any(|b| b == b'\r' || b == b'\n' || b == b'"' || b == 0)
}

pub(super) fn build_multipart(parts: &[MultipartPart]) -> Result<(String, Vec<u8>), StatusCode> {
    if parts.is_empty() || parts.len() > 16 {
        return Err(StatusCode::BAD_REQUEST);
    }
    for part in parts {
        if !valid_part_token(&part.name, false) {
            return Err(StatusCode::BAD_REQUEST);
        }
        if let Some(filename) = &part.filename
            && !valid_part_token(filename, false)
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if let Some(ct) = &part.content_type
            && !valid_part_token(ct, false)
        {
            return Err(StatusCode::BAD_REQUEST);
        }
    }
    let boundary = loop {
        let candidate = format!("----PolyGateForm{}", Uuid::new_v4().simple());
        if parts.iter().all(|p| !p.value.contains(&candidate)) {
            break candidate;
        }
    };
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        out.extend_from_slice(part.name.as_bytes());
        out.push(b'"');
        if let Some(filename) = &part.filename {
            out.extend_from_slice(b"; filename=\"");
            out.extend_from_slice(filename.as_bytes());
            out.push(b'"');
        }
        out.extend_from_slice(b"\r\n");
        if let Some(ct) = &part.content_type {
            out.extend_from_slice(b"Content-Type: ");
            out.extend_from_slice(ct.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(part.value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");
    Ok((format!("multipart/form-data; boundary={boundary}"), out))
}

impl Transport {
    fn validate_cf_api(
        &self,
        url: &Url,
    ) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        if !url.path().starts_with("/client/v4/") {
            return Err(StatusCode::BAD_REQUEST);
        }
        let raw_method = self.method.as_deref().ok_or(StatusCode::BAD_REQUEST)?;
        let method = match raw_method.to_ascii_uppercase().as_str() {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if self.body.is_some() && self.multipart.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        if matches!(method, Method::GET | Method::DELETE)
            && (self.body.is_some() || self.multipart.is_some())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut headers = HeaderMap::new();
        if let Some(raw_headers) = &self.headers {
            for (raw_key, value) in raw_headers {
                let key = raw_key.to_ascii_lowercase();
                if !matches!(
                    key.as_str(),
                    "authorization" | "x-auth-email" | "x-auth-key" | "content-type" | "accept"
                ) {
                    return Err(StatusCode::BAD_REQUEST);
                }
                if key == "content-type"
                    && (self.multipart.is_some() || !value.starts_with("application/json"))
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let name =
                    HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
                let mut field =
                    HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
                if matches!(key.as_str(), "authorization" | "x-auth-key") {
                    field.set_sensitive(true);
                }
                headers.insert(name, field);
            }
        }
        let has_bearer = headers
            .get(header::AUTHORIZATION)
            .is_some_and(|v| !v.as_bytes().is_empty());
        let has_global = headers
            .get("x-auth-email")
            .is_some_and(|v| !v.as_bytes().is_empty())
            && headers
                .get("x-auth-key")
                .is_some_and(|v| !v.as_bytes().is_empty());
        if !has_bearer && !has_global {
            return Err(StatusCode::BAD_REQUEST);
        }
        let payload = if let Some(parts) = &self.multipart {
            let (content_type, bytes) = build_multipart(parts)?;
            let value =
                HeaderValue::from_str(&content_type).map_err(|_| StatusCode::BAD_REQUEST)?;
            headers.insert(header::CONTENT_TYPE, value);
            Some(bytes)
        } else {
            self.body.as_ref().map(|b| b.as_bytes().to_vec())
        };
        Ok((method, headers, payload))
    }

    fn validate_inbox(
        &self,
        url: &Url,
        allow_filters: bool,
    ) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        if self
            .method
            .as_deref()
            .is_some_and(|m| !m.eq_ignore_ascii_case("GET"))
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if self.body.is_some()
            || self.multipart.is_some()
            || self.headers.as_ref().is_some_and(|h| !h.is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut has_secret = false;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "k" => {
                    if value.is_empty() {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    has_secret = true;
                }
                "to" if allow_filters => {
                    if value.is_empty() {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                }
                "kind" if allow_filters => {
                    if !matches!(value.as_ref(), "link" | "code") {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                }
                _ => return Err(StatusCode::BAD_REQUEST),
            }
        }
        if !has_secret {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok((Method::GET, HeaderMap::new(), None))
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
    let (method, fields, payload) = match transport.operation {
        Operation::CfApi => transport.validate_cf_api(&url)?,
        Operation::InboxProbe => transport.validate_inbox(&url, false)?,
        Operation::InboxFetch => transport.validate_inbox(&url, true)?,
    };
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
