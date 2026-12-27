mod access;
mod account_store;
mod activity;
mod admin_crud;
mod admin_read;
mod admin_write;
mod admission;
mod assets;
mod attempt;
mod aux_http;
#[cfg(test)]
mod aux_http_tests;
mod backup_service;
mod bounds;
mod catalog;
mod compatible;
mod compatible_exit;
#[cfg(test)]
mod compatible_tests;
mod dashboard;
mod dashboard_auth;
#[path = "../providers/deepai/gateway/deepai_http.rs"]
mod deepai_http;
#[path = "../providers/deepai/gateway/deepai_service.rs"]
mod deepai_service;
mod direct;
#[cfg(test)]
mod dispatch_tests;
mod events;
#[path = "../providers/freebuff/gateway/freebuff_body.rs"]
mod freebuff_body;
#[path = "../providers/freebuff/gateway/freebuff_control_http.rs"]
mod freebuff_control_http;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_control_http_tests.rs"]
mod freebuff_control_http_tests;
#[path = "../providers/freebuff/gateway/freebuff_events.rs"]
mod freebuff_events;
#[path = "../providers/freebuff/gateway/freebuff_http.rs"]
mod freebuff_http;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_http_tests.rs"]
mod freebuff_http_tests;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_parity.rs"]
mod freebuff_parity;
#[path = "../providers/freebuff/gateway/freebuff_service.rs"]
mod freebuff_service;
mod grants;
mod health;
mod http;
mod inference;
#[cfg(test)]
mod input_loopback;
#[path = "../providers/kilo/gateway/kilo_service.rs"]
mod kilo_service;
mod mcp_http;
#[cfg(test)]
mod mcp_http_tests;
mod mcp_hub;
mod metering;
#[cfg(test)]
mod model_loopback;
mod model_registry;
mod native_admin_ext;
mod native_acme;
#[cfg(test)]
mod native_acme_tests;
mod native_admin_routes;
mod native_ui_dispatch;
mod checklist_policy;
mod native_readiness;
#[path = "../providers/freebuff/gateway/native_workspace.rs"]
mod native_workspace;
mod native_updates;
#[path = "../routing/gateway/native_retry.rs"]
mod native_retry;
mod native_host;
mod native_merge;
mod native_request_log;
#[cfg(test)]
mod native_batch2_tests;
mod native_captcha_cards;
mod native_catalog_sync;
mod native_client_sync;
mod native_core_ui_routes;
#[path = "../providers/deepai/gateway/native_deepai_app.rs"]
mod native_deepai_app;
#[path = "../providers/deepai/gateway/native_deepai_login.rs"]
mod native_deepai_login;
#[path = "../providers/deepai/gateway/native_deepai_proxies.rs"]
mod native_deepai_proxies;
#[path = "../providers/deepai/gateway/native_deepai_proxy_probe.rs"]
mod native_deepai_proxy_probe;
#[path = "providers/native_deepai_qwen_routes.rs"]
mod native_deepai_qwen_routes;
#[path = "../providers/deepai/gateway/native_deepai_stream.rs"]
mod native_deepai_stream;
mod native_diagnostics;
#[path = "../routing/gateway/native_exit_resolver.rs"]
mod native_exit_resolver;
#[path = "../networking/common/native_extra_vpn_routes.rs"]
mod native_extra_vpn_routes;
#[path = "../providers/freebuff/gateway/native_freebuff_actions.rs"]
mod native_freebuff_actions;
#[path = "../providers/freebuff/gateway/native_freebuff_catalog.rs"]
mod native_freebuff_catalog;
#[path = "../providers/freebuff/gateway/native_freebuff_login.rs"]
mod native_freebuff_login;
#[path = "../providers/freebuff/gateway/native_freebuff_routes.rs"]
mod native_freebuff_routes;
#[path = "../providers/freebuff/gateway/native_freebuff_stream.rs"]
mod native_freebuff_stream;
mod native_https;
mod native_https_ops;
mod native_inference;
#[cfg(test)]
mod native_live_tests;
mod native_allowance;
mod native_key_routes;
mod native_keys;
#[cfg(test)]
mod native_key_tests;
mod native_mail_probe;
mod native_mail_worker;
#[cfg(test)]
mod native_mail_worker_tests;
mod native_mcp_builtin;
#[path = "../networking/lantern/native_lantern.rs"]
mod native_lantern;
mod native_mcp_client;
mod native_mcp_http;
mod native_metrics;
mod native_metrics_db;
mod native_mode;
mod native_net_misc_routes;
mod native_notifications;
mod native_oauth;
mod native_probe_routes;
#[path = "../networking/psiphon/native_psiphon.rs"]
mod native_psiphon;
#[path = "../networking/psiphon/native_psiphon_group.rs"]
mod native_psiphon_group;
#[path = "../networking/psiphon/psiphon_opencode_pool.rs"]
mod psiphon_opencode_pool;
#[cfg(test)]
mod native_protocol_tests;
mod native_protocols;
#[path = "providers/native_provider_import.rs"]
mod native_provider_import;
#[path = "providers/native_provider_snapshots.rs"]
mod native_provider_snapshots;
#[path = "providers/native_provider_ui_routes.rs"]
mod native_provider_ui_routes;
#[path = "../networking/proxies/native_pool_funnel.rs"]
mod native_pool_funnel;
#[path = "../networking/proxies/native_proxy_parser.rs"]
mod native_proxy_parser;
#[path = "../networking/proxies/native_proxy_routes.rs"]
mod native_proxy_routes;
#[path = "../networking/proxies/native_proxy_scan.rs"]
mod native_proxy_scan;
#[path = "../providers/qwenwork/gateway/native_qw_signup.rs"]
mod native_qw_signup;
#[path = "providers/native_qw_wb_accounts.rs"]
mod native_qw_wb_accounts;
#[path = "providers/native_qw_wb_hubs.rs"]
mod native_qw_wb_hubs;
#[path = "providers/native_qw_wb_inspect.rs"]
mod native_qw_wb_inspect;
#[path = "providers/native_qw_wb_live.rs"]
mod native_qw_wb_live;
#[path = "../providers/workbuddy/gateway/native_wb_headers.rs"]
mod native_wb_headers;
#[path = "../providers/workbuddy/gateway/native_wb_import.rs"]
mod native_wb_import;
#[path = "../networking/proxies/native_socks_bridge.rs"]
mod native_socks_bridge;
#[path = "../networking/surfshark/native_surfshark.rs"]
mod native_surfshark;
#[path = "../networking/surfshark/native_surfshark_ops.rs"]
mod native_surfshark_ops;
#[path = "../networking/surfshark/surfshark_opencode_pool.rs"]
mod surfshark_opencode_pool;
mod native_tls_server;
#[cfg(test)]
mod native_tls_tests;
#[path = "../networking/tor/native_tor.rs"]
mod native_tor;
#[path = "../networking/tor/tor_opencode_pool.rs"]
mod tor_opencode_pool;
#[path = "../networking/urnetwork/native_urnetwork.rs"]
mod native_urnetwork;
#[path = "../networking/common/native_vpn_clients.rs"]
mod native_vpn_clients;
#[path = "../networking/common/native_vpn_common.rs"]
mod native_vpn_common;
#[cfg(test)]
#[path = "../networking/common/native_vpn_tests.rs"]
mod native_vpn_tests;
#[path = "../networking/warp/native_warp.rs"]
mod native_warp;
#[path = "../providers/qwenwork/gateway/native_qwenwork_stream.rs"]
mod native_qwenwork_stream;
#[cfg(test)]
#[path = "providers/native_qw_wb_live_tests.rs"]
mod native_qw_wb_live_tests;
#[path = "../networking/relays/native_relay.rs"]
mod native_relay;
#[path = "../networking/relays/native_relay_deploy.rs"]
mod native_relay_deploy;
#[path = "../networking/relays/native_relay_feedback.rs"]
mod native_relay_feedback;
#[path = "../networking/relays/native_relay_rotate.rs"]
mod native_relay_rotate;
#[cfg(test)]
#[path = "../networking/relays/native_relay_deploy_tests.rs"]
mod native_relay_deploy_tests;
#[path = "../networking/relays/native_relay_platforms.rs"]
mod native_relay_platforms;
mod native_reply;
#[path = "../routing/gateway/native_route_plan.rs"]
mod native_route_plan;
#[path = "../routing/gateway/native_route_dispatch.rs"]
mod native_route_dispatch;
#[cfg(test)]
#[path = "../routing/gateway/native_route_dispatch_tests.rs"]
mod native_route_dispatch_tests;
#[path = "../routing/gateway/native_route_test.rs"]
mod native_route_test;
#[path = "../routing/gateway/native_routing.rs"]
mod native_routing;
mod native_server;
#[cfg(test)]
mod native_server_tests;
mod native_temp_mail;
mod native_tool_guard;
mod native_opencode_server;
mod native_upstream;
mod native_v1_ext;
#[path = "../networking/common/native_vpn_live.rs"]
mod native_vpn_live;
#[path = "../networking/common/native_vpn_status.rs"]
mod native_vpn_status;
#[path = "../providers/workbuddy/gateway/native_workbuddy_stream.rs"]
mod native_workbuddy_stream;
mod native_zai_batch;
mod native_zai_balance;
mod native_zai_claims;
mod native_zai_client;
mod native_zai_autogen;
mod native_zai_doctor;
mod native_zai_gen_results;
mod native_zai_maint;
mod native_zai_generator;
mod native_zai_import;
mod native_zai_login;
mod native_zai_proxies;
mod native_zai_stream;
mod native_zai_routes;
mod normalize;
// Protected bridge. Read OpenCode guidance in AGENTS.md before changing these modules.
mod opencode_catalog;
mod opencode_framing;
mod opencode_handshake;
mod opencode_http;
#[cfg(test)]
mod opencode_http_tests;
mod opencode_identity;
mod opencode_runner;
mod opencode_service;
mod opencode_sessions;
mod opencode_sse;
#[cfg_attr(not(test), expect(dead_code, reason = "Protected bridge retains env_tail_for for its compatibility tests"))]
mod opencode_tool_defs;
mod opencode_tools;
mod pipe;
#[path = "../networking/proxies/pool_coordinator.rs"]
mod pool_coordinator;
#[path = "providers/provider_headers.rs"]
mod provider_headers;
#[cfg(test)]
#[path = "providers/provider_http_tests.rs"]
mod provider_http_tests;
#[path = "providers/provider_registry.rs"]
mod provider_registry;
#[path = "../networking/proxies/proxy_pool.rs"]
mod proxy_pool;
#[path = "../networking/proxies/proxy_sources.rs"]
mod proxy_sources;
#[path = "../providers/qwenwork/gateway/qwenwork_http.rs"]
mod qwenwork_http;
#[path = "../providers/qwenwork/gateway/qwenwork_service.rs"]
mod qwenwork_service;
#[path = "../networking/relays/relay_deploy_http.rs"]
mod relay_deploy_http;
#[cfg(test)]
#[path = "../networking/relays/relay_deploy_http_tests.rs"]
mod relay_deploy_http_tests;
#[cfg(test)]
#[path = "../networking/relays/relay_tests.rs"]
mod relay_tests;
mod reply_stream;
mod responses;
#[path = "../routing/gateway/route_selector.rs"]
mod route_selector;
mod storage_writer;
mod tokens;
mod usage_lookup;
#[path = "../networking/common/vpn_config.rs"]
mod vpn_config;
#[path = "../networking/common/vpn_supervisor.rs"]
mod vpn_supervisor;
#[path = "../providers/workbuddy/gateway/workbuddy_http.rs"]
mod workbuddy_http;
#[path = "../providers/workbuddy/gateway/workbuddy_service.rs"]
mod workbuddy_service;
mod zai_http;
#[cfg(test)]
mod zai_http_tests;
mod zai_mail_http;
mod zai_service;
use axum::Router;
use http::{Backend, dispatch};

