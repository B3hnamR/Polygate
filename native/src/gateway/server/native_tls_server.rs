//! Native Rust HTTPS/TLS listener using `rustls` + `tokio-rustls` + `hyper-util`.
//! Serves the Axum gateway router directly over TLS with HTTP/2 & HTTP/1.1 ALPN,
//! optional HSTS, optional HTTP-01 challenge + host-pinned redirect listener,
//! and live certificate reload without restarting `127.0.0.1:14317`.
#![allow(dead_code)]
use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperAutoBuilder;
use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::Value;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

#[derive(Default)]
struct TlsRuntime {
    router: Option<Router>,
    tls_task: Option<JoinHandle<()>>,
    http_task: Option<JoinHandle<()>>,
    bound_addr: Option<SocketAddr>,
    active: bool,
    last_error: String,
}

fn runtime() -> &'static Mutex<TlsRuntime> {
    static RT: OnceLock<Mutex<TlsRuntime>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(TlsRuntime::default()))
}

/// Parses PEM certificate chain and private key into a `rustls::ServerConfig`
/// using the `ring` crypto provider with `h2` and `http/1.1` ALPN.
pub fn build_server_config(cert_pem: &str, key_pem: &str) -> Result<Arc<ServerConfig>, String> {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(cert_pem.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Invalid certificate PEM: {e}"))?;
    if certs.is_empty() {
        return Err("Certificate PEM contains no certificates".to_owned());
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| format!("Invalid private key PEM: {e}"))?;
    // Use the existing `ring` crypto backend already pinned in Cargo.toml (avoid adding aws-lc-rs).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol configuration failed: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("Certificate and private key do not match: {e}"))?;
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

pub fn register_router(router: Router) {
    if let Ok(mut rt) = runtime().lock() {
        rt.router = Some(router);
    }
}

pub fn stop() {
    if let Ok(mut rt) = runtime().lock() {
        if let Some(h) = rt.tls_task.take() {
            h.abort();
        }
        if let Some(h) = rt.http_task.take() {
            h.abort();
        }
        rt.bound_addr = None;
        rt.active = false;
    }
}

pub(super) fn http_listener_active() -> bool {
    runtime().lock().is_ok_and(|rt| {
        rt.http_task.as_ref().is_some_and(|task| !task.is_finished())
    })
}

pub fn runtime_status() -> (bool, Option<String>, String) {
    runtime()
        .lock()
        .map(|rt| {
            (
                rt.active && rt.tls_task.as_ref().is_some_and(|task| !task.is_finished()),
                rt.bound_addr.map(|a| a.to_string()),
                rt.last_error.clone(),
            )
        })
        .unwrap_or((false, None, String::new()))
}

fn store_id_for_mode(mode: &str) -> &'static str {
    match mode {
        "manual" | "custom" => "manual",
        "ip" => "ip",
        _ => "acme",
    }
}

fn spawn_http_challenge_redirect_listener(
    listener: TcpListener,
    allowed_hosts: Vec<String>,
    https_port: u16,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let hosts = allowed_hosts.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req: hyper::Request<Incoming>| {
                    let hosts = hosts.clone();
                    async move {
                        let path = req.uri().path();
                        if req.method() == hyper::Method::GET
                            && let Some(token) = path.strip_prefix("/.well-known/acme-challenge/")
                            && let Some(key_auth) = super::native_acme::lookup_http01_challenge(token)
                        {
                            let resp = Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                                .body(Body::from(key_auth))
                                .unwrap_or_else(|_| Response::new(Body::empty()));
                            return Ok::<_, Infallible>(resp);
                        }
                        let req_host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok());
                        let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
                        let pq = req
                            .uri()
                            .path_and_query()
                            .map_or("/", hyper::http::uri::PathAndQuery::as_str);
                        let resp = match super::native_acme::safe_https_redirect(
                            req_host, &refs, https_port, pq,
                        ) {
                            Some(loc) => Response::builder()
                                .status(StatusCode::PERMANENT_REDIRECT)
                                .header(header::LOCATION, loc)
                                .body(Body::empty())
                                .unwrap_or_else(|_| Response::new(Body::empty())),
                            None => Response::builder()
                                .status(StatusCode::MISDIRECTED_REQUEST)
                                .body(Body::from("Untrusted Host header"))
                                .unwrap_or_else(|_| Response::new(Body::empty())),
                        };
                        Ok::<_, Infallible>(resp)
                    }
                });
                let _ = HyperAutoBuilder::new(TokioExecutor::new())
                    .serve_connection(io, svc)
                    .await;
            });
        }
    })
}

