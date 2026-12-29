//! Native Rust VPN helper binary discovery and live `VpnSupervisor` launch
//! for `usque` (WARP), `psiphon-tunnel-core` (Psiphon), and `wireproxy` (Surfshark).
//! Uses `vpn_config` loopback-only builders and never fabricates running state.
#![allow(dead_code)]
use super::native_relay_deploy::{self, DeployInput, DeployUpdate, Endpoints};
use super::native_server::StandaloneState;
use super::vpn_config;
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn binary_name(service: &str) -> &'static str {
    match service {
        "warp" => {
            if cfg!(windows) {
                "usque.exe"
            } else {
                "usque"
            }
        }
        "psiphon" => {
            if cfg!(windows) {
                "psiphon-tunnel-core.exe"
            } else {
                "psiphon-tunnel-core"
            }
        }
        _ => {
            if cfg!(windows) {
                "wireproxy.exe"
            } else {
                "wireproxy"
            }
        }
    }
}

fn service_subdir_and_aliases(binary: &str) -> (&'static str, &'static [&'static str]) {
    let lower = binary.to_ascii_lowercase();
    if lower.starts_with("usque") {
        (
            "warp",
            if cfg!(windows) {
                &["usque-windows-amd64.exe", "usque.exe"]
            } else if cfg!(target_arch = "aarch64") {
                &["usque-linux-arm64", "usque"]
            } else {
                &["usque-linux-amd64", "usque"]
            },
        )
    } else if lower.starts_with("psiphon") {
        (
            "psiphon",
            super::native_vpn_common::psiphon_names(cfg!(windows), std::env::consts::ARCH),
        )
    } else if lower.starts_with("wireproxy") {
        (
            "surfshark",
            if cfg!(windows) {
                &["wireproxy-windows-amd64.exe", "wireproxy.exe"]
            } else if cfg!(target_arch = "aarch64") {
                &["wireproxy-linux-arm64", "wireproxy"]
            } else {
                &["wireproxy-linux-amd64", "wireproxy"]
            },
        )
    } else {
        ("", &[])
    }
}

pub fn find_binary(binary: &str) -> Option<PathBuf> {
    let (subdir, aliases) = service_subdir_and_aliases(binary);
    let mut names: Vec<&str> = Vec::with_capacity(aliases.len() + 1);
    for a in aliases {
        if !names.contains(a) {
            names.push(a);
        }
    }
    if !names.contains(&binary) {
        names.push(binary);
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.to_path_buf());
        // Walk up to repo root when running `native/target/{debug,release}/polygate-v2.exe`
        // or deeper Cargo test artifacts under `native/target/debug/build/.../out/`.
        for anc in dir.ancestors().skip(1).take(8) {
            if anc.join("resources").is_dir() {
                roots.push(anc.to_path_buf());
                break;
            }
        }
    }
    if cfg!(debug_assertions)
        && let Some(repo) = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent()
        && repo.join("resources").is_dir()
    {
        roots.push(repo.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join("resources").is_dir()
    {
        roots.push(cwd);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("PolyGate-v2"));
    }

    for root in &roots {
        for name in &names {
            let direct = root.join(name);
            if direct.is_file() {
                return Some(direct);
            }
            let in_res = root.join("resources").join(name);
            if in_res.is_file() {
                return Some(in_res);
            }
            if !subdir.is_empty() {
                let in_sub = root.join("resources").join(subdir).join(name);
                if in_sub.is_file() {
                    return Some(in_sub);
                }
            }
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .find_map(|d| names.iter().map(|n| d.join(n)).find(|cand| cand.is_file()))
    })
}

/// Discovers the helper binary and, if configured, launches it under `VpnSupervisor`
/// with validated loopback-only configuration under `state/vpn/`.
pub fn rotate_service(state: &StandaloneState, service: &str, settings: &Value) -> Value {
    match service {
        "warp" => state.providers.warp.stop(),
        "psiphon" => state.providers.psiphon.stop(),
        _ => state.providers.surfshark.stop(),
    }
    connect_service(state, service, settings)
}

pub fn update_status(service: &str) -> Value {
    let binary = binary_name(service);
    let found = find_binary(binary);
    json!({
        "ok": found.is_some(),
        "installed": found.is_some(),
        "binary": binary,
        "path": found.map(|p| p.to_string_lossy().into_owned()),
    })
}

pub fn connect_service(state: &StandaloneState, service: &str, settings: &Value) -> Value {
    let binary = binary_name(service);
    let Some(path) = find_binary(binary) else {
        return json!({
            "ok": false,
            "installed": false,
            "running": false,
            "binary": binary,
            "error": format!("{binary} is not installed on this machine"),
        });
    };
    let vpn_dir = state.backend.state_dir.join("vpn");
    if let Err(e) = std::fs::create_dir_all(&vpn_dir) {
        return json!({
            "ok": false,
            "installed": true,
            "running": false,
            "path": path.to_string_lossy(),
            "binary": binary,
            "error": format!("Cannot prepare VPN directory: {e}"),
        });
    }
    match service {
        "warp" => {
            let cfg = settings.get("warp").unwrap_or(&Value::Null);
            let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(40000) as u16;
            let cfg_path = vpn_dir.join("usque.json");
            if !cfg_path.is_file() {
                return json!({
                    "ok": false,
                    "installed": true,
                    "running": false,
                    "path": path.to_string_lossy(),
                    "binary": binary,
                    "error": "WARP config (state/vpn/usque.json) is missing; register a WARP profile first.",
                });
            }
            let args = match vpn_config::build_usque_args(&cfg_path.to_string_lossy(), port) {
                Ok(a) => a,
                Err(e) => {
                    return json!({ "ok": false, "installed": true, "running": false, "error": e });
                }
            };
            match state.providers.warp.start(&path, &args) {
                Ok(pid) => json!({
                    "ok": true, "installed": true, "running": true,
                    "pid": pid, "port": port, "path": path.to_string_lossy(), "binary": binary,
                }),
                Err(e) => json!({
                    "ok": false, "installed": true, "running": false,
                    "path": path.to_string_lossy(), "binary": binary, "error": e,
                }),
            }
        }
        "psiphon" => {
            let cfg = settings.get("psiphon").unwrap_or(&Value::Null);
            let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(40001) as u16;
            let region = cfg
                .get("pinned")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    cfg.get("regions")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| cfg.get("region").and_then(Value::as_str).filter(|s| !s.is_empty()));
            let psi_dir = vpn_dir.join("psiphon");
            let _ = std::fs::create_dir_all(&psi_dir);
            let doc = match vpn_config::build_psiphon_config(
                port,
                region,
                &psi_dir.to_string_lossy(),
            ) {
                Ok(d) => d,
                Err(e) => {
                    return json!({ "ok": false, "installed": true, "running": false, "error": e });
                }
            };
            let cfg_path = vpn_dir.join("psiphon.json");
            if let Err(e) = std::fs::write(&cfg_path, doc.to_string()) {
                return json!({ "ok": false, "installed": true, "running": false, "error": e.to_string() });
            }
            let args = vec![
                "-config".to_owned(),
                cfg_path.to_string_lossy().into_owned(),
            ];
            match state.providers.psiphon.start(&path, &args) {
                Ok(pid) => json!({
                    "ok": true, "installed": true, "running": true,
                    "pid": pid, "port": port, "path": path.to_string_lossy(), "binary": binary,
                }),
                Err(e) => json!({
                    "ok": false, "installed": true, "running": false,
                    "path": path.to_string_lossy(), "binary": binary, "error": e,
                }),
            }
        }
        _ => {
            let cfg = settings.get("surfshark").unwrap_or(&Value::Null);
            let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(40002) as u16;
            let priv_key = cfg.get("privateKey").and_then(Value::as_str).unwrap_or("");
            let address = cfg.get("address").and_then(Value::as_str).unwrap_or("");
            let pub_key = cfg.get("publicKey").and_then(Value::as_str).unwrap_or("");
            let endpoint = cfg.get("endpoint").and_then(Value::as_str).unwrap_or("");
            if priv_key.is_empty()
                || address.is_empty()
                || pub_key.is_empty()
                || endpoint.is_empty()
            {
                return json!({
                    "ok": false,
                    "installed": true,
                    "running": false,
                    "path": path.to_string_lossy(),
                    "binary": binary,
                    "error": "WireGuard key/address/endpoint not configured for Surfshark.",
                });
            }
            let ini = match vpn_config::build_wireproxy_config(
                priv_key, address, pub_key, endpoint, port,
            ) {
                Ok(s) => s,
                Err(e) => {
                    return json!({ "ok": false, "installed": true, "running": false, "error": e });
                }
            };
            let cfg_path = vpn_dir.join("wireproxy.conf");
            if let Err(e) = std::fs::write(&cfg_path, ini) {
                return json!({ "ok": false, "installed": true, "running": false, "error": e.to_string() });
            }
            let args = vec!["-c".to_owned(), cfg_path.to_string_lossy().into_owned()];
            match state.providers.surfshark.start(&path, &args) {
                Ok(pid) => json!({
                    "ok": true, "installed": true, "running": true,
                    "pid": pid, "port": port, "path": path.to_string_lossy(), "binary": binary,
                }),
                Err(e) => json!({
                    "ok": false, "installed": true, "running": false,
                    "path": path.to_string_lossy(), "binary": binary, "error": e,
                }),
            }
        }
    }
}

