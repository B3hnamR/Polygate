//! QwenWork account, OAuth, session, chat-modes and balance HTTP transport.
//! Validates method, path, query presence, and header allow-list before applying the exit.
//! Never forwards credentials across redirects or retries a transport failure here.
use super::compatible_exit::Exit;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    DeviceTokenRefresh,
    DeviceTokenPoll,
    DesktopSessions,
    AccessTokensExchange,
    ChatModes,
    AccountContext,
    UserBalance,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    headers: BTreeMap<String, String>,
    body: Option<String>,
}

impl Transport {
    fn method_and_query(&self, url: &Url) -> Result<Method, StatusCode> {
        use Operation::*;
        let path = url.path();
        let has_query = url.query().is_some();
        let (method, allow_query) = match self.operation {
            DeviceTokenRefresh if path.ends_with("/api/v1/deviceToken/refresh") => {
                (Method::POST, false)
            }
            DeviceTokenPoll if path.ends_with("/api/v1/deviceToken/poll") => (Method::GET, true),
            DesktopSessions if path.ends_with("/api/desktop-sessions") => (Method::POST, false),
            AccessTokensExchange if path.ends_with("/v1/access-tokens/exchange") => {
                (Method::POST, false)
            }
            ChatModes if path.ends_with("/api/desktop/chat-modes") => (Method::GET, false),
            AccountContext if path.ends_with("/api/v1/adapter/user/account-context") => {
                (Method::GET, true)
            }
            UserBalance if path.ends_with("/api/v1/adapter/user/balance") => (Method::GET, false),
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if has_query && !allow_query {
            return Err(StatusCode::BAD_REQUEST);
        }
        match (&method, &self.body) {
            (&Method::POST, Some(text)) if text.starts_with('{') => {}
            (&Method::GET, None) => {}
            _ => return Err(StatusCode::BAD_REQUEST),
        }
        Ok(method)
    }

    fn fields(&self) -> Result<HeaderMap, StatusCode> {
        use Operation::*;
        let requires_auth = matches!(
            self.operation,
            DesktopSessions | AccessTokensExchange | ChatModes | AccountContext | UserBalance
        );
        let mut result = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            let allowed = matches!(
                key.as_str(),
                "accept"
                    | "content-type"
                    | "authorization"
                    | "user-agent"
                    | "x-request-id"
                    | "x-session-id"
                    | "x-qwenwork-version"
                    | "x-qwenwork-release-version"
                    | "x-qwenwork-build"
                    | "x-qwenwork-platform"
                    | "x-qwenwork-arch"
                    | "x-qwenwork-channel"
                    | "x-qwenwork-app-mode"
                    | "x-qwenwork-user-id"
            );
            if !allowed {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if key == "authorization" {
                field.set_sensitive(true);
            }
            result.insert(name, field);
        }
        if requires_auth
            && result
                .get(header::AUTHORIZATION)
                .is_none_or(|v| v.as_bytes().is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(result)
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
    let method = transport.method_and_query(&url)?;
    let fields = transport.fields()?;
    let relay = exit.relay(&mut url)?;
    let mut request = exit
        .client(client)?
        .request(method, url)
        .headers(fields)
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(fields) = relay {
        request = request.headers(fields);
    }
    if let Some(body) = transport.body {
        request = request.body(body);
    }
    request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)
}
