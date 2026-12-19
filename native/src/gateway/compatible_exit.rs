//! An exit is mandatory. A proxy configuration failure must never send direct.
use axum::http::StatusCode;
use reqwest::{Client, Proxy, redirect};
use serde::Deserialize;
use url::Url;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Exit {
    Direct {},
    Proxy { url: String },
}

impl Exit {
    pub(super) fn client(self, direct: &Client) -> Result<Client, StatusCode> {
        match self {
            Self::Direct {} => Ok(direct.clone()),
            Self::Proxy { url } => {
                let address = Url::parse(&url).map_err(|_| StatusCode::BAD_REQUEST)?;
                if !matches!(address.scheme(), "http" | "https")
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
            "http://localhost:0",
            "http://localhost/#test",
        ] {
            let exit = Exit::Proxy { url: url.into() };
            assert!(matches!(exit.client(&direct), Err(StatusCode::BAD_REQUEST)));
        }
    }
}