/// Relay deployment and API cleanup only need outbound internet; when the selected
/// data route (for example Surfshark while its Auto-Pool is still scanning) is not
/// connected yet, fall back to Direct instead of failing the deploy dialog.
pub(super) fn deploy_exit(
    state: &StandaloneState,
    settings: &Value,
    now: u64,
) -> super::compatible_exit::Exit {
    super::native_exit_resolver::resolve_exit(settings, None, &state.proxies, now)
        .map(|(_, exit)| exit)
        .unwrap_or(super::compatible_exit::Exit::Direct {})
}

/// Shared handler for `POST /admin/relays/deploy`.
pub async fn handle_relay_deploy(
    state: &StandaloneState,
    val: Value,
) -> (axum::http::StatusCode, Value) {
    let platform = val
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let Some(settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "no_settings" }),
        );
    };
    let use_saved = val.get("useSaved").and_then(Value::as_bool) == Some(true);
    let token = if use_saved {
        settings
            .get("deployTokens")
            .and_then(|m| m.get(&platform))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    } else {
        val.get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    if use_saved && token.is_empty() {
        let label = match platform.as_str() {
            "vercel" => "Vercel",
            "netlify" => "Netlify",
            "cloudflare" => "Cloudflare",
            "deno" => "Deno Deploy",
            _ => "platform",
        };
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({"ok":false,"error":format!("No {label} token is saved. Enter a token to deploy.")}),
        );
    }
    let account_id = val
        .get("accountId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_owned())
        .or_else(|| {
            settings
                .get("deployAccounts")
                .and_then(|m| m.get(&platform))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let team_id = val
        .get("teamId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let runtime = val
        .get("runtime")
        .and_then(Value::as_str)
        .filter(|s| *s == "node")
        .map(str::to_owned);
    let input = DeployInput {
        platform: platform.clone(),
        token: token.clone(),
        name: val
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned),
        region: val
            .get("region")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned),
        team_id: team_id.clone(),
        runtime: runtime.clone(),
        account_id,
        update: None,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let exit = deploy_exit(state, &settings, now);
    match native_relay_deploy::deploy_relay(
        &state.backend.client,
        exit,
        &Endpoints::default(),
        input,
    )
    .await
    {
        Ok(r) => {
            let route_id = format!("r-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let mut deployed = json!({ "platform": platform, "name": r.name });
            if let Some(reg) = &r.region {
                deployed["region"] = json!(reg);
            }
            if let Some(sid) = &r.site_id {
                deployed["siteId"] = json!(sid);
            }
            if let Some(acct) = &r.account {
                deployed["account"] = json!(acct);
            }
            if platform == "vercel" {
                if let Some(t) = &team_id {
                    deployed["team"] = json!(t);
                }
                deployed["runtime"] = json!(if runtime.as_deref() == Some("node") {
                    "node"
                } else {
                    "bun"
                });
            }
            let label = match platform.as_str() {
                "vercel" => "Vercel",
                "netlify" => "Netlify",
                "cloudflare" => "Cloudflare",
                "deno" => "Deno Deploy",
                _ => "Relay",
            };
            let route_name: String = format!(
                "{label} relay{} ({})",
                r.region
                    .as_deref()
                    .map_or(String::new(), |x| format!(" {x}")),
                r.name
            )
            .chars()
            .take(80)
            .collect();
            let mut route = json!({
                "id": route_id,
                "name": route_name,
                "kind": "relay",
                "url": r.url,
                "token": r.access_token,
                "enabled": true,
                "models": [],
                "deployed": deployed,
            });
            if r.buffered {
                route["buffered"] = json!(true);
            }
            if let Some(only) = &r.only {
                route["only"] = json!(only);
            }
            let remember = val.get("remember").and_then(Value::as_bool) == Some(true) && !use_saved;
            let acct_opt = r.account.clone();
            let saved = crate::storage::update_settings(&state.backend.state_dir, |s| {
                if let Some(root) = s.as_object_mut() {
                    let routes = root.entry("routes").or_insert_with(|| json!([]));
                    if !routes.is_array() {
                        *routes = json!([]);
                    }
                    if let Some(arr) = routes.as_array_mut() {
                        arr.push(route);
                    }
                    if remember {
                        let tokens = root.entry("deployTokens").or_insert_with(|| json!({}));
                        if !tokens.is_object() {
                            *tokens = json!({});
                        }
                        if let Some(map) = tokens.as_object_mut() {
                            map.insert(platform.clone(), json!(token));
                        }
                        if let Some(acct) = &acct_opt {
                            let accts = root.entry("deployAccounts").or_insert_with(|| json!({}));
                            if !accts.is_object() {
                                *accts = json!({});
                            }
                            if let Some(map) = accts.as_object_mut() {
                                map.insert(platform.clone(), json!(acct));
                            }
                        }
                    }
                } else {
                    return Err(());
                }
                Ok::<_, ()>(())
            });
            if !matches!(saved, Ok(Ok(()))) {
                return (axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"ok":false,"error":"The relay was deployed but could not be saved locally. Check the platform before retrying."}));
            }
            (
                axum::http::StatusCode::OK,
                json!({
                    "ok": true, "id": route_id, "name": r.name, "url": r.url,
                    "platform": r.platform, "runtime": r.runtime, "region": r.region,
                    "only": r.only, "reachable": r.reachable, "status": r.status, "detail": r.detail,
                }),
            )
        }
        Err((st, msg)) => (
            axum::http::StatusCode::from_u16(st).unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
            json!({ "ok": false, "error": msg }),
        ),
    }
}

/// Shared handler for `POST /admin/relays/update`.
fn infer_relay_platform_and_name(route: &Value, val: &Value) -> (String, String) {
    let url = route.get("url").and_then(Value::as_str).unwrap_or("");
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    let platform = route
        .pointer("/deployed/platform")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            val.get("platform")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| super::native_metrics::infer_relay_platform_from_url(url))
        .to_owned();
    let name = route
        .pointer("/deployed/name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            val.get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| host.split('.').next().unwrap_or("").to_owned());
    (platform, name)
}

fn persist_deploy_token(
    state_dir: &std::path::Path,
    platform: &str,
    token: &str,
    account_id: Option<&str>,
) {
    if platform.is_empty() || token.is_empty() {
        return;
    }
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(root) = s.as_object_mut() {
            let tokens = root.entry("deployTokens").or_insert_with(|| json!({}));
            if let Some(map) = tokens.as_object_mut() {
                map.insert(platform.to_owned(), json!(token));
            }
            if let Some(acct) = account_id.filter(|a| !a.trim().is_empty()) {
                let accts = root.entry("deployAccounts").or_insert_with(|| json!({}));
                if let Some(map) = accts.as_object_mut() {
                    map.insert(platform.to_owned(), json!(acct));
                }
            }
        }
        Ok::<_, ()>(())
    });
}