/// Starts or reloads the native TLS listener from `settings.https` and on-disk PEMs.
pub async fn start_or_reload(
    router: Router,
    state_dir: &Path,
    settings: &Value,
) -> Result<SocketAddr, String> {
    stop();
    let https = settings.get("https").unwrap_or(&Value::Null);
    let mode = https.get("mode").and_then(Value::as_str).unwrap_or("off");
    if mode == "off" {
        return Err("https_disabled".to_owned());
    }
    let port = https.get("port").and_then(Value::as_u64).unwrap_or(443) as u16;
    let bind_host = https
        .get("bindHost")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("0.0.0.0")
        .trim()
        .to_owned();
    let hsts = https.get("hsts").and_then(Value::as_bool).unwrap_or(false);
    let redirect = https
        .get("redirect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let http_port = https
        .get("httpPort")
        .and_then(Value::as_u64)
        .unwrap_or(if redirect { 80 } else { 0 }) as u16;
    let domain = https
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let ip = https
        .get("ip")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();

    let (disk_cert, disk_key) = super::native_acme::read_pem_pair(state_dir, store_id_for_mode(mode));
    let cert_pem = disk_cert
        .filter(|s| !s.is_empty())
        .or_else(|| {
            https
                .get("certPem")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .ok_or_else(|| "No TLS certificate PEM available".to_owned())?;
    let key_pem = disk_key
        .filter(|s| !s.is_empty())
        .or_else(|| {
            https
                .get("keyPem")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .ok_or_else(|| "No TLS private key PEM available".to_owned())?;

    let tls_cfg = build_server_config(&cert_pem, &key_pem)?;
    let listener = TcpListener::bind((bind_host.as_str(), port))
        .await
        .map_err(|e| format!("Cannot bind HTTPS listener on {bind_host}:{port}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("Cannot read HTTPS bound address: {e}"))?;

    let acceptor = TlsAcceptor::from(tls_cfg);
    let tls_task = tokio::spawn(async move {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                continue;
            };
            let acceptor = acceptor.clone();
            let app = router.clone();
            tokio::spawn(async move {
                let Ok(tls_stream) = acceptor.accept(stream).await else {
                    return;
                };
                let io = TokioIo::new(tls_stream);
                let svc = service_fn(move |req: hyper::Request<Incoming>| {
                    let app = app.clone();
                    async move {
                        let (parts, body) = req.into_parts();
                        let mut axum_req = Request::from_parts(parts, Body::new(body));
                        axum_req.extensions_mut().insert(axum::extract::ConnectInfo(peer));
                        let mut resp = match app.oneshot(axum_req).await {
                            Ok(r) => r,
                            Err(e) => match e {},
                        };
                        if hsts {
                            resp.headers_mut().insert(
                                header::STRICT_TRANSPORT_SECURITY,
                                HeaderValue::from_static("max-age=31536000; includeSubDomains"),
                            );
                        }
                        Ok::<_, Infallible>(resp)
                    }
                });
                let _ = HyperAutoBuilder::new(TokioExecutor::new())
                    .serve_connection_with_upgrades(io, svc)
                    .await;
            });
        }
    });

    let mut http_task = None;
    if redirect && http_port > 0 && http_port != local_addr.port() {
        let mut hosts = Vec::new();
        if !domain.is_empty() {
            hosts.push(domain);
        }
        if !ip.is_empty() {
            hosts.push(ip);
        }
        if let Ok(http_listener) = TcpListener::bind((bind_host.as_str(), http_port)).await {
            http_task = Some(spawn_http_challenge_redirect_listener(
                http_listener,
                hosts,
                local_addr.port(),
            ));
        }
    }

    if let Ok(mut rt) = runtime().lock() {
        rt.tls_task = Some(tls_task);
        rt.http_task = http_task;
        rt.bound_addr = Some(local_addr);
        rt.active = true;
        rt.last_error.clear();
    }
    Ok(local_addr)
}

/// Reloads the registered gateway router using current vault HTTPS settings.
pub async fn reload_registered(state_dir: &Path) -> Result<Option<SocketAddr>, String> {
    let settings = crate::storage::load_settings(state_dir).unwrap_or(serde_json::json!({}));
    let mode = settings
        .pointer("/https/mode")
        .and_then(Value::as_str)
        .unwrap_or("off");
    if mode == "off" {
        stop();
        if let Ok(mut rt) = runtime().lock() {
            rt.last_error.clear();
        }
        return Ok(None);
    }
    let router = runtime().lock().ok().and_then(|rt| rt.router.clone());
    let Some(router) = router else {
        return Ok(None);
    };
    match start_or_reload(router, state_dir, &settings).await {
        Ok(addr) => Ok(Some(addr)),
        Err(e) => {
            if let Ok(mut rt) = runtime().lock() {
                rt.last_error = e.clone();
                rt.active = false;
                rt.bound_addr = None;
            }
            Err(e)
        }
    }
}
