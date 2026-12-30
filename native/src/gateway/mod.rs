//! Worker protocol adapters remain only for offline parity tests.
mod access;
mod account_store;
#[cfg(test)]
mod activity;
#[path = "admin/admin_crud.rs"]
mod admin_crud;
#[path = "admin/route_edit.rs"]
mod route_edit;
#[path = "admin/password_edit.rs"]
mod password_edit;
#[path = "admin/admin_read.rs"]
pub(crate) mod admin_read;
#[path = "admin/admin_write.rs"]
mod admin_write;
mod admission;
#[path = "server/assets.rs"]
mod assets;
#[cfg(test)]
#[path = "inference/attempt.rs"]
mod attempt;
#[cfg(test)]
mod aux_http;
#[cfg(test)]
mod aux_http_tests;
pub(super) const DASHBOARD_MODE: &str = if cfg!(feature = "desktop") { "desktop" } else { "server" };
#[path = "admin/backup_access.rs"]
mod backup_access;
#[path = "admin/backup_service.rs"]
mod backup_service;
#[path = "inference/bounds.rs"]
mod bounds;
mod catalog;
#[cfg(test)]
mod compatible;
#[path = "../providers/openai/error.rs"]
mod compatible_error;
#[path = "../providers/openai/limits.rs"]
mod compatible_limits;
#[path = "../providers/openai/refusal.rs"]
mod compatible_refusal;
#[path = "inference/output_retry.rs"]
mod output_retry;
mod compatible_exit;
mod local_host;
#[cfg(test)]
mod compatible_tests;
#[cfg(test)]
#[path = "admin/dashboard.rs"]
mod dashboard;
#[path = "admin/dashboard_auth.rs"]
pub(crate) mod dashboard_auth;
#[path = "../providers/deepai/gateway/deepai_http.rs"]
mod deepai_http;
#[path = "../providers/deepai/gateway/deepai_service.rs"]
mod deepai_service;
mod direct;
#[cfg(test)]
mod dispatch_tests;
#[cfg(test)]
mod events;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_body.rs"]
mod freebuff_body;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_control_http.rs"]
mod freebuff_control_http;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_control_http_tests.rs"]
mod freebuff_control_http_tests;
#[cfg(test)]
#[path = "../providers/freebuff/gateway/freebuff_events.rs"]
mod freebuff_events;
#[cfg(test)]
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
#[cfg(test)]
#[path = "server/health.rs"]
mod health;
mod http;
#[cfg(test)]
mod inference;
#[cfg(test)]
mod input_loopback;
#[path = "../providers/kilo/gateway/kilo_service.rs"]
mod kilo_service;
#[cfg(test)]
#[path = "server/mcp_http.rs"]
mod mcp_http;
#[cfg(test)]
#[path = "server/mcp_http_tests.rs"]
mod mcp_http_tests;
#[path = "admin/mcp_editor.rs"]
mod mcp_editor;
#[path = "server/mcp_hub.rs"]
mod mcp_hub;
#[path = "inference/metering.rs"]
mod metering;
#[cfg(test)]
mod model_loopback;
#[path = "inference/model_registry.rs"]
mod model_registry;
#[path = "inference/catalog_generation.rs"]
mod catalog_generation;
#[path = "admin/native_admin_ext.rs"]
mod native_admin_ext;
#[path = "server/native_acme.rs"]
mod native_acme;
#[cfg(test)]
#[path = "server/native_acme_tests.rs"]
mod native_acme_tests;
#[path = "admin/native_admin_routes.rs"]
mod native_admin_routes;
#[path = "admin/native_ui_dispatch.rs"]
mod native_ui_dispatch;
mod checklist_policy;
#[path = "admin/native_readiness.rs"]
mod native_readiness;
#[cfg(test)]
#[path = "admin/readiness_tests.rs"]
mod readiness_tests;
#[path = "../providers/freebuff/gateway/native_workspace.rs"]
mod native_workspace;
#[path = "admin/native_updates.rs"]
mod native_updates;
#[path = "../routing/gateway/native_retry.rs"]
mod native_retry;
#[path = "server/native_host.rs"]
mod native_host;
#[path = "inference/native_merge.rs"]
mod native_merge;
#[path = "inference/native_request_log.rs"]
mod native_request_log;
#[path = "inference/request_shape.rs"]
mod request_shape;
#[cfg(test)]
mod native_batch2_tests;
mod native_captcha_cards;
#[path = "inference/native_catalog_sync.rs"]
mod native_catalog_sync;
#[path = "admin/native_client_sync.rs"]
mod native_client_sync;
#[path = "admin/native_core_ui_routes.rs"]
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
#[path = "admin/native_diagnostics.rs"]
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
#[path = "server/native_https.rs"]
mod native_https;
#[path = "server/native_https_ops.rs"]
mod native_https_ops;
#[path = "inference/native_inference.rs"]
mod native_inference;
#[cfg(test)]
mod native_live_tests;
#[path = "inference/native_allowance.rs"]
mod native_allowance;
#[path = "admin/native_key_routes.rs"]
mod native_key_routes;
#[path = "admin/native_keys.rs"]
mod native_keys;
#[cfg(test)]
#[path = "admin/native_key_tests.rs"]
mod native_key_tests;
mod native_mail_probe;
mod native_mail_worker;
#[cfg(test)]
mod native_mail_worker_tests;
#[path = "server/native_mcp_builtin.rs"]
mod native_mcp_builtin;
#[path = "../networking/lantern/native_lantern.rs"]
mod native_lantern;
#[path = "server/mcp_reply.rs"]
mod mcp_reply;
#[path = "server/native_mcp_client.rs"]
mod native_mcp_client;
#[path = "server/mcp_exit.rs"]
mod mcp_exit;
#[path = "server/native_mcp_http.rs"]
mod native_mcp_http;
#[cfg(test)]
#[path = "server/mcp_api_tests.rs"]
mod mcp_api_tests;
#[path = "inference/native_metrics.rs"]
mod native_metrics;
#[path = "inference/native_metrics_db.rs"]
mod native_metrics_db;
#[path = "server/native_mode.rs"]
mod native_mode;
#[path = "admin/provider_picker.rs"]
mod provider_picker;
#[path = "admin/native_net_misc_routes.rs"]
mod native_net_misc_routes;
#[path = "admin/native_notifications.rs"]
mod native_notifications;
#[path = "admin/native_oauth.rs"]
mod native_oauth;
#[path = "admin/native_probe_routes.rs"]
mod native_probe_routes;
#[path = "../networking/psiphon/native_psiphon.rs"]
mod native_psiphon;
#[path = "../networking/psiphon/native_psiphon_group.rs"]
mod native_psiphon_group;
#[path = "../networking/psiphon/psiphon_opencode_pool.rs"]
mod psiphon_opencode_pool;
#[cfg(test)]
#[path = "inference/native_protocol_tests.rs"]
mod native_protocol_tests;
#[path = "inference/native_protocols.rs"]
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
#[path = "server/native_tls_server.rs"]
mod native_tls_server;
#[cfg(test)]
#[path = "server/native_tls_tests.rs"]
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
#[cfg(test)]
#[path = "../networking/warp/settings_tests.rs"]
mod warp_settings_tests;
#[path = "../providers/qwenwork/gateway/native_qwenwork_stream.rs"]
mod native_qwenwork_stream;
#[cfg(test)]
#[path = "providers/native_qw_wb_live_tests.rs"]
mod native_qw_wb_live_tests;
#[path = "../networking/relays/native_relay.rs"]
mod native_relay;
#[path = "../networking/relays/native_relay_deploy.rs"]
mod native_relay_deploy;
#[path = "../networking/relays/relay_history.rs"]
mod relay_history;
#[path = "../networking/relays/platform_outage.rs"]
mod platform_outage;
#[path = "../networking/relays/native_relay_feedback.rs"]
mod native_relay_feedback;
#[path = "../networking/relays/native_relay_rotate.rs"]
mod native_relay_rotate;
#[cfg(test)]
#[path = "../networking/relays/native_relay_deploy_tests.rs"]
mod native_relay_deploy_tests;
#[path = "../networking/relays/native_relay_platforms.rs"]
mod native_relay_platforms;
#[path = "inference/native_reply.rs"]
mod native_reply;
#[path = "../routing/gateway/native_route_plan.rs"]
mod native_route_plan;
#[path = "../routing/gateway/native_route_dispatch.rs"]
mod native_route_dispatch;
#[path = "../routing/gateway/route_health.rs"]
mod route_health;
#[cfg(test)]
#[path = "../routing/gateway/native_route_dispatch_tests.rs"]
mod native_route_dispatch_tests;
#[path = "../routing/gateway/native_route_test.rs"]
mod native_route_test;
#[path = "../routing/gateway/native_routing.rs"]
mod native_routing;
#[path = "server/client_address.rs"]
mod client_address;
#[path = "server/dashboard_path.rs"]
mod dashboard_path;
#[cfg(test)]
#[path = "server/dashboard_path_tests.rs"]
mod dashboard_path_tests;
#[path = "server/native_server.rs"]
mod native_server;
#[cfg(test)]
#[path = "server/native_server_tests.rs"]
mod native_server_tests;
mod native_temp_mail;
#[path = "inference/native_tool_guard.rs"]
mod native_tool_guard;
mod native_opencode_server;
#[path = "inference/native_upstream.rs"]
mod native_upstream;
#[path = "inference/native_v1_ext.rs"]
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
#[cfg(test)]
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
#[cfg(test)]
mod pipe;
#[path = "../networking/proxies/pool_coordinator.rs"]
mod pool_coordinator;
#[path = "../networking/common/pool_lease.rs"]
mod pool_lease;
#[cfg(test)]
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
#[cfg(test)]
#[path = "inference/reply_stream.rs"]
mod reply_stream;
#[cfg(test)]
#[path = "inference/responses.rs"]
mod responses;
#[path = "../routing/gateway/route_selector.rs"]
mod route_selector;
#[cfg(test)]
mod storage_writer;
mod tokens;
#[cfg(test)]
mod usage_lookup;
#[path = "../networking/common/vpn_config.rs"]
mod vpn_config;
#[path = "../networking/common/vpn_supervisor.rs"]
mod vpn_supervisor;
#[cfg(test)]
#[path = "../providers/workbuddy/gateway/workbuddy_http.rs"]
mod workbuddy_http;
#[path = "../providers/workbuddy/gateway/workbuddy_service.rs"]
mod workbuddy_service;
#[cfg(test)]
mod zai_http;
#[cfg(test)]
mod zai_http_tests;
mod zai_mail_http;
mod zai_service;
#[cfg(all(unix, not(feature = "desktop")))]
use axum::Router;
use http::Backend;

