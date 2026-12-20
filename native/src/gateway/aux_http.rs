//! Auxiliary outbound HTTP transport: public IP trace, ACME client, webhooks,
//! proxy pool probes, proxy list downloads, Surfshark server list, and WARP egress trace.
//! Never forwards credentials across redirects or disables TLS verification for public hosts.
use super::compatible_exit::Exit;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use reqwest::{Client, redirect};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    PublicIpTrace,
    Acme,
    Webhook,
    PoolWarm,
    ProxyList,
    SurfsharkServers,
    WarpTrace,
    GeoLookup,
    HtmlProbe,
    TempMail,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Transport {
    operation: Operation,
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    body: Option<String>,
    #[serde(default)]
    insecure_loopback: bool,
}

fn is_loopback(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

impl Transport {
    fn validate(&self, url: &Url) -> Result<(Method, HeaderMap, Option<String>), StatusCode> {
        use Operation::*;
        let raw_method = self.method.as_deref().unwrap_or("GET");
        let method = match raw_method.to_ascii_uppercase().as_str() {
            "GET" => Method::GET,
            "HEAD" => Method::HEAD,
            "POST" => Method::POST,
            "DELETE" => Method::DELETE,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if self.insecure_loopback && (self.operation != Acme || !is_loopback(url)) {
            return Err(StatusCode::BAD_REQUEST);
        }
        match self.operation {
            PublicIpTrace | PoolWarm | ProxyList | SurfsharkServers | WarpTrace | GeoLookup
            | HtmlProbe => {
                if method != Method::GET || self.body.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            Webhook => {
                if method != Method::POST || self.body.is_none() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            Acme => {
                if method == Method::POST && self.body.is_none() {
                    return Err(StatusCode::BAD_REQUEST);
                }
                if method != Method::POST && self.body.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            TempMail => {
                if matches!(method, Method::GET | Method::DELETE) && self.body.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
        }
        let mut headers = HeaderMap::new();
        if let Some(raw_headers) = &self.headers {
            for (raw_key, value) in raw_headers {
                let key = raw_key.to_ascii_lowercase();
                let allowed = match self.operation {
                    Webhook => key == "content-type" && value.starts_with("application/json"),
                    Acme => key == "content-type" && value.starts_with("application/jose+json"),
                    ProxyList | WarpTrace => key == "user-agent",
                    GeoLookup | HtmlProbe => matches!(key.as_str(), "user-agent" | "accept"),
                    TempMail => matches!(
                        key.as_str(),
                        "accept" | "authorization" | "content-type" | "user-agent"
                    ),
                    PublicIpTrace | PoolWarm | SurfsharkServers => false,
                };
                if !allowed {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let name =
                    HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
                let mut field =
                    HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
                if key == "authorization" {
                    field.set_sensitive(true);
                }
                headers.insert(name, field);
            }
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
    let active_client = if transport.insecure_loopback {
        Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .danger_accept_invalid_certs(true)
            .build()
            .map_err(|_| StatusCode::BAD_GATEWAY)?
    } else {
        exit.client(client)?
    };
    let mut request = active_client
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
