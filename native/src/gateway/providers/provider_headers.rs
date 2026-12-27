//! Only generation headers used by each adapter are allowed. The listener
//! secret, connection controls and relay headers can never come from this map.
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Provider {
    Zai { headers: BTreeMap<String, String> },
    Deepai { headers: BTreeMap<String, String> },
    Qwenwork { headers: BTreeMap<String, String> },
    Workbuddy { headers: BTreeMap<String, String> },
}

impl Provider {
    // DeepAI interprets a redirect as a logged-out session. Return it to
    // the adapter without following Location or forwarding any credentials.
    pub(super) fn manual_redirect(&self) -> bool {
        matches!(self, Self::Deepai { .. })
    }

    fn allows(&self, key: &str, messages: bool) -> bool {
        if matches!(key, "accept" | "content-type")
            || (key == "authorization" && !matches!(self, Self::Deepai { .. }))
        {
            return true;
        }
        match self {
            Self::Zai { .. } => matches!(
                key,
                "accept-language"
                    | "http-referer"
                    | "sec-fetch-mode"
                    | "anthropic-version"
                    | "anthropic-beta"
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
            ),
            Self::Deepai { .. } => matches!(
                key,
                "api-key"
                    | "x-deepai-code-theos"
                    | "x-deepai-code-instance"
                    | "x-deepai-code-machine"
                    | "x-deepai-code-proof"
                    | "user-agent"
                    | "accept-language"
                    | "sec-fetch-mode"
                    | "x-session-affinity"
            ),
            Self::Workbuddy { .. } => key == "x-domain",
            Self::Qwenwork { .. } => {
                matches!(
                    key,
                    "accept-language"
                        | "sec-fetch-mode"
                        | "user-agent"
                        | "x-mm-client-request-source"
                        | "x-mm-device-type"
                        | "x-qwenwork-app-mode"
                        | "x-session-id"
                        | "x-session-affinity"
                        | "x-mm-client-request-id"
                        | "x-mm-client-trace-id"
                ) || (messages
                    && matches!(key, "x-api-key" | "anthropic-version" | "anthropic-beta"))
            }
        }
    }

    pub(super) fn headers(&self, url: &Url) -> Result<HeaderMap, StatusCode> {
        let messages = url.path().ends_with("/v1/messages");
        let fields = match self {
            Self::Zai { headers } if url.path().ends_with("/zcode-plan/anthropic/v1/messages") => {
                headers
            }
            Self::Deepai { headers }
                if url.path().ends_with("/deepai_code/responses")
                    || url.path().ends_with("/deepai_code/chat/completions") =>
            {
                headers
            }
            Self::Qwenwork { headers }
                if messages || url.path().ends_with("/v1/chat/completions") =>
            {
                headers
            }
            Self::Workbuddy { headers } if url.path().ends_with("/v2/chat/completions") => headers,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        let mut result = HeaderMap::new();
        for (key, value) in fields {
            if !self.allows(key, messages) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name =
                HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
            let mut field = HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
            if matches!(self, Self::Deepai { .. } | Self::Zai { .. })
                || matches!(
                    key.as_str(),
                    "authorization" | "x-api-key" | "x-session-id" | "x-session-affinity"
                )
            {
                field.set_sensitive(true);
            }
            result.insert(name, field);
        }
        let auth = if matches!(self, Self::Deepai { .. }) {
            "api-key"
        } else {
            "authorization"
        };
        if !result.contains_key(auth) || !result.contains_key(header::CONTENT_TYPE) {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deepai_generation_keeps_keys_scoped() {
        let mut headers = BTreeMap::from([
            ("api-key".to_owned(), "fixture".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]);
        let adapter = Provider::Deepai {
            headers: headers.clone(),
        };
        let url = Url::parse("https://example.invalid/deepai_code/responses").unwrap();
        assert!(adapter.headers(&url).unwrap()["api-key"].is_sensitive());
        assert!(adapter.manual_redirect());
        assert!(adapter.headers(&url.join("/responses").unwrap()).is_err());
        headers.insert("authorization".to_owned(), "other".to_owned());
        assert!(Provider::Deepai { headers }.headers(&url).is_err());
    }
    #[test]
    fn enforces_adapter_path_and_header_boundaries() {
        let url = Url::parse("https://example.invalid/v1/messages").unwrap();
        let mut headers = BTreeMap::from([
            ("authorization".to_owned(), "Bearer fixture".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-api-key".to_owned(), "fixture".to_owned()),
        ]);
        let qwen = Provider::Qwenwork {
            headers: headers.clone(),
        };
        assert!(qwen.headers(&url).unwrap()["x-api-key"].is_sensitive());
        assert!(
            Provider::Workbuddy {
                headers: headers.clone()
            }
            .headers(&url)
            .is_err()
        );
        for key in [
            "host",
            "x-pg-input",
            "x-relay-key",
            "connection",
            "proxy-authorization",
        ] {
            headers.insert(key.to_owned(), "invalid".into());
            assert!(
                Provider::Qwenwork {
                    headers: headers.clone()
                }
                .headers(&url)
                .is_err()
            );
            headers.remove(key);
        }
    }
}
