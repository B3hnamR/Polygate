//! DeepAI catalog, Theos check-in, usage summary, auth exchange, and extension HTTP transport.
//! Validates method, path, header allow-list, and payload shape before applying the exit.
//! Never forwards credentials across redirects or retries a transport failure here.
#[cfg(test)]
use super::compatible_exit::Exit;
#[cfg(test)]
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, header};
#[cfg(test)]
use serde::Deserialize;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use url::Url;

#[cfg(test)]
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    Models,
    Theos,
    UsageSummary,
    AuthExchange,
    WebSearch,
    FindService,
    SpeechToText,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    body_base64: Option<String>,
}

use axum::http::StatusCode;

fn decode_b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub(super) fn decode_base64(input: &str) -> Result<Vec<u8>, StatusCode> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let last = idx + 1 == bytes.len() / 4;
        let a = decode_b64_val(chunk[0]).ok_or(StatusCode::BAD_REQUEST)?;
        let b = decode_b64_val(chunk[1]).ok_or(StatusCode::BAD_REQUEST)?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' {
                return Err(StatusCode::BAD_REQUEST);
            }
            break;
        }
        let c = decode_b64_val(chunk[2]).ok_or(StatusCode::BAD_REQUEST)?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !last {
                return Err(StatusCode::BAD_REQUEST);
            }
            break;
        }
        let d = decode_b64_val(chunk[3]).ok_or(StatusCode::BAD_REQUEST)?;
        out.push((c << 6) | d);
    }
    Ok(out)
}

#[cfg(test)]
impl Transport {
    fn validate(&self, url: &Url) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        use Operation::*;
        if url.query().is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        let path = url.path();
        let method = match self.operation {
            Models if path.ends_with("/deepai_code/models") => Method::GET,
            Theos if path.ends_with("/deepai_code/theos") => Method::GET,
            UsageSummary if path.ends_with("/get_usage_summary") => Method::GET,
            AuthExchange
                if path.ends_with("/desktop_auth/exchange/")
                    || path.ends_with("/desktop_auth/exchange/v2/") =>
            {
                Method::POST
            }
            WebSearch if path.ends_with("/deepai_code/web_search") => Method::POST,
            FindService if path.ends_with("/deepai_code/find_service") => Method::POST,
            SpeechToText if path.ends_with("/speech_to_text") => Method::POST,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if self.body.is_some() && self.body_base64.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        let payload = match (self.operation, &method) {
            (SpeechToText, _) => {
                if self.body.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
                Some(decode_base64(
                    self.body_base64.as_deref().ok_or(StatusCode::BAD_REQUEST)?,
                )?)
            }
            (_, &Method::POST) => {
                if self.body_base64.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let text = self.body.as_deref().ok_or(StatusCode::BAD_REQUEST)?;
                if !text.trim_start().starts_with('{') {
                    return Err(StatusCode::BAD_REQUEST);
                }
                Some(text.as_bytes().to_vec())
            }
            _ => {
                if self.body.is_some() || self.body_base64.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
                None
            }
        };
        let mut headers = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            let allowed = if self.operation == AuthExchange {
                matches!(key.as_str(), "content-type" | "accept" | "user-agent")
            } else if self.operation == SpeechToText {
                matches!(key.as_str(), "api-key" | "content-type" | "accept")
            } else {
                matches!(
                    key.as_str(),
                    "accept"
                        | "accept-language"
                        | "api-key"
                        | "content-type"
                        | "sec-fetch-mode"
                        | "user-agent"
                        | "x-deepai-code-theos"
                        | "x-deepai-code-instance"
                        | "x-deepai-code-machine"
                        | "x-deepai-code-proof"
                        | "x-session-affinity"
                )
            };
            if !allowed {
                return Err(StatusCode::BAD_REQUEST);
            }
            if key == "content-type" {
                let expected = if self.operation == SpeechToText {
                    "multipart/form-data;"
                } else {
                    "application/json"
                };
                if !value.starts_with(expected) {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if matches!(
                key.as_str(),
                "api-key"
                    | "x-deepai-code-theos"
                    | "x-deepai-code-instance"
                    | "x-deepai-code-machine"
                    | "x-deepai-code-proof"
                    | "x-session-affinity"
            ) {
                field.set_sensitive(true);
            }
            headers.insert(name, field);
        }
        if self.operation != AuthExchange
            && headers
                .get("api-key")
                .is_none_or(|v| v.as_bytes().is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if method == Method::POST && !headers.contains_key(header::CONTENT_TYPE) {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok((method, headers, payload))
    }
}

#[cfg(test)]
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
