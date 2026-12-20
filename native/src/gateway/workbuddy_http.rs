//! WorkBuddy account, OAuth, config and billing meter HTTP transport.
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
    TokenRefresh,
    Config,
    ResourceCn,
    ResourceSummary,
    AuthState,
    AuthToken,
    LoginAccount,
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
            TokenRefresh if path.ends_with("/v2/plugin/auth/token/refresh") => {
                (Method::POST, false)
            }
            Config if path.ends_with("/v3/config") => (Method::GET, false),
            ResourceCn if path.ends_with("/v2/billing/meter/get-user-resource") => {
                (Method::POST, false)
            }
            ResourceSummary if path.ends_with("/billing/meter/get-user-resource-summary") => {
                (Method::POST, false)
            }
            AuthState if path.ends_with("/v2/plugin/auth/state") => (Method::POST, true),
            AuthToken if path.ends_with("/v2/plugin/auth/token") => (Method::GET, true),
            LoginAccount if path.ends_with("/v2/plugin/login/account") => (Method::GET, true),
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
            TokenRefresh | Config | ResourceCn | ResourceSummary | LoginAccount
        );
        let mut result = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            let allowed = matches!(
                key.as_str(),
                "content-type" | "x-domain" | "authorization" | "x-refresh-token"
            );
            if !allowed {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if matches!(key.as_str(), "authorization" | "x-refresh-token") {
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
        if self.operation == TokenRefresh
            && result
                .get("x-refresh-token")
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
