//! Routed OpenAI-compatible requests. The worker has already selected the exit.
//! Never forward the private request headers or retry a transport failure here.
use super::{http::strip, normalize::authorized};
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::value::RawValue;
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    exit: super::compatible_exit::Exit,
    url: String,
    token: Option<String>,
    freebuff: Option<super::freebuff_http::Transport>,
    #[serde(rename = "freebuffControl")]
    freebuff_control: Option<super::freebuff_control_http::Transport>,
    deepai: Option<super::deepai_http::Transport>,
    zai: Option<super::zai_http::Transport>,
    #[serde(rename = "zaiMail")]
    zai_mail: Option<super::zai_mail_http::Transport>,
    qwenwork: Option<super::qwenwork_http::Transport>,
    workbuddy: Option<super::workbuddy_http::Transport>,
    #[serde(rename = "relayDeploy")]
    relay_deploy: Option<super::relay_deploy_http::Transport>,
    aux: Option<super::aux_http::Transport>,
    opencode: Option<super::opencode_http::Transport>,
    mcp: Option<super::mcp_http::Transport>,
    provider: Option<super::provider_headers::Provider>,
    #[serde(borrow)]
    chat: Option<&'a RawValue>,
}

fn endpoint(input: &Request<'_>) -> Option<Url> {
    let url = Url::parse(&input.url).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    if input.provider.is_some() {
        return (input.token.is_none()
            && input.chat.is_some_and(|chat| chat.get().starts_with('{')))
        .then_some(url);
    }
    let path = if let Some(chat) = input.chat {
        if !chat.get().starts_with('{') {
            return None;
        }
        "/chat/completions"
    } else {
        "/models"
    };
    url.path().ends_with(path).then_some(url)
}

pub(super) async fn handle(
    client: &reqwest::Client,
    secret: &str,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response, StatusCode> {
    if !authorized(secret, headers) {
        return Err(StatusCode::NOT_FOUND);
    }
    let bytes = to_bytes(body, 32 * 1024 * 1024)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let input: Request<'_> = serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    if let Some(transport) = input.freebuff {
        if input.freebuff_control.is_some()
            || input.deepai.is_some()
            || input.zai.is_some()
            || input.zai_mail.is_some()
            || input.qwenwork.is_some()
            || input.workbuddy.is_some()
            || input.relay_deploy.is_some()
            || input.aux.is_some()
            || input.opencode.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let convert = transport.convert_stream();
        let reply =
            super::freebuff_http::send(client, input.exit, input.url, transport, input.chat)
                .await?;
        if convert && reply.status().is_success() && !matches!(reply.status().as_u16(), 204 | 205) {
            let mut headers = upstream_headers(&reply);
            for name in [
                "content-encoding",
                "content-length",
                "content-range",
                "etag",
                "digest",
                "content-digest",
                "content-md5",
            ] {
                headers.remove(name);
            }
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            headers.insert("x-pg-freebuff-stream", HeaderValue::from_static("1"));
            let mut response = Response::new(super::freebuff_body::convert(reply)?);
            *response.headers_mut() = headers;
            return Ok(response);
        }
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.freebuff_control {
        if input.deepai.is_some()
            || input.zai.is_some()
            || input.zai_mail.is_some()
            || input.qwenwork.is_some()
            || input.workbuddy.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply =
            super::freebuff_control_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.deepai {
        if input.zai.is_some()
            || input.zai_mail.is_some()
            || input.qwenwork.is_some()
            || input.workbuddy.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::deepai_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.zai {
        if input.zai_mail.is_some()
            || input.qwenwork.is_some()
            || input.workbuddy.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::zai_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.zai_mail {
        if input.qwenwork.is_some()
            || input.workbuddy.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::zai_mail_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.qwenwork {
        if input.workbuddy.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::qwenwork_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.workbuddy {
        if input.relay_deploy.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::workbuddy_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.relay_deploy {
        if input.aux.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply =
            super::relay_deploy_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.aux {
        if input.opencode.is_some()
            || input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::aux_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    if let Some(transport) = input.opencode {
        if input.token.is_some()
            || input.provider.is_some()
            || input.mcp.is_some()
            || input.chat.is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        return super::opencode_http::send(input.exit, input.url, transport).await;
    }
    if let Some(transport) = input.mcp {
        if input.token.is_some() || input.provider.is_some() || input.chat.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        let reply = super::mcp_http::send(client, input.exit, input.url, transport).await?;
        return Ok(upstream(reply));
    }
    let mut url = endpoint(&input).ok_or(StatusCode::BAD_REQUEST)?;
    let provider = input
        .provider
        .as_ref()
        .map(|p| p.headers(&url))
        .transpose()?;
    let relay = input.exit.relay(&mut url)?;
    let client = input.exit.client(client)?;
    let mut chat = input.chat.map(|raw| raw.get().to_owned());
    let mut token = input.token;
    // The host client has automatic redirection and environment proxies disabled.
    for _ in 0..=20 {
        let mut request = if let Some(payload) = &chat {
            client
                .post(url.clone())
                .header(header::CONTENT_TYPE, "application/json")
                .body(payload.clone())
        } else {
            client.get(url.clone())
        };
        if let Some(headers) = &provider {
            request = request.headers(headers.clone());
        }
        if let Some(value) = &token {
            request = request.bearer_auth(value);
        }
        if let Some(headers) = &relay {
            request = request.headers(headers.clone());
        }
        let reply = request
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let status = reply.status();
        if relay.is_none()
            && !input.provider.as_ref().is_some_and(|p| p.manual_redirect())
            && matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
            && let Some(location) = reply.headers().get(header::LOCATION)
        {
            if provider.is_some() {
                return Err(StatusCode::BAD_GATEWAY);
            }
            let next = location
                .to_str()
                .ok()
                .and_then(|v| url.join(v).ok())
                .ok_or(StatusCode::BAD_GATEWAY)?;
            if !matches!(next.scheme(), "http" | "https")
                || !next.username().is_empty()
                || next.password().is_some()
            {
                return Err(StatusCode::BAD_GATEWAY);
            }
            if matches!(status.as_u16(), 301..=303) {
                chat = None;
            }
            if next.origin() != url.origin() {
                if chat.is_some() {
                    return Err(StatusCode::BAD_GATEWAY);
                }
                token = None;
            }
            url = next;
            continue;
        }
        return Ok(upstream(reply));
    }
    Err(StatusCode::BAD_GATEWAY)
}

fn upstream_headers(reply: &reqwest::Response) -> HeaderMap {
    let mut headers = reply.headers().clone();
    strip(&mut headers);
    headers.remove("x-pg-input");
    headers.insert("x-pg-upstream", HeaderValue::from_static("1"));
    headers.remove("x-pg-freebuff-stream");
    headers
}

fn upstream(reply: reqwest::Response) -> Response {
    let status = reply.status();
    let headers = upstream_headers(&reply);
    let mut result = Response::new(Body::from_stream(reply.bytes_stream()));
    *result.status_mut() = status;
    *result.headers_mut() = headers;
    result
}
