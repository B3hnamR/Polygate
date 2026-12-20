//! Freebuff wire transport. Validate the original target before applying the exit.
//! Never forward cookies or signed headers across redirects.
use super::compatible_exit::Exit;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use flate2::{Compression, write::GzEncoder};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{collections::BTreeMap, io::Write};
use url::Url;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Operation {
    Catalog,
    BearerChat,
    SessionRead,
    SessionWrite,
    SessionDelete,
    AgentRun,
    DeviceKeyRegister,
    WebChat,
    WebStream,
    WebRead,
    DeleteThread,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    headers: BTreeMap<String, String>,
    gzip: bool,
}

impl Transport {
    pub(super) fn convert_stream(&self) -> bool {
        self.operation == Operation::WebStream
    }

    fn method(&self, path: &str, body: Option<&RawValue>) -> Result<Method, StatusCode> {
        use Operation::*;
        let method = match self.operation {
            Catalog if path.ends_with("/api/v1/freebuff/models") => Method::GET,
            BearerChat if path.ends_with("/api/v1/chat/completions") => Method::POST,
            SessionRead if path.ends_with("/api/v1/freebuff/session") => Method::GET,
            SessionWrite
                if [
                    "/api/v1/freebuff/session",
                    "/api/v1/freebuff/session/admission",
                    "/api/v1/freebuff/session/reuse",
                ]
                .iter()
                .any(|suffix| path.ends_with(*suffix)) =>
            {
                Method::POST
            }
            SessionDelete
                if path.ends_with("/api/v1/freebuff/session")
                    || path.ends_with("/api/v1/freebuff/session/attempt") =>
            {
                Method::DELETE
            }
            AgentRun if path.ends_with("/api/v1/agent-runs") => Method::POST,
            DeviceKeyRegister if path.ends_with("/api/v1/freebuff/device-keys") => Method::POST,
            WebChat | WebStream if path.ends_with("/api/chat/stream") => Method::POST,
            WebRead
                if [
                    "/api/web/freebuff-session",
                    "/api/auth/session",
                    "/api/web/usage-summary",
                    "/api/chat/threads",
                ]
                .iter()
                .any(|suffix| path.ends_with(*suffix)) =>
            {
                Method::GET
            }
            DeleteThread
                if path
                    .rsplit_once("/api/chat/threads/")
                    .is_some_and(|(_, id)| !id.is_empty() && !id.contains('/')) =>
            {
                Method::DELETE
            }
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if (self.gzip && self.operation != BearerChat)
            || (method == Method::POST) != body.is_some()
            || body.is_some_and(|v| !v.get().starts_with('{'))
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(method)
    }

    fn fields(&self, method: &Method) -> Result<HeaderMap, StatusCode> {
        use Operation::*;
        let session = matches!(self.operation, SessionRead | SessionWrite | SessionDelete);
        let chat = self.operation == BearerChat;
        let catalog = self.operation == Catalog;
        let bearer = catalog
            || session
            || chat
            || self.operation == AgentRun
            || self.operation == DeviceKeyRegister;
        let mut result = HeaderMap::new();
        for (key, value) in &self.headers {
            let allowed = match key.as_str() {
                "user-agent" | "accept" => true,
                "content-type" => {
                    (bearer || *method == Method::POST) && value == "application/json"
                }
                "cookie" | "origin" | "referer" => !bearer,
                "x-freebuff-instance-id" => !bearer || session,
                "authorization" | "x-freebuff-client-version" | "x-fb-timezone" => bearer,
                "x-freebuff-env" => session || self.operation == AgentRun,
                "x-freebuff-sse-gzip-recovery" | "x-freebuff-acting-user-id" => chat,
                "x-freebuff-client" => catalog,
                "x-freebuff-catalog-protocol" => catalog || session,
                "x-freebuff-catalog-fetch" => session || chat,
                "x-freebuff-device-key" | "x-freebuff-device-ts" | "x-freebuff-device-sig" => {
                    session || chat || catalog
                }
                "x-freebuff-reuse-instance-id"
                | "x-freebuff-model"
                | "x-freebuff-wallet-spend-limit"
                | "x-freebuff-include-unused-rate-limits"
                | "x-freebuff-compact-session"
                | "x-freebuff-multi-session"
                | "x-freebuff-heartbeat"
                | "x-freebuff-takeover-instance-id"
                | "x-freebuff-session-renewal-id"
                | "x-freebuff-purchase-continuity"
                | "x-freebuff-desktop-attempt-id" => session,
                _ => false,
            };
            if !allowed {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            field.set_sensitive(true);
            result.insert(name, field);
        }
        let credential = if bearer { "authorization" } else { "cookie" };
        if result
            .get(credential)
            .is_none_or(|v| v.as_bytes().is_empty())
            || (*method == Method::POST && !result.contains_key(header::CONTENT_TYPE))
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(result)
    }
}

fn compress(bytes: Vec<u8>) -> std::io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&bytes)?;
    encoder.finish()
}

pub(super) async fn send(
    client: &reqwest::Client,
    exit: Exit,
    target: String,
    transport: Transport,
    body: Option<&RawValue>,
) -> Result<reqwest::Response, StatusCode> {
    let mut url = Url::parse(&target).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let method = transport.method(url.path(), body)?;
    let fields = transport.fields(&method)?;
    let relay = exit.relay(&mut url)?;
    let mut request = exit
        .client(client)?
        .request(method, url)
        .headers(fields)
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(fields) = relay {
        request = request.headers(fields);
    }
    if let Some(raw) = body {
        // Signatures cover the original uncompressed JSON. Do not reserialize it.
        let bytes = raw.get().as_bytes().to_vec();
        request = if transport.gzip {
            let compressed = tokio::task::spawn_blocking(move || compress(bytes))
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            request
                .header(header::CONTENT_ENCODING, "gzip")
                .body(compressed)
        } else {
            request.body(bytes)
        };
    }
    request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)
}