use std::path::Path;
use tokio::net::TcpListener;
use uuid::Uuid;

fn gateway_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

pub const ADDRESS: &str = "127.0.0.1:14317";
pub const ORIGIN: &str = "http://127.0.0.1:14317";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub struct Gateway {
    tls_maintenance: Option<tokio::task::JoinHandle<()>>,
    server: tokio::task::JoinHandle<()>,
    usage: Option<(native_keys::KeyGate, std::path::PathBuf)>,
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub token: String,
    #[cfg(all(unix, not(feature = "desktop")))]
    pub(crate) management: Option<Router>,
}
impl Drop for Gateway {
    fn drop(&mut self) {
        if let Some(task) = self.tls_maintenance.take() {
            task.abort();
        }
        native_tls_server::shutdown();
        self.stop_vpns();
        self.server.abort();
        self.save_usage();
    }
}
impl Gateway {
    fn stop_vpns(&self) {
        surfshark_opencode_pool::stop_sync();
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
    pub async fn start(profile: &Path, smoke: bool) -> Result<Self> {
        let address = if smoke { "127.0.0.1:14318" } else { ADDRESS };
        Self::start_on(profile,smoke,address,false).await
    }
    pub(crate) async fn start_on(profile:&Path, smoke:bool, address:&str, production:bool) -> Result<Self> {
        let listener = TcpListener::bind(address)
            .await
            .map_err(|e| format!("Cannot bind Polygate gateway {address}: {e}"))?;
        if production {
            #[cfg(all(windows,feature="production-profile"))]
            crate::storage::upgrade::backup_once(profile).map_err(|e| format!(
                "Polygate could not back up your profile. Close the old app, check free disk space and retry. {e}"
            ))?;
            #[cfg(not(all(windows,feature="production-profile")))]
            return Err("Production profile unavailable in this build".into());
        }
        crate::storage::verify(&profile.join("state"))?;
        let fixture = smoke && cfg!(debug_assertions) && std::env::args().any(|a| a == "--fixture");
        let token = if fixture {
            std::env::var("V2_TEST_TOKEN")?
        } else {
            format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
        };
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
        let client = gateway_client()?;
        let tls_client = client.clone();
        let backend = Backend {
            address: address.into(),
            #[cfg(test)]
            projection: Uuid::new_v4().simple().to_string(),
            #[cfg(test)]
            input_secret: Uuid::new_v4().simple().to_string(),
            admin_token: token.clone(),
            state_dir,
            started: std::time::Instant::now(),
            db: crate::analytics::open(profile).await?,
            url: format!("http://{address}"),
            client,
        };
        let router = native_mode::build_native_router(backend, keys, !fixture)?;
        #[cfg(all(unix, not(feature = "desktop")))]
        let management = Some(router.clone());
        native_tls_server::register_router(router.clone());
        let tls_maintenance = (!smoke).then(|| {
            let tls_state_dir = profile.join("state");
            native_vpn_common::reconcile_routes_on_boot(&tls_state_dir);
            native_https_ops::spawn_auto_renew_task(tls_client, tls_state_dir)
        });
        let server = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await {
                eprintln!("Native gateway stopped: {e}");
            }
        });
        Ok(Self {
            #[cfg(all(unix, not(feature = "desktop")))]
            management,
            server,
            tls_maintenance,
            usage,
            token,
        })
    }
}
