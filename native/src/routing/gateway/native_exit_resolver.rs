//! Resolves the user's configured network exit (`direct`, `proxy`, `relay`, `proxy-pool`)
//! with strict isolation: a disabled, missing, or unhealthy route NEVER falls back to Direct.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_vpn_common::ExitScope;
use super::proxy_pool::ProxyPool;
use serde_json::Value;
use std::collections::HashSet;

/// Returns `"surfshark"`, `"psiphon"`, or active `"tor"` pool when `route_id` represents an exit-group route.
pub fn exit_group_of(settings: &Value, route_id: &str) -> Option<&'static str> {
    if route_id == "surfshark" {
        return Some("surfshark");
    }
    if route_id == "psiphon" {
        return Some("psiphon");
    }
    if route_id == "tor" && super::tor_opencode_pool::is_active() {
        return Some("tor");
    }
    let url = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        })
        .and_then(|r| r.get("url").and_then(Value::as_str))
        .unwrap_or("");
    if url.starts_with("surfshark://") {
        Some("surfshark")
    } else if url.starts_with("psiphon://") {
        Some("psiphon")
    } else if url.starts_with("tor://") && super::tor_opencode_pool::is_active() {
        Some("tor")
    } else {
        None
    }
}

/// Choose a provider-specific turn once per request. Retries skip tried URLs.
pub fn resolve_proxy_pool_exit(
    settings: &Value,
    proxies: &ProxyPool,
    now_ms: u64,
    tried: &HashSet<String>,
    provider: &str,
    scope: ExitScope,
) -> Result<(String, Exit), String> {
    let mode = settings
        .pointer("/pool/mode")
        .or_else(|| settings.pointer("/proxyPool/mode"))
        .and_then(Value::as_str)
        .unwrap_or("ready");
    let route_urls = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some("proxy-pool"))
        })
        .and_then(|r| r.get("poolUrls"))
        .and_then(Value::as_array);
    let selected_urls: Vec<String> = route_urls
        .or_else(|| settings.pointer("/proxyPool/poolUrls").and_then(Value::as_array))
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let deep = settings.pointer("/pool/deepTest").and_then(Value::as_bool);
    let mut entries: Vec<_> = proxies
        .list()
        .into_iter()
        .filter(|p| {
            p.enabled
                && p.cooldown_until_ms <= now_ms
                && p.exhausted_until_ms <= now_ms
                && (scope != ExitScope::OpenCode || match deep {
                    Some(required) => super::proxy_pool::is_entry_usable(p, required, now_ms),
                    None => !matches!(p.status.as_str(), "blocked" | "bad" | "unreachable"),
                })
                && !tried.contains(&p.url)
                && (mode != "selected"
                    || selected_urls.is_empty()
                    || selected_urls.iter().any(|u| {
                        u == &p.url
                            || u == &super::proxy_pool::mask_proxy_url(&p.url)
                            || u == &super::proxy_pool::bare_proxy_key(&p.url)
                    }))
        })
        .collect();
    if entries.is_empty() {
        return Err("No healthy proxy available in proxy-pool".into());
    }
    entries.sort_by_key(|p| p.latency_ms.unwrap_or(u64::MAX));
    let index = if settings["strategy"] == "round_robin" && tried.is_empty()
        && scope != ExitScope::Zai {
        proxies.next_turn(provider,entries.len())
    } else { 0 };
    let url = entries.swap_remove(index).url;
    Ok((url.clone(), Exit::Proxy { url }))
}

pub fn resolve_exit(
    settings: &Value,
    provider_route_id: Option<&str>,
    proxies: &ProxyPool,
    now_ms: u64,
) -> Result<(String, Exit), String> {
    resolve_scoped_exit(settings, provider_route_id, proxies, now_ms, ExitScope::OpenCode)
}

/// Use the saved provider kind for catalog requests, including custom OpenCode servers.
pub fn catalog_scope(settings: &Value, id: &str) -> ExitScope {
    let provider = settings["providers"].as_array()
        .and_then(|rows| rows.iter().find(|p| p["id"].as_str() == Some(id)))
        .unwrap_or(&Value::Null);
    match provider["kind"].as_str().filter(|kind| !kind.is_empty()) {
        Some(kind) => ExitScope::for_provider(kind, provider),
        None if id == "kilo" => ExitScope::Kilo,
        None if id == "opencode" => ExitScope::OpenCode,
        None => ExitScope::Other,
    }
}

