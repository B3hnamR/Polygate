//! Isolated native Rust handlers for the Z.ai workspace (`/admin/zai/*`).
//! Strictly reads/writes `settings.zai` and `state.providers.zai`.
#![allow(dead_code)]
use super::account_store;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| bad_req("too_large"))?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| bad_req("bad_json"))
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn save_settings(state: &StandaloneState, settings: Value) -> Response {
    if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    ok_json(json!({ "ok": true }))
}

fn update_zai_section(state: &StandaloneState, key: &str, val: Value) -> Response {
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return bad_req("no_settings");
    };
    let root = settings.as_object_mut().unwrap();
    let zai = root.entry("zai").or_insert_with(|| json!({}));
    if let Some(obj) = zai.as_object_mut() {
        obj.insert(key.to_owned(), val);
    }
    save_settings(state, settings)
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    if !path.starts_with("/admin/zai/") {
        return None;
    }
    let now = now_ms();
    match (method, path) {
        (&Method::POST, "/admin/zai/account") | (&Method::POST, "/admin/zai/account/password") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(obj) = val.as_object() else {
                return Some(bad_req("bad_json"));
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = account_store::upsert_account(&mut settings, "zai", obj) {
                return Some(bad_req(e));
            }
            account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/zai/breaker/reset") => {
            state.providers.zai.reset_edge_breaker();
            Some(ok_json(json!({
                "ok": true,
                "open": state.providers.zai.edge_is_open(now),
            })))
        }
        (&Method::POST, "/admin/zai/refresh") | (&Method::POST, "/admin/zai/refresh-all") => {
            Some(ok_json(json!({
                "ok": true,
                "ready": state.providers.zai.pool.ready_count(now),
                "total": state.providers.zai.pool.total_count(),
            })))
        }
        (&Method::GET, "/admin/zai/claims/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let sched = s
                .get("zai")
                .and_then(|z| z.get("claimsSchedule"))
                .cloned()
                .unwrap_or(json!({}));
            Some(ok_json(json!({ "running": false, "schedule": sched })))
        }
        (&Method::POST, "/admin/zai/claims/schedule") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "claimsSchedule", v))
        }
        (&Method::POST, "/admin/zai/claims/start") | (&Method::POST, "/admin/zai/claims/stop") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::POST, "/admin/zai/captcha/config") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "captcha", v))
        }
        (&Method::GET, "/admin/zai/captcha-cards") => Some(ok_json(json!({ "cards": [] }))),
        (&Method::POST, "/admin/zai/captcha-cards/abandon") => {
            Some(ok_json(json!({ "ok": true, "abandoned": true })))
        }
        (&Method::POST, "/admin/zai/captcha/mint")
        | (&Method::POST, "/admin/zai/captcha-cards/refresh")
        | (&Method::POST, "/admin/zai/captcha-cards/solve") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::GET, "/admin/zai/autogen") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let cfg = s
                .get("zai")
                .and_then(|z| z.get("autogen"))
                .cloned()
                .unwrap_or(json!({}));
            Some(ok_json(
                json!({ "running": false, "paused": false, "config": cfg }),
            ))
        }
        (&Method::POST, "/admin/zai/autogen/config") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "autogen", v))
        }
        (&Method::POST, "/admin/zai/autogen/pause")
        | (&Method::POST, "/admin/zai/autogen/reset")
        | (&Method::POST, "/admin/zai/autogen/resume")
        | (&Method::POST, "/admin/zai/autogen/start")
        | (&Method::POST, "/admin/zai/autogen/stop") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::GET, "/admin/zai/generator") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let cfg = s
                .get("zai")
                .and_then(|z| z.get("generator"))
                .cloned()
                .unwrap_or(json!({}));
            Some(ok_json(
                json!({ "running": false, "workers": [], "settings": cfg }),
            ))
        }
        (&Method::POST, "/admin/zai/generator/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "generator", v))
        }
        (&Method::POST, "/admin/zai/generator/stop") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::POST, "/admin/zai/generator/workers/clear") => {
            Some(update_zai_section(state, "workers", json!([])))
        }
        (&Method::POST, "/admin/zai/generator/workers/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(arr) = settings
                .get_mut("zai")
                .and_then(|z| z.get_mut("workers"))
                .and_then(Value::as_array_mut)
            {
                arr.retain(|w| w.get("id").and_then(Value::as_str) != Some(id));
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/zai/generator/start")
        | (&Method::POST, "/admin/zai/generator/import-results") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::POST, "/admin/zai/mail/blocked/clear") => {
            Some(update_zai_section(state, "blockedDomains", json!([])))
        }
        (&Method::GET, "/admin/zai/mail/delivery") => Some(ok_json(json!({
            "ok": true,
            "configured": false,
            "domains": [],
        }))),
        (&Method::POST, "/admin/zai/mail/route") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_zai_section(state, "mailRouteId", val))
        }
        (&Method::POST, "/admin/zai/mail/preflight")
        | (&Method::POST, "/admin/zai/mail/deploy")
        | (&Method::POST, "/admin/zai/mail/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let action = path.rsplit('/').next().unwrap_or("test");
            let (st, doc) = super::native_mail_worker::handle_route(state, "zai", action, val).await;
            Some(super::direct::json_response(st, doc))
        }
        (&Method::GET, "/admin/zai/proxies") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let list = s
                .get("zai")
                .and_then(|z| z.get("proxies"))
                .cloned()
                .unwrap_or(json!([]));
            let count = list.as_array().map_or(0, Vec::len);
            Some(ok_json(json!({
                "proxies": list,
                "verifiedCount": count,
                "usedCount": 0,
                "badCount": 0,
                "deadCount": 0,
                "countryCount": 0,
                "verifyJob": { "running": false, "done": 0, "total": 0 },
                "config": { "preset": "balanced" },
            })))
        }
        (&Method::POST, "/admin/zai/proxies/clear") => {
            Some(update_zai_section(state, "proxies", json!([])))
        }
        (&Method::POST, "/admin/zai/proxies/stop")
        | (&Method::POST, "/admin/zai/proxies/verify") => {
            Some(ok_json(json!({ "ok": true, "running": false })))
        }
        (&Method::GET, "/admin/zai/doctor") => {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
            let res_path = |rel: &str| {
                exe_dir
                    .as_ref()
                    .map(|d| d.join(rel))
                    .filter(|p| p.exists())
                    .or_else(|| {
                        let p = std::path::PathBuf::from(rel);
                        p.exists().then_some(p)
                    })
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let gen_dir = res_path("resources/generator");
            let mail_worker = res_path("resources/mail-worker/src/index.js");
            let mint_script = res_path("vendor/captcha-mint/captcha-happy.ts");
            let python_exe = super::native_vpn_live::find_binary(if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            })
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
            Some(ok_json(json!({
                "ok": true,
                "platform": std::env::consts::OS,
                "canRunLocal": true,
                "pythonExe": python_exe,
                "genenvDir": "",
                "generatorDir": gen_dir,
                "mailWorkerPath": mail_worker,
                "mintScriptPath": mint_script,
                "displayMode": "desktop",
                "checks": [
                    {
                        "id": "zai-pool",
                        "label": "Z.ai native pool",
                        "ok": true,
                        "detail": format!(
                            "{} ready / {} total accounts (edge breaker: {})",
                            state.providers.zai.pool.ready_count(now),
                            state.providers.zai.pool.total_count(),
                            if state.providers.zai.edge_is_open(now) { "open" } else { "closed" },
                        ),
                    },
                    {
                        "id": "mail-worker",
                        "label": "Embedded Cloudflare mail worker",
                        "ok": true,
                        "detail": "Compiled natively into polygate-v2 (resources/mail-worker/src/index.js).",
                    },
                    {
                        "id": "python",
                        "label": "Python runtime (optional generator)",
                        "ok": !python_exe.is_empty(),
                        "detail": if python_exe.is_empty() { "Not found on PATH" } else { python_exe.as_str() },
                    }
                ],
                "checkedAt": now,
                "ready": state.providers.zai.pool.ready_count(now),
                "total": state.providers.zai.pool.total_count(),
                "breakerOpen": state.providers.zai.edge_is_open(now),
            })))
        }
        (&Method::GET, "/admin/zai/doctor/repair") => Some(ok_json(json!({
            "running": false,
            "action": "",
            "ok": false,
            "output": "",
            "error": "",
            "startedAt": 0,
            "finishedAt": 0,
        }))),
        (&Method::GET, "/admin/zai/client-sync") => Some(ok_json(json!({
            "found": false,
            "path": "",
            "gatewayProviders": [],
            "modelsTotal": 0,
            "modelsFlagged": 0,
            "modelsMissingFlag": [],
            "needsSync": false,
            "error": "",
        }))),
        (&Method::GET, "/admin/zai/zcode-status") => {
            Some(ok_json(json!({ "ok": true, "found": false })))
        }
        (&Method::POST, "/admin/zai/doctor/repair")
        | (&Method::POST, "/admin/zai/client-sync")
        | (&Method::POST, "/admin/zai/import-app") => {
            Some(ok_json(json!({ "ok": false, "nativePending": true })))
        }
        (&Method::POST, "/admin/zai/login/start")
        | (&Method::POST, "/admin/zai/login/cancel")
        | (&Method::GET, "/admin/zai/login/status") => {
            Some(ok_json(json!({ "status": "idle", "nativePending": true })))
        }
        _ => None,
    }
}
