//! Native Rust `publicSettings()` projection matching `backend/state.ts:255-262`.
//! Strips private provider pools and `admin`, masks credentials, redacts URL userinfo
//! and secret query parameters, and hides ephemeral signup routes.
#![allow(dead_code)]
use serde_json::{Map, Value};
use url::Url;

const MASK: &str = "••••••••";
const STRIPPED_KEYS: &[&str] = &[
    "admin",
    "zai",
    "workbuddy",
    "qwenwork",
    "deepai",
    "freebuff",
    "surfshark",
    "urnetwork",
];

fn is_secret_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "key",
        "token",
        "secret",
        "auth",
        "pass",
        "sig",
        "credential",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn redact_url(raw: &str) -> String {
    let Ok(mut url) = Url::parse(raw) else {
        return raw.to_owned();
    };
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("redacted");
        let _ = url.set_password(Some("redacted"));
    }
    url.to_string()
}

pub fn mask_url(raw: &str) -> String {
    let redacted = redact_url(raw);
    let Ok(mut url) = Url::parse(&redacted) else {
        return raw.to_owned();
    };
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| {
            if is_secret_param(&k) && !v.is_empty() {
                (k.into_owned(), MASK.to_owned())
            } else {
                (k.into_owned(), v.into_owned())
            }
        })
        .collect();
    if !pairs.is_empty() {
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
    url.to_string()
}

fn mask_string_map(val: &Value) -> Value {
    let Some(obj) = val.as_object() else {
        return val.clone();
    };
    let mut out = Map::new();
    for k in obj.keys() {
        out.insert(k.clone(), Value::String(MASK.to_owned()));
    }
    Value::Object(out)
}