use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    net::TcpListener,
    process::{Child, Command},
    time::timeout,
};
use uuid::Uuid;

pub fn origin(test: bool) -> &'static str {
    if test {
        "http://127.0.0.1:14318"
    } else {
        ORIGIN
    }
}
pub const ADDRESS: &str = "127.0.0.1:14317";
pub const ORIGIN: &str = "http://127.0.0.1:14317";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub struct Gateway {
    worker: Option<Child>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    pipe: Option<tokio::task::JoinHandle<()>>,
    server: tokio::task::JoinHandle<()>,
    usage: Option<(native_keys::KeyGate, std::path::PathBuf)>,
    pub token: String,
}
impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop_vpns();
        native_tls_server::stop();
        self.server.abort();
        self.save_usage();
        if let Some(ref pipe) = self.pipe {
            pipe.abort();
        }
        if let Some(ref mut worker) = self.worker {
            let _ = worker.start_kill();
        }
    }
}
impl Gateway {
    fn stop_vpns(&self) {
        psiphon_opencode_pool::stop_sync();
        native_psiphon::stop_all_sync();
        native_warp::stop_all_sync();
        native_tor::stop_all_sync();
        native_lantern::stop_all_sync();
        if let Some((_, state_dir)) = &self.usage {
            native_surfshark::stop_all_sync(state_dir);
            native_vpn_clients::stop_owned_sync(state_dir);
        }
    }
    /// Key usage is saved a few seconds late, so the last of it goes out here.
    fn save_usage(&self) {
        if let Some((keys, state_dir)) = &self.usage {
            keys.save(state_dir);
        }
    }
    pub async fn stop(&mut self) {
        self.stop_vpns();
        native_tls_server::stop();
        self.server.abort();
        // Keep the pipe serving outstanding SQLite and ledger replies until exit.
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(ref mut worker) = self.worker
            && timeout(Duration::from_secs(5), worker.wait())
                .await
                .is_err()
        {
            let _ = worker.kill().await;
        }
        if let Some(ref pipe) = self.pipe {
            pipe.abort();
        }
    }
    pub async fn start(root: &Path, profile: &Path, smoke: bool) -> Result<Self> {
        let address = if smoke { "127.0.0.1:14318" } else { ADDRESS };
        let listener = TcpListener::bind(address)
            .await
            .map_err(|e| format!("Cannot bind v2 gateway {address}: {e}"))?;
        crate::storage::verify(&profile.join("state"))?;
        let fixture = smoke && cfg!(debug_assertions) && std::env::args().any(|a| a == "--fixture");
        let token = if fixture {
            std::env::var("V2_TEST_TOKEN")?
        } else {
            format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
        };
        if native_mode::native_only_enabled() {
            let state_dir = profile.join("state");
            crate::storage::prepare(&state_dir).await?;
            if crate::storage::load_settings(&state_dir).is_none()
                && !state_dir.join("settings.vault").exists()
            {
                let initial = serde_json::json!({
                    "enabled": true,
                    "routeId": "direct",
                    "strategy": "single",
                    "mcp": {"builtin": true},
                    "providers": [
                        { "id": "opencode", "name": "OpenCode Free", "kind": "free", "enabled": true, "baseUrl": "https://opencode.ai" },
                        { "id": "kilo", "name": "Kilo Free", "kind": "kilo", "enabled": false, "baseUrl": "https://api.kilo.ai" },
                        { "id": "zai", "name": "Z.ai", "kind": "zai", "enabled": false, "baseUrl": "https://zcode.z.ai/api/v1" },
                        { "id": "deepai", "name": "DeepAI", "kind": "deepai", "enabled": false, "baseUrl": "https://api.deepai.org" },
                        { "id": "freebuff", "name": "Freebuff", "kind": "freebuff", "enabled": false, "baseUrl": "https://codebuff.com" },
                        { "id": "qwenwork", "name": "QwenWork", "kind": "qwenwork", "enabled": false, "baseUrl": "https://gateway.qwenwork.ai" },
                        { "id": "workbuddy", "name": "WorkBuddy", "kind": "workbuddy", "enabled": false, "baseUrl": "https://www.codebuddy.ai" }
                    ],
                    "routes": [{ "id": "direct", "name": "Direct connection", "kind": "direct", "enabled": true }],
                    "keys": []
                });
                crate::storage::save_settings(&state_dir, initial)?;
            }
            native_keys::prepare(&state_dir)?;
            let keys = native_keys::KeyGate::default();
            let usage = Some((keys.clone(), state_dir.clone()));
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            let backend = Backend {
                address: address.into(),
                projection: Uuid::new_v4().simple().to_string(),
                input_secret: Uuid::new_v4().simple().to_string(),
                admin_token: token.clone(),
                state_dir,
                started: std::time::Instant::now(),
                db: crate::analytics::open(profile).await?,
                url: format!("http://{address}"),
                client,
            };
            let router = native_mode::build_native_router(backend, keys)?;
            native_tls_server::register_router(router.clone());
            if !smoke {
                let tls_state_dir = profile.join("state");
                native_vpn_common::reconcile_routes_on_boot(&tls_state_dir);
                tokio::spawn(async move {
                    let _ = native_tls_server::reload_registered(&tls_state_dir).await;
                });
            }
            let server = tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    eprintln!("Native gateway stopped: {e}");
                }
            });
            return Ok(Self {
                worker: None,
                shutdown: None,
                pipe: None,
                server,
                usage,
                token,
            });
        }
        let runtime = root.join(if cfg!(windows) {
            "runtime/bun.exe"
        } else {
            "runtime/bun"
        });

        // Resolve from the host executable, independently of cwd and profile data.
        let library = std::env::current_exe()?.with_file_name(format!(
            "{}polygate_vault{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        if !library.is_file() {
            return Err(
                "Missing the PolyGate settings library beside the desktop executable".into(),
            );
        }
        let projection = Uuid::new_v4().simple().to_string();
        let input_secret = Uuid::new_v4().simple().to_string();
        let queue_secret = Uuid::new_v4().simple().to_string();
        let mut cmd = Command::new(runtime);
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("POLYGATE_")
            {
                cmd.env_remove(k);
            }
        }
        if smoke {
            cmd.args(["--preload", "./tests/setup.ts"]);
        }
        if smoke {
            cmd.env("PG_V2_SMOKE", if fixture { "0" } else { "1" });
            std::fs::create_dir(profile.join("state"))?;
            cmd.env("POLYGATE_HARNESS", "1");
        }
        cmd.current_dir(root)
            .arg("backend/v2-worker.ts")
            .env("POLYGATE_STATE", profile.join("state"))
            .env("POLYGATE_V2_VAULT", library)
            .env("POLYGATE_V2_DESKTOP_HOST", std::env::current_exe()?)
            .env("POLYGATE_V2_PROJECTION", &projection)
            .env("POLYGATE_V2_INPUT", &input_secret)
            .env("POLYGATE_V2_PARENT", address)
            .env("POLYGATE_V2_QUEUE", &queue_secret)
            .env("POLYGATE_APP_DIR", root)
            .env("POLYGATE_HOST", "127.0.0.1")
            .env("POLYGATE_PORT", "0")
            .env("POLYGATE_DESKTOP", "1")
            .env("POLYGATE_ADMIN_TOKEN", &token)
            .env("POLYGATE_UI_DIST", root.join("dist"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        if smoke {
            cmd.env("POLYGATE_NO_DISCOVERY", "1")
                .env("POLYGATE_TEST_MODE", "1");
        }
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut worker = cmd.spawn()?;
        let stdout = worker.stdout.take().unwrap();
        let stdin = worker.stdin.take().unwrap();
        let (ready, port) = tokio::sync::oneshot::channel();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let state_dir = profile.join("state");
        let pipe = tokio::spawn(async move {
            if let Err(e) =
                pipe::serve(stdout, stdin, queue_secret, ready, state_dir, stopping).await
            {
                eprintln!("Worker pipe closed: {e}");
            }
        });
        let ready = timeout(Duration::from_secs(45), port).await?;
        let port = ready.map_err(|_| std::io::Error::other("Worker exited during startup"))??;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let state = Backend {
            address: address.into(),
            projection,
            input_secret,
            admin_token: token.clone(),
            state_dir: profile.join("state"),
            started: std::time::Instant::now(),
            db: crate::analytics::open(profile).await?,
            url: format!("http://127.0.0.1:{port}"),
            client,
        };
        let router = Router::new().fallback(dispatch).with_state(state);
        let server = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, router).await {
                eprintln!("Gateway stopped: {e}");
            }
        });
        Ok(Self {
            worker: Some(worker),
            shutdown: Some(shutdown),
            pipe: Some(pipe),
            server,
            usage: None,
            token,
        })
    }
}