#[test]
fn discovery_uses_the_same_provider_scope_as_inference() {
    let settings = serde_json::json!({"providers":[
        {"id":"local","kind":"opencode","baseUrl":"http://localhost"},
        {"id":"alias","kind":"kilo"},{"id":"free-id","kind":"free"}
    ]});
    for (id, expected) in [
        ("local", ExitScope::Other), ("new", ExitScope::Other),
        ("alias", ExitScope::Kilo), ("kilo", ExitScope::Kilo),
        ("free-id", ExitScope::OpenCode), ("opencode", ExitScope::OpenCode)
    ] {
        assert_eq!(catalog_scope(&settings, id), expected);
    }
}

pub fn resolve_manual_exit(
    settings: &Value,
    provider_route_id: Option<&str>,
    proxies: &ProxyPool,
    now_ms: u64,
) -> Result<(String, Exit), String> {
    resolve_scoped_exit(settings, provider_route_id, proxies, now_ms, ExitScope::Other)
}

pub fn resolve_scoped_exit(
    settings: &Value,
    provider_route_id: Option<&str>,
    proxies: &ProxyPool,
    now_ms: u64,
    scope: ExitScope,
) -> Result<(String, Exit), String> {
    let route_id = provider_route_id
        .filter(|s| !s.is_empty())
        .or_else(|| settings.get("routeId").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or("direct");

    if route_id == "proxy-pool" {
        let mode = settings
            .pointer("/pool/mode")
            .or_else(|| settings.pointer("/proxyPool/mode"))
            .and_then(Value::as_str)
            .unwrap_or("ready");
        let route_urls = settings
            .get("routes")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some("proxy-pool"))
            })
            .and_then(|r| r.get("poolUrls"))
            .and_then(Value::as_array);
        let selected_urls: Vec<String> = route_urls
            .or_else(|| settings.pointer("/proxyPool/poolUrls").and_then(Value::as_array))
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let entry = if mode == "selected" && !selected_urls.is_empty() {
            proxies
                .list()
                .into_iter()
                .filter(|p| {
                    p.enabled
                        && p.cooldown_until_ms <= now_ms
                        && p.exhausted_until_ms <= now_ms
                        && selected_urls.iter().any(|u| {
                            u == &p.url
                                || u == &super::proxy_pool::mask_proxy_url(&p.url)
                                || u == &super::proxy_pool::bare_proxy_key(&p.url)
                        })
                })
                .min_by_key(|p| p.latency_ms.unwrap_or(u64::MAX))
        } else {
            proxies.select_fastest(now_ms)
        };
        let entry =
            entry.ok_or_else(|| "No healthy proxy available in proxy-pool".to_owned())?;
        return Ok((route_id.to_owned(), Exit::Proxy { url: entry.url }));
    }

    if route_id == "deepai-proxy-pool" {
        let pool_url = settings
            .get("routes")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some("deepai-proxy-pool"))
            })
            .filter(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(true))
            .and_then(|r| r.get("poolUrls").and_then(Value::as_array))
            .and_then(|a| a.iter().filter_map(Value::as_str).find(|s| !s.is_empty()))
            .map(str::to_owned);
        let url = pool_url
            .ok_or_else(|| "No clean DeepAI proxy available in deepai-proxy-pool".to_owned())?;
        return Ok((route_id.to_owned(), Exit::Proxy { url }));
    }

    if matches!(
        route_id,
        "psiphon" | "surfshark" | "warp" | "tor" | "lantern" | "urnetwork" | "mullvad" | "windscribe"
    ) {
        let disabled_in_routes = settings
            .get("routes")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
            })
            .is_some_and(|r| r.get("enabled").and_then(Value::as_bool) == Some(false));
        if disabled_in_routes {
            return Err(format!("Selected route '{route_id}' is disabled"));
        }
        return resolve_managed_vpn(settings, route_id, route_id, scope);
    }

    let routes = settings.get("routes").and_then(Value::as_array);
    let found = routes.and_then(|arr| {
        arr.iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
    });

    match found {
        None if route_id == "direct" => Ok(("direct".to_owned(), Exit::Direct {})),
        None => Err(format!("Selected route '{route_id}' was not found")),
        Some(r) => {
            let enabled = r.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled {
                return Err(format!("Selected route '{route_id}' is disabled"));
            }
            let kind = r.get("kind").and_then(Value::as_str).unwrap_or("direct");
            let url = r.get("url").and_then(Value::as_str).unwrap_or("");
            if let Some(label) = [
                ("psiphon://", "psiphon"),
                ("surfshark://", "surfshark"),
                ("warp://", "warp"),
                ("tor://", "tor"),
                ("lantern://", "lantern"),
                ("urnetwork://", "urnetwork"),
                ("mullvad://", "mullvad"),
                ("windscribe://", "windscribe"),
            ]
            .iter()
            .find_map(|(prefix, name)| url.starts_with(prefix).then_some(*name))
            {
                return resolve_managed_vpn(settings, route_id, label, scope);
            }
            match kind {
                "direct" => Ok((route_id.to_owned(), Exit::Direct {})),
                "proxy" | "warp" | "psiphon" | "surfshark" => {
                    if url.is_empty() {
                        return Err(format!("Route '{route_id}' has no proxy URL"));
                    }
                    Ok((
                        route_id.to_owned(),
                        Exit::Proxy {
                            url: url.to_owned(),
                        },
                    ))
                }
                "relay" => {
                    if url.is_empty() {
                        return Err(format!("Relay route '{route_id}' has no URL"));
                    }
                    let key = r
                        .get("token")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    Ok((
                        route_id.to_owned(),
                        Exit::Relay {
                            url: url.to_owned(),
                            key,
                            avoid: None,
                        },
                    ))
                }
                other => Err(format!("Unsupported route kind '{other}'")),
            }
        }
    }
}

