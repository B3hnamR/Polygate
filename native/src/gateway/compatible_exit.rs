//! An exit is mandatory. A proxy configuration failure must never send direct.
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use reqwest::{Client, Proxy, redirect};
use serde::Deserialize;
use url::Url;

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Exit {
    Direct {},
    Relay {
        url: String,
        key: Option<String>,
        avoid: Option<String>,
    },
    Proxy {
        url: String,
    },
}

impl Exit {
    // Only the relay receives these headers. A redirect is returned unchanged
    // to the worker, which already reports it as a route error.
    pub(super) fn relay(&self, target: &mut Url) -> Result<Option<HeaderMap>, StatusCode> {
        let Self::Relay { url, key, avoid } = self else {
            return Ok(None);
        };
        let relay = Url::parse(url).map_err(|_| StatusCode::BAD_REQUEST)?;
        let host = target.domain().ok_or(StatusCode::BAD_REQUEST)?;
        if target.scheme() != "https"
            || super::local_host::is_local(host)
            || !matches!(relay.scheme(), "http" | "https")
            || !relay.username().is_empty()
            || relay.password().is_some()
            || relay.fragment().is_some()
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let value = |s: &str| HeaderValue::from_str(s).map_err(|_| StatusCode::BAD_REQUEST);
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-relay-target",
            value(&target.origin().ascii_serialization())?,
        );
        headers.insert(
            "x-relay-path",
            value(&target[url::Position::BeforePath..url::Position::AfterQuery])?,
        );
        if let Some(key) = key {
            let mut secret = value(key)?;
            secret.set_sensitive(true);
            headers.insert("x-relay-key", secret);
        }
        if let Some(avoid) = avoid {
            headers.insert("x-relay-avoid", value(avoid)?);
        }
        *target = relay;
        Ok(Some(headers))
    }

    pub(super) fn client(self, direct: &Client) -> Result<Client, StatusCode> {
        match self {
            Self::Direct {} | Self::Relay { .. } => Ok(direct.clone()),
            Self::Proxy { url } => {
                let address = Url::parse(&url).map_err(|_| StatusCode::BAD_REQUEST)?;
                if !matches!(
                    address.scheme(),
                    "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a"
                )
                    || !address.has_host()
                    || address.port() == Some(0)
                    || address.fragment().is_some()
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let proxy = Proxy::all(address).map_err(|_| StatusCode::BAD_REQUEST)?;
                // Never share idle connections across selected proxies or credential changes.
                Client::builder()
                    .no_proxy()
                    .proxy(proxy)
                    .redirect(redirect::Policy::none())
                    .build()
                    .map_err(|_| StatusCode::BAD_GATEWAY)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relay_targets_are_public_https_domains_only() {
        let relay = Exit::Relay {
            url: "https://relay.example.org/".into(),
            key: None,
            avoid: None,
        };
        for url in ["https://api.example.org/v1", "https://models.corp.example.com:8443/x", "https://opencode.ai/zen/v1"] {
            let mut target = Url::parse(url).unwrap();
            let headers = relay.relay(&mut target).unwrap().unwrap();
            assert_eq!(format!("{}{}", headers["x-relay-target"].to_str().unwrap(), headers["x-relay-path"].to_str().unwrap()), url);
            assert_eq!(target.host_str(), Some("relay.example.org"));
        }
        for url in [
            "http://api.example.org/v1", "https://127.0.0.1/v1", "https://192.168.1.5:9000",
            "https://[::1]/v1", "https://localhost:3000", "https://box.local/v1",
            "https://db.internal", "https://nas.lan", "https://localhost./v1",
            "https://printer.home.arpa./", "https://box.local./", "https://intranet/",
        ] {
            let mut target = Url::parse(url).unwrap();
            assert!(relay.relay(&mut target).is_err(), "{url}");
        }
    }

    #[test]
    fn rejects_incomplete_and_conflicting_exits() {
        for value in [
            r#"{}"#,
            r#"{"kind":"proxy"}"#,
            r#"{"kind":"direct","url":"http://localhost"}"#,
            r#"{"kind":"auto"}"#,
        ] {
            assert!(serde_json::from_str::<Exit>(value).is_err());
        }
        let direct = Client::new();
        for url in [
            "",
            "example.invalid",
            "ftp://example.invalid",
            "ftp://127.0.0.1:21",
            "http://localhost:0",
            "http://localhost/#test",
        ] {
            let exit = Exit::Proxy { url: url.into() };
            assert!(matches!(exit.client(&direct), Err(StatusCode::BAD_REQUEST)));
        }
        assert!(
            Exit::Proxy {
                url: "socks5h://127.0.0.1:47400".into()
            }
            .client(&direct)
            .is_ok()
        );
    }
}
