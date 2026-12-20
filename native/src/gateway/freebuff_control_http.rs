//! Freebuff control-plane HTTP transport: ads, CLI auth, extras, device-execution v3, and cloud workspace.
//! Validates method, path, query presence, and header allow-lists before applying the exit.
//! Never forwards credentials across redirects or retries a transport failure here.
use super::compatible_exit::Exit;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    AdsAuction,
    AdsImpression,
    CliCode,
    CliStatus,
    CliLogout,
    ExtrasGet,
    ExtrasPost,
    DeviceCapabilities,
    DeviceConnect,
    DeviceRegister,
    DeviceProject,
    DeviceEvents,
    DeviceAuthorize,
    DeviceResults,
    WorkspaceRead,
    WorkspaceStream,
    WorkspaceSend,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    headers: BTreeMap<String, String>,
    body: Option<String>,
}

fn match_segment_route(path: &str, prefix: &str, suffix: &str) -> bool {
    let Some(rest) = path
        .rsplit_once(prefix)
        .map(|(_, after)| after)
        .and_then(|after| after.strip_suffix(suffix))
    else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/')
}

fn is_extras_get_path(path: &str) -> bool {
    [
        "/api/v1/me",
        "/api/v1/freebuff/streak",
        "/api/v1/ads/policy",
        "/api/v1/ads/proposal",
    ]
    .iter()
    .any(|suffix| path.ends_with(*suffix))
}

fn is_extras_post_path(path: &str) -> bool {
    [
        "/api/v1/freebuff/cloud-turns",
        "/api/v1/freebuff/title",
        "/api/v1/cloud/quick-status",
        "/api/v1/web-search",
        "/api/v1/web-fetch",
        "/api/v1/docs-search",
        "/api/v1/generate-image",
        "/api/v1/gravity-index",
    ]
    .iter()
    .any(|suffix| path.ends_with(*suffix))
}

fn is_workspace_read_path(path: &str) -> bool {
    match_segment_route(path, "/api/workspace/cloud/history/runs/", "")
        || match_segment_route(path, "/api/workspace/cloud/history/runs/", "/events")
}

impl Transport {
    fn validate(&self, url: &Url) -> Result<(Method, HeaderMap, Option<String>), StatusCode> {
        use Operation::*;
        let path = url.path();
        let has_query = url.query().is_some();
        let (method, allow_query) = match self.operation {
            AdsAuction if path.ends_with("/api/v1/ads") => (Method::POST, false),
            AdsImpression if path.ends_with("/api/v1/ads/impression") => (Method::POST, false),
            CliCode if path.ends_with("/api/auth/cli/code") => (Method::POST, false),
            CliStatus if path.ends_with("/api/auth/cli/status") => (Method::GET, true),
            CliLogout if path.ends_with("/api/auth/cli/logout") => (Method::POST, false),
            ExtrasGet if is_extras_get_path(path) => (Method::GET, true),
            ExtrasPost if is_extras_post_path(path) => (Method::POST, false),
            DeviceCapabilities if path.ends_with("/api/v1/cloud/device-execution/capabilities") => {
                (Method::GET, true)
            }
            DeviceConnect if path.ends_with("/api/v1/cloud/device-execution/connect") => {
                (Method::POST, false)
            }
            DeviceRegister if path.ends_with("/api/v1/cloud/device-execution/register") => {
                (Method::POST, false)
            }
            DeviceProject
                if match_segment_route(path, "/api/v1/cloud/device-execution/", "/project") =>
            {
                (Method::POST, false)
            }
            DeviceEvents
                if match_segment_route(path, "/api/v1/cloud/device-execution/", "/events") =>
            {
                (Method::GET, false)
            }
            DeviceAuthorize
                if match_segment_route(path, "/api/v1/cloud/device-execution/", "/authorize") =>
            {
                (Method::POST, false)
            }
            DeviceResults
                if match_segment_route(path, "/api/v1/cloud/device-execution/", "/results") =>
            {
                (Method::POST, false)
            }
            WorkspaceRead if is_workspace_read_path(path) => (Method::GET, true),
            WorkspaceStream
                if match_segment_route(path, "/api/workspace/cloud/runs/", "/stream") =>
            {
                (Method::GET, true)
            }
            WorkspaceSend if path.ends_with("/api/workspace/cloud/sends") => (Method::POST, false),
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if has_query && !allow_query {
            return Err(StatusCode::BAD_REQUEST);
        }
        match (&method, &self.body) {
            (&Method::POST, Some(text)) if text.trim_start().starts_with('{') => {}
            (&Method::GET, None) => {}
            _ => return Err(StatusCode::BAD_REQUEST),
        }

        let is_unauth = matches!(self.operation, CliCode | CliStatus);
        let is_workspace = matches!(
            self.operation,
            WorkspaceRead | WorkspaceStream | WorkspaceSend
        );
        let is_device = matches!(
            self.operation,
            DeviceCapabilities
                | DeviceConnect
                | DeviceRegister
                | DeviceProject
                | DeviceEvents
                | DeviceAuthorize
                | DeviceResults
        );

        let mut headers = HeaderMap::new();
        for (raw_key, value) in &self.headers {
            let key = raw_key.to_ascii_lowercase();
            let allowed = if is_unauth {
                matches!(key.as_str(), "content-type" | "accept" | "user-agent")
            } else if is_workspace {
                matches!(
                    key.as_str(),
                    "cookie"
                        | "origin"
                        | "content-type"
                        | "accept"
                        | "user-agent"
                        | "x-freebuff-client"
                        | "x-freebuff-desktop-version"
                        | "x-freebuff-cloud-questions"
                        | "x-freebuff-workspace-renderer"
                )
            } else if is_device {
                matches!(
                    key.as_str(),
                    "authorization"
                        | "x-freebuff-device-token"
                        | "content-type"
                        | "accept"
                        | "user-agent"
                )
            } else {
                matches!(
                    key.as_str(),
                    "authorization"
                        | "x-codebuff-api-key"
                        | "content-type"
                        | "accept"
                        | "user-agent"
                        | "x-freebuff-client-version"
                        | "x-fb-timezone"
                        | "x-freebuff-env"
                        | "x-freebuff-instance-id"
                )
            };
            if !allowed {
                return Err(StatusCode::BAD_REQUEST);
            }
            if key == "content-type" && !value.starts_with("application/json") {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if matches!(
                key.as_str(),
                "authorization" | "x-codebuff-api-key" | "cookie" | "x-freebuff-device-token"
            ) {
                field.set_sensitive(true);
            }
            headers.insert(name, field);
        }

        if is_workspace {
            if headers
                .get(header::COOKIE)
                .is_none_or(|v| v.as_bytes().is_empty())
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        } else if !is_unauth
            && headers
                .get(header::AUTHORIZATION)
                .is_none_or(|v| v.as_bytes().is_empty())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if method == Method::POST && !headers.contains_key(header::CONTENT_TYPE) {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok((method, headers, self.body.clone()))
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
    if let Some(body) = payload {
        request = request.body(body);
    }
    request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)
}