fn resolve_managed_vpn(
    settings: &Value,
    route_id: &str,
    label: &str,
    scope: ExitScope,
) -> Result<(String, Exit), String> {
    match label {
        "psiphon" => super::native_psiphon::pick_exit(settings, &HashSet::new(), scope)
            .map(|pick| pick.port)
            .map(|p| {
                (
                    route_id.to_owned(),
                    Exit::Proxy {
                        url: format!("socks5h://127.0.0.1:{p}"),
                    },
                )
            })
            .ok_or_else(|| "Selected VPN route 'psiphon' is not connected".to_owned()),
        "surfshark" => super::native_surfshark::pick_exit(settings, &HashSet::new(), scope)
            .map(|pick| pick.port)
            .map(|p| {
                (
                    route_id.to_owned(),
                    Exit::Proxy {
                        url: format!("socks5h://127.0.0.1:{p}"),
                    },
                )
            })
            .ok_or_else(|| "Selected VPN route 'surfshark' is not connected".to_owned()),
        "warp" => super::native_warp::pick_live_port(settings)
            .map(|p| {
                (
                    route_id.to_owned(),
                    Exit::Proxy {
                        url: format!("socks5h://127.0.0.1:{p}"),
                    },
                )
            })
            .ok_or_else(|| "Selected VPN route 'warp' is not connected".to_owned()),
        "tor" => {
            let pooled = super::tor_opencode_pool::is_active()
                .then(|| {
                    super::tor_opencode_pool::pick_exit(
                        &HashSet::new(),
                        super::native_vpn_common::ExitScope::Other,
                    )
                    .map(|p| p.socks_url)
                })
                .flatten();
            pooled
                .or_else(super::native_tor::live_proxy_url)
                .map(|url| (route_id.to_owned(), Exit::Proxy { url }))
                .ok_or_else(|| "Selected VPN route 'tor' is not connected".to_owned())
        }
        "lantern" => super::native_lantern::live_proxy_url()
            .map(|url| (route_id.to_owned(), Exit::Proxy { url }))
            .ok_or_else(|| "Selected VPN route 'lantern' is not connected".to_owned()),
        "urnetwork" => super::native_urnetwork::live_proxy_url()
            .map(|url| (route_id.to_owned(), Exit::Proxy { url }))
            .ok_or_else(|| "Selected VPN route 'urnetwork' is not connected".to_owned()),
        "mullvad" | "windscribe" => {
            if super::native_vpn_clients::is_connected(label) {
                Ok((route_id.to_owned(), Exit::Direct {}))
            } else {
                Err(format!("Selected VPN route '{label}' is not connected"))
            }
        }
        _ => Err(format!("Selected VPN route '{label}' is not connected")),
    }
}

