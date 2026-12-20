//! Z.ai account, billing, OAuth, claims and chat-auth HTTP transport.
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
    Balance,
    BillingPreview,
    BillingClaim,
    MarketingTouch,
    EventReport,
    OauthCliInit,
    OauthCliPoll,
    OauthCliCallback,
    WorkosAuthenticate,
    ChatOauthAuthorize,
    ChatAuthRefresh,
    ClientConfigs,
    EdgeProbe,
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
            Balance if path.ends_with("/zcode-plan/billing/balance") => (Method::GET, true),
            BillingPreview if path.ends_with("/zcode-plan/billing/preview") => (Method::GET, true),
            BillingClaim if path.ends_with("/zcode-plan/billing/claim") => (Method::POST, false),
            MarketingTouch if path.ends_with("/marketing/touch") => (Method::GET, true),
            EventReport if path.ends_with("/event/report") => (Method::POST, false),
            OauthCliInit if path.ends_with("/oauth/cli/init") => (Method::POST, false),
            OauthCliPoll
                if path
                    .rsplit_once("/oauth/cli/poll/")
                    .is_some_and(|(_, id)| !id.is_empty() && !id.contains('/')) =>
            {
                (Method::GET, false)
            }
            OauthCliCallback if path.ends_with("/oauth/cli/callback/zai") => (Method::GET, true),
            WorkosAuthenticate if path.ends_with("/authenticate") => (Method::POST, false),
            ChatOauthAuthorize if path.ends_with("/api/oauth/authorize") => (Method::POST, false),
            ChatAuthRefresh if path.ends_with("/api/v1/auths/refresh") => (Method::POST, false),
            ClientConfigs if path.ends_with("/client/configs") => (Method::GET, true),
            EdgeProbe if path.ends_with("/zcode-plan/billing/balance") => (Method::GET, false),
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if has_query && !allow_query {
            return Err(StatusCode::BAD_REQUEST);
        }
        match (&method, &self.body) {
            (&Method::POST, Some(text)) => {
                if self.operation != ChatOauthAuthorize && !text.starts_with('{') {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            (&Method::GET, None) => {}
            _ => return Err(StatusCode::BAD_REQUEST),
        }
        Ok(method)
    }

    fn fields(&self, method: &Method) -> Result<HeaderMap, StatusCode> {
        use Operation::*;
        let is_chat_web = matches!(self.operation, ChatOauthAuthorize | ChatAuthRefresh);
        let is_unauth = matches!(
            self.operation,
            WorkosAuthenticate | ClientConfigs | EdgeProbe
        );
        let mut result = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            let allowed = if is_unauth {
                if matches!(self.operation, ClientConfigs | EdgeProbe) {
                    matches!(key.as_str(), "accept" | "accept-encoding" | "user-agent")
                } else {
                    matches!(key.as_str(), "content-type" | "accept" | "user-agent")
                }
            } else if is_chat_web {
                matches!(
                    key.as_str(),
                    "authorization"
                        | "content-type"
                        | "cookie"
                        | "origin"
                        | "x-region"
                        | "x-webui-csrf"
                        | "user-agent"
                        | "accept"
                )
            } else {
                matches!(
                    key.as_str(),
                    "accept"
                        | "accept-language"
                        | "content-type"
                        | "http-referer"
                        | "sec-fetch-mode"
                        | "anthropic-version"
                        | "anthropic-beta"
                        | "authorization"
                        | "x-api-key"
                        | "user-agent"
                        | "x-client-language"
                        | "x-client-timezone"
                        | "x-os-category"
                        | "x-os-version"
                        | "x-platform"
                        | "x-release-channel"
                        | "x-title"
                        | "x-zcode-agent"
                        | "x-zcode-query-source"
                        | "x-zcode-app-version"
                        | "x-zcode-session-type"
                        | "x-query-id"
                        | "x-request-id"
                        | "x-zcode-trace-id"
                        | "x-session-id"
                        | "x-device-mid"
                        | "x-aliyun-captcha-verify-param"
                        | "x-aliyun-captcha-verify-region"
                )
            };
            if !allowed {
                return Err(StatusCode::BAD_REQUEST);
            }
            if key == "content-type" {
                let expected = if self.operation == ChatOauthAuthorize {
                    "application/x-www-form-urlencoded"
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
                "authorization"
                    | "x-api-key"
                    | "cookie"
                    | "x-aliyun-captcha-verify-param"
                    | "x-aliyun-captcha-verify-region"
            ) {
                field.set_sensitive(true);
            }
            result.insert(name, field);
        }
        if !is_unauth
            && result
                .get(header::AUTHORIZATION)
                .is_none_or(|v| v.as_bytes().is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if *method == Method::POST && !result.contains_key(header::CONTENT_TYPE) {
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
    if let Some(body) = transport.body {
        request = request.body(body);
    }
    request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)
}