pub fn public_settings(raw: &Value) -> Value {
    let Some(src) = raw.as_object() else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    for (k, v) in src {
        if STRIPPED_KEYS.contains(&k.as_str()) {
            continue;
        }
        match k.as_str() {
            "https" => {
                // The vault can contain inline private keys. Only project public TLS fields.
                let mut tls = Map::new();
                for field in [
                    "mode", "domain", "ip", "port", "httpPort", "redirect", "staging",
                    "hsts", "bindHost", "email", "issuedAt", "expiresAt", "issuer",
                ] {
                    if let Some(value) = v.get(field)
                        && (value.is_string() || value.is_boolean() || value.is_number())
                    {
                        tls.insert(field.into(), value.clone());
                    }
                }
                for field in ["certPem", "keyPem"] {
                    if let Some(pem) = v.get(field).and_then(Value::as_str) {
                        tls.insert(field.into(), Value::from(if pem.is_empty() { "" } else { MASK }));
                    }
                }
                out.insert(k.clone(), Value::Object(tls));
            }
            "deployTokens" => {
                if let Some(obj) = v.as_object() {
                    let mut masked = Map::new();
                    for (name, tok) in obj {
                        if tok.as_str().is_some_and(|s| !s.is_empty()) {
                            masked.insert(name.clone(), Value::String(MASK.to_owned()));
                        }
                    }
                    out.insert(k.clone(), Value::Object(masked));
                }
            }
            "notify" => {
                if let Some(obj) = v.as_object() {
                    let mut next = obj.clone();
                    let has_hook = obj
                        .get("webhookUrl")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    next.insert(
                        "webhookUrl".into(),
                        Value::String(if has_hook { MASK } else { "" }.to_owned()),
                    );
                    out.insert(k.clone(), Value::Object(next));
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            "providers" => {
                if let Some(arr) = v.as_array() {
                    let masked: Vec<Value> = arr
                        .iter()
                        .map(|p| {
                            let Some(mut obj) = p.as_object().cloned() else {
                                return p.clone();
                            };
                            let has_key = obj
                                .get("apiKey")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty());
                            obj.insert(
                                "apiKey".into(),
                                Value::String(if has_key { MASK } else { "" }.to_owned()),
                            );
                            Value::Object(obj)
                        })
                        .collect();
                    out.insert(k.clone(), Value::Array(masked));
                }
            }
            "routes" => {
                if let Some(arr) = v.as_array() {
                    let masked: Vec<Value> = arr
                        .iter()
                        .filter(|r| !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false))
                        .map(|r| {
                            let Some(mut obj) = r.as_object().cloned() else {
                                return r.clone();
                            };
                            let has_tok = obj
                                .get("token")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty());
                            obj.insert(
                                "token".into(),
                                Value::String(if has_tok { MASK } else { "" }.to_owned()),
                            );
                            if let Some(url) = obj.get("url").and_then(Value::as_str) {
                                obj.insert("url".into(), Value::String(redact_url(url)));
                            }
                            Value::Object(obj)
                        })
                        .collect();
                    out.insert(k.clone(), Value::Array(masked));
                }
            }
            "mcp" => {
                if let Some(obj) = v.as_object() {
                    let mut next = obj.clone();
                    if let Some(servers) = obj.get("servers").and_then(Value::as_array) {
                        let masked: Vec<Value> = servers
                            .iter()
                            .map(|s| {
                                let Some(mut sobj) = s.as_object().cloned() else {
                                    return s.clone();
                                };
                                if let Some(u) = sobj.get("url").and_then(Value::as_str)
                                    && !u.is_empty()
                                {
                                    sobj.insert("url".into(), Value::String(mask_url(u)));
                                }
                                if let Some(h) = sobj.get("headers") {
                                    sobj.insert("headers".into(), mask_string_map(h));
                                }
                                if let Some(e) = sobj.get("env") {
                                    sobj.insert("env".into(), mask_string_map(e));
                                }
                                Value::Object(sobj)
                            })
                            .collect();
                        next.insert("servers".into(), Value::Array(masked));
                    }
                    out.insert(k.clone(), Value::Object(next));
                }
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn public_tls_settings_never_include_inline_key_material() {
        let input = serde_json::json!({"https":{
            "mode":"custom", "port":8443, "keyPem":"private-fixture", "certPem":"cert-fixture",
            "futureField":{"secret":"unknown-fixture"}
        }});
        let view = public_settings(&input);
        assert_eq!(view["https"]["port"], 8443);
        assert_eq!(view["https"]["keyPem"], MASK);
        assert!(!view.to_string().contains("fixture"));
        assert_eq!(input["https"]["keyPem"], "private-fixture");
    }

    #[test]
    fn strips_private_pools_and_masks_all_secrets() {
        let input = json!({
            "enabled": true,
            "admin": { "password": { "hash": "secret" } },
            "zai": { "accounts": [{ "token": "jwt" }] },
            "freebuff": { "accounts": [] },
            "deployTokens": { "vercel": "vc-secret", "empty": "" },
            "notify": { "webhookUrl": "https://hooks.example/abc" },
            "providers": [
                { "id": "p1", "apiKey": "sk-123" },
                { "id": "p2", "apiKey": "" }
            ],
            "routes": [
                { "id": "r1", "url": "http://alice:pw@proxy.example:8080", "token": "rt-1" },
                { "id": "eph", "ephemeral": true, "url": "http://hidden" }
            ],
            "mcp": {
                "servers": [
                    {
                        "id": "m1",
                        "url": "https://mcp.example/sse?api_key=real&mode=fast",
                        "headers": { "Authorization": "Bearer s" },
                        "env": { "TOKEN": "v" }
                    }
                ]
            }
        });
        let out = public_settings(&input);
        assert_eq!(out["enabled"], true);
        for key in STRIPPED_KEYS {
            assert!(out.get(*key).is_none(), "{key} must be stripped");
        }
        assert_eq!(out["deployTokens"]["vercel"], MASK);
        assert!(out["deployTokens"].get("empty").is_none());
        assert_eq!(out["notify"]["webhookUrl"], MASK);
        assert_eq!(out["providers"][0]["apiKey"], MASK);
        assert_eq!(out["providers"][1]["apiKey"], "");
        assert_eq!(out["routes"].as_array().unwrap().len(), 1);
        assert_eq!(out["routes"][0]["token"], MASK);
        assert_eq!(
            out["routes"][0]["url"],
            "http://redacted:redacted@proxy.example:8080/"
        );
        let mcp_url = out["mcp"]["servers"][0]["url"].as_str().unwrap();
        assert!(mcp_url.contains("api_key=%E2%80%A2") || mcp_url.contains("mode=fast"));
        assert!(!mcp_url.contains("real"));
        assert_eq!(out["mcp"]["servers"][0]["headers"]["Authorization"], MASK);
        assert_eq!(out["mcp"]["servers"][0]["env"]["TOKEN"], MASK);
    }
}
