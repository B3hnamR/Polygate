//! Remote MCP uses the exact selected exit. Redirects stay on the configured
//! origin because server-specific credentials may be in arbitrary headers.
use super::{compatible_exit::Exit, http::strip};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transport {
    method: String,
    headers: BTreeMap<String, String>,
    body: Option<String>,
}

fn safe(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn headers(input: BTreeMap<String, String>) -> Result<HeaderMap, StatusCode> {
    let mut result = HeaderMap::new();
    for (name, value) in input {
        let key = HeaderName::from_bytes(name.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
        if key.as_str().starts_with("x-pg-")
            || matches!(key.as_str(), "host" | "content-length" | "accept-encoding")
        {
            continue;
        }
        let value = HeaderValue::from_str(&value).map_err(|_| StatusCode::BAD_REQUEST)?;
        result.insert(key, value);
    }
    strip(&mut result);
    result.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    Ok(result)
}

pub(super) async fn send(
    client: &reqwest::Client,
    exit: Exit,
    target: String,
    transport: Transport,
) -> Result<reqwest::Response, StatusCode> {
    let mut url = Url::parse(&target).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !safe(&url) || matches!(&exit, Exit::Relay { .. }) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut body = transport.body;
    let mut method = match (transport.method.as_str(), body.as_deref()) {
        ("GET", None) => Method::GET,
        ("DELETE", None) => Method::DELETE,
        ("POST", Some(s))
            if s.starts_with('{')
                && serde_json::from_str::<&serde_json::value::RawValue>(s).is_ok() =>
        {
            Method::POST
        }
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let mut headers = headers(transport.headers)?;
    let client = exit.client(client)?;
    for _ in 0..=20 {
        let mut req = client
            .request(method.clone(), url.clone())
            .headers(headers.clone());
        if let Some(content) = &body {
            req = req.body(content.clone());
        }
        let response = req.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        let status = response.status().as_u16();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        let Some(location) = response.headers().get(header::LOCATION) else {
            return Ok(response);
        };
        let next = location
            .to_str()
            .ok()
            .and_then(|value| url.join(value).ok())
            .ok_or(StatusCode::BAD_GATEWAY)?;
        if !safe(&next) || next.origin() != url.origin() {
            return Err(StatusCode::BAD_GATEWAY);
        }
        if status == 303 || (matches!(status, 301 | 302) && method == Method::POST) {
            method = Method::GET;
            body = None;
            headers.remove(header::CONTENT_TYPE);
        }
        url = next;
    }
    Err(StatusCode::BAD_GATEWAY)
}