pub async fn handle_relay_update(
    state: &StandaloneState,
    val: Value,
) -> (axum::http::StatusCode, Value) {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "no_settings" }),
        );
    };
    let Some(route) = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(id))
        })
        .cloned()
    else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "not_found" }),
        );
    };
    let deployed = route.get("deployed");
    let (platform, inferred_name) = infer_relay_platform_and_name(&route, &val);
    if platform.is_empty() {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "Polygate did not deploy this relay, so it cannot update it." }),
        );
    }
    let Some(access) = route
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "This relay has no access token saved, so it cannot be updated." }),
        );
    };
    let use_saved = val.get("useSaved").and_then(Value::as_bool) == Some(true);
    let remember = val.get("remember").and_then(Value::as_bool) == Some(true);
    let token = if use_saved {
        settings
            .get("deployTokens")
            .and_then(|m| m.get(&platform))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    } else {
        val.get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let account_id = val
        .get("accountId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            deployed
                .and_then(|d| d.get("account"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let input = DeployInput {
        platform: platform.clone(),
        token: token.clone(),
        name: (!inferred_name.is_empty()).then_some(inferred_name),
        region: deployed
            .and_then(|d| d.get("region"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        team_id: deployed
            .and_then(|d| d.get("team"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        runtime: deployed
            .and_then(|d| d.get("runtime"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        account_id: account_id.clone(),
        update: Some(DeployUpdate {
            access: access.to_owned(),
            site_id: deployed
                .and_then(|d| d.get("siteId"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        }),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let exit = deploy_exit(state, &settings, now);
    match native_relay_deploy::deploy_relay(
        &state.backend.client,
        exit,
        &Endpoints::default(),
        input,
    )
    .await
    {
        Ok(r) => {
            if remember && !token.is_empty() {
                persist_deploy_token(
                    &state.backend.state_dir,
                    &platform,
                    &token,
                    account_id.as_deref(),
                );
            }
            if platform == "vercel" && !r.reachable && route["url"] != r.url {
                return (
                    axum::http::StatusCode::BAD_GATEWAY,
                    json!({"ok":false,"error":"Vercel deployed the relay, but its new URL did not return a verified relay response. Check deployment protection and the production alias, then retry Update. The saved URL is unchanged."}),
                );
            }
            let next_url = r.url.clone();
            let buffered = r.buffered;
            let reachable = r.reachable;
            let saved = crate::storage::update_settings(&state.backend.state_dir, |s| {
                if let Some(arr) = s.get_mut("routes").and_then(Value::as_array_mut)
                    && let Some(target) = arr
                        .iter_mut()
                        .find(|x| x.get("id").and_then(Value::as_str) == Some(id))
                    && let Some(obj) = target.as_object_mut()
                {
                    if obj.get("url") != route.get("url") || obj.get("token") != route.get("token")
                        || obj.get("deployed") != route.get("deployed")
                    {
                        return Err(());
                    }
                    if reachable && route["url"] != next_url {
                        for field in ["cooldownUntil","exhaustedUntil","failures","opened","latency"] {
                            obj.remove(field);
                        }
                    }
                    obj.insert("url".into(), json!(next_url));
                    if buffered {
                        obj.insert("buffered".into(), json!(true));
                    } else {
                        obj.remove("buffered");
                    }
                    if reachable {
                        obj.insert("status".into(), json!("healthy"));
                    } else {
                        obj.insert("status".into(), json!("unverified"));
                    }
                    let dep = obj.entry("deployed").or_insert_with(|| json!({}));
                    if let Some(dobj) = dep.as_object_mut() {
                        if let Some(sid) = r.site_id.as_deref().filter(|x| !x.is_empty()) {
                            dobj.insert("siteId".into(), json!(sid));
                        }
                        if let Some(acct) = r.account.as_deref().filter(|x| !x.is_empty()) {
                            dobj.insert("account".into(), json!(acct));
                        }
                    }
                } else {
                    return Err(());
                }
                Ok::<_, ()>(())
            });
            match saved {
                Ok(Ok(())) => {}
                Ok(Err(())) => return (axum::http::StatusCode::CONFLICT,
                    json!({"ok":false,"error":"Relay changed during deployment. Refresh before updating again."})),
                Err(_) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"ok":false,"error":"Relay deployed, but the settings could not be saved."})),
            }
            (
                axum::http::StatusCode::OK,
                json!({
                    "ok": true, "id": id, "url": r.url,
                    "reachable": r.reachable, "status": r.status, "detail": r.detail,
                }),
            )
        }
        Err((st, msg)) => (
            axum::http::StatusCode::from_u16(st).unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
            json!({ "ok": false, "error": msg }),
        ),
    }
}

/// Shared handler for `POST /admin/relays/remove`.
/// Removes from the cloud platform before deleting the local route when platform+name can be determined.
pub async fn handle_relay_remove(
    state: &StandaloneState,
    val: Value,
) -> (axum::http::StatusCode, Value) {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let Some(settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "no_settings" }),
        );
    };
    let Some(route) = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(id))
        })
        .cloned()
    else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({ "error": "not_found" }),
        );
    };
    let deployed = route.get("deployed");
    let (platform, name) = infer_relay_platform_and_name(&route, &val);
    let use_saved = val.get("useSaved").and_then(Value::as_bool) == Some(true);
    let remember = val.get("remember").and_then(Value::as_bool) == Some(true);
    if !platform.is_empty() && !name.is_empty() {
        let token = if use_saved {
            settings
                .get("deployTokens")
                .and_then(|m| m.get(&platform))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        } else {
            val.get("token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        if token.is_empty() {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                json!({ "ok": false, "error": format!("Enter a {platform} token to remove this deployed relay from the cloud.") }),
            );
        }
        let saved_acct = deployed
            .and_then(|d| d.get("account"))
            .and_then(Value::as_str);
        let req_acct = val
            .get("accountId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        if let (Some(expected), Some(got)) = (saved_acct, req_acct)
            && !expected.is_empty()
            && expected != got
        {
            return (
                axum::http::StatusCode::CONFLICT,
                json!({
                    "ok": false,
                    "error": "wrong_account",
                    "detail": format!("This relay belongs to account {expected}, not {got}."),
                }),
            );
        }
        let acct = req_acct.or(saved_acct);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let exit = deploy_exit(state, &settings, now);
        if let Err((st, msg)) = native_relay_deploy::remove_from_platform(
            &state.backend.client,
            exit,
            &Endpoints::default(),
            &platform,
            &token,
            &name,
            deployed
                .and_then(|d| d.get("siteId"))
                .and_then(Value::as_str),
            acct,
            deployed
                .and_then(|d| d.get("team"))
                .and_then(Value::as_str),
        )
        .await
        {
            return (
                axum::http::StatusCode::from_u16(st)
                    .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                json!({ "ok": false, "error": msg }),
            );
        }
        if remember {
            persist_deploy_token(&state.backend.state_dir, &platform, &token, acct);
        }
    }
    if crate::storage::update_settings(&state.backend.state_dir, |s| {
        if let Some(arr) = s.get_mut("routes").and_then(Value::as_array_mut) {
            arr.retain(|r| r.get("id").and_then(Value::as_str) != Some(id));
        }
        if s.get("routeId").and_then(Value::as_str) == Some(id)
            && let Some(root) = s.as_object_mut()
        {
            root.insert("routeId".into(), json!("direct"));
        }
        Ok::<_, ()>(())
    })
    .is_err()
    {
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    (axum::http::StatusCode::OK, json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_vpn_binary_names_and_handles_missing_helpers_honestly() {
        assert!(binary_name("warp").starts_with("usque"));
        assert!(binary_name("psiphon").starts_with("psiphon-tunnel-core"));
        assert!(binary_name("surfshark").starts_with("wireproxy"));
        assert!(find_binary("definitely-missing-vpn-binary-xyz").is_none());
        if cfg!(windows) {
            assert!(
                find_binary(binary_name("warp")).is_some(),
                "expected bundled resources/warp/usque-windows-amd64.exe"
            );
            assert!(
                find_binary(binary_name("psiphon")).is_some(),
                "expected bundled resources/psiphon/psiphon-tunnel-core-windows-i686.exe"
            );
        }
    }
}