/// Builds a `reqwest::Client` bound strictly to `exit` (never falling back to Direct).
/// Rejects `Exit::Relay` because relays require URL rewriting and signing headers via `Exit::relay`.
pub fn reqwest_client_for_exit(
    direct: &reqwest::Client,
    exit: &Exit,
) -> Result<reqwest::Client, String> {
    match exit {
        Exit::Direct {} => Ok(direct.clone()),
        Exit::Relay { .. } => Err(
            "Relay routes require relay header signing and cannot use a plain client".to_owned(),
        ),
        Exit::Proxy { url } => {
            let proxy = reqwest::Proxy::all(url).map_err(|e| format!("Invalid proxy URL: {e}"))?;
            reqwest::Client::builder()
                .no_proxy()
                .proxy(proxy)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| format!("Failed to build proxy client: {e}"))
        }
    }
}

/// Builds a `reqwest::RequestBuilder` bound strictly to `exit` (`direct`, `proxy`, or `relay`).
/// For `Exit::Relay`, rewrites the destination URL to the relay and injects signed `x-relay-*` headers.
pub fn request_for_exit(
    direct: &reqwest::Client,
    exit: &Exit,
    method: reqwest::Method,
    raw_url: &str,
) -> Result<reqwest::RequestBuilder, String> {
    let mut url = url::Url::parse(raw_url).map_err(|e| format!("Invalid target URL: {e}"))?;
    let relay_headers = exit
        .relay(&mut url)
        .map_err(|st| format!("Relay exit rejected target (HTTP {})", st.as_u16()))?;
    let client = exit
        .clone()
        .client(direct)
        .map_err(|st| format!("Failed to build exit client (HTTP {})", st.as_u16()))?;
    let mut req = client.request(method, url);
    if let Some(hdrs) = relay_headers {
        req = req.headers(hdrs);
    }
    Ok(req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enforces_explicit_exit_and_never_falls_back_to_direct() {
        let pool = ProxyPool::default();
        let settings = json!({
            "routeId": "direct",
            "routes": [
                { "id": "direct", "kind": "direct", "enabled": false },
                { "id": "px1", "kind": "proxy", "enabled": true, "url": "http://127.0.0.1:8080" },
                { "id": "rel1", "kind": "relay", "enabled": true, "url": "https://relay.example/", "token": "rk" },
            ]
        });
        assert!(resolve_exit(&settings, None, &pool, 1000).is_err());
        assert!(resolve_exit(&settings, Some("missing"), &pool, 1000).is_err());
        assert!(resolve_exit(&settings, Some("proxy-pool"), &pool, 1000).is_err());

        let (id, exit) = resolve_exit(&settings, Some("px1"), &pool, 1000).unwrap();
        assert_eq!(id, "px1");
        assert!(matches!(exit, Exit::Proxy { url } if url == "http://127.0.0.1:8080"));

        let (rid, rexit) = resolve_exit(&settings, Some("rel1"), &pool, 1000).unwrap();
        assert_eq!(rid, "rel1");
        assert!(matches!(rexit, Exit::Relay { key: Some(ref k), .. } if k == "rk"));
        // Plain reqwest client must refuse Relay exits rather than silently leaking Direct.
        assert!(reqwest_client_for_exit(&reqwest::Client::new(), &rexit).is_err());

        pool.add("p1", "socks5://127.0.0.1:1080").unwrap();
        let (pid, _) = resolve_exit(&settings, Some("proxy-pool"), &pool, 1000).unwrap();
        assert_eq!(pid, "proxy-pool");

        let disabled_vpn = json!({
            "routes": [
                { "id": "surfshark", "kind": "proxy", "enabled": false, "url": "surfshark://local" }
            ]
        });
        assert!(matches!(
            resolve_exit(&disabled_vpn, Some("surfshark"), &pool, 1000),
            Err(e) if e.contains("disabled")
        ));
    }

    #[tokio::test]
    async fn forwards_relay_exit_with_signed_headers_to_relay_listener() {
        use axum::{Router, http::HeaderMap, routing::post};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/relay",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["x-relay-key"], "rk-live");
                assert_eq!(headers["x-relay-target"], "https://api.example.com");
                assert_eq!(headers["x-relay-path"], "/v1/chat/completions");
                "relayed-ok"
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let exit = Exit::Relay {
            url: format!("http://{addr}/relay"),
            key: Some("rk-live".into()),
            avoid: None,
        };
        let resp = request_for_exit(
            &reqwest::Client::new(),
            &exit,
            reqwest::Method::POST,
            "https://api.example.com/v1/chat/completions",
        )
        .unwrap()
        .send()
        .await
        .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.text().await.unwrap(), "relayed-ok");
    }
}
