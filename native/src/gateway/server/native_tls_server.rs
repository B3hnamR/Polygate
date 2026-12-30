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

#[cfg(test)]
pub(super) static TEST_RUNTIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) fn shutdown() {
    stop();
    LIFETIME.send_replace(());
    if let Ok(mut rt) = runtime().lock() {
        rt.router = None;
    }
}

#[derive(Default)]
struct TlsRuntime {
    router: Option<Router>,
    revision: u64,
    tls_socket: Option<Arc<TcpListener>>,
    http_socket: Option<Arc<TcpListener>>,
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
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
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

static LIFETIME: std::sync::LazyLock<tokio::sync::watch::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(()).0);

pub(super) fn lifetime() -> tokio::sync::watch::Receiver<()> {
    LIFETIME.subscribe()
}

static CHANGES: std::sync::LazyLock<tokio::sync::watch::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(()).0);
static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn until_stopped<T>(work: impl Future<Output = T>) -> Option<T> {
    let mut changes = CHANGES.subscribe();
    tokio::select! {
        biased;
        _=changes.changed()=>None,
        result=async {let _guard=INSTALLING.lock().await;work.await}=>Some(result)
    }
}

pub fn register_router(router: Router) {
    shutdown();
    if let Ok(mut rt) = runtime().lock() {
        rt.revision = rt.revision.wrapping_add(1);
        rt.router = Some(router);
    }
}

pub fn stop() {
    if let Ok(mut rt) = runtime().lock() {
        CHANGES.send_replace(());
        rt.revision = rt.revision.wrapping_add(1);
        rt.tls_socket = None;
        rt.http_socket = None;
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
        rt.http_task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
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
    listener: Arc<TcpListener>,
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
                            && let Some(key_auth) =
                                super::native_acme::lookup_http01_challenge(token)
                        {
                            let resp = Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                                .body(Body::from(key_auth))
                                .unwrap_or_else(|_| Response::new(Body::empty()));
                            return Ok::<_, Infallible>(resp);
                        }
                        let req_host = req
                            .headers()
                            .get(header::HOST)
                            .and_then(|v| v.to_str().ok());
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

pub(super) fn serves_challenges(port: u16) -> bool {
    runtime().lock().is_ok_and(|rt| {
        rt.http_socket
            .as_ref()
            .and_then(|s| s.local_addr().ok())
            .is_some_and(|a| a.port() == port)
            && rt.http_task.as_ref().is_some_and(|t| !t.is_finished())
    })
}

// Tests can stop a single install at the bind boundary without delaying other tasks.
#[cfg(test)]
tokio::task_local! {
    pub(super) static BEFORE_BIND: fn();
}

async fn prepare_socket(
    host: &str,
    port: u16,
    current: Option<Arc<TcpListener>>,
) -> Result<Arc<TcpListener>, String> {
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("Cannot resolve listener address: {e}"))?
        .collect::<Vec<_>>();
    if let Some(socket) = current
        && socket.local_addr().is_ok_and(|a| addresses.contains(&a))
    {
        return Ok(socket);
    }
    #[cfg(test)]
    let _ = BEFORE_BIND.try_with(|hook| hook());
    TcpListener::bind(addresses.as_slice())
        .await
        .map(Arc::new)
        .map_err(|e| format!("Cannot bind listener on {host}:{port}: {e}"))
}

/// Starts or reloads the native TLS listener from `settings.https` and on-disk PEMs.
pub async fn start_or_reload(
    router: Router,
    state_dir: &Path,
    settings: &Value,
) -> Result<SocketAddr, String> {
    activate(router, state_dir, &settings["https"], None).await
}

pub(super) fn revision() -> u64 {
    runtime()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .revision
}

struct Pending<'a> {
    expected: Option<&'a Value>,
    revision: u64,
}

pub(super) async fn install(
    state_dir: &Path,
    expected: Option<&Value>,
    candidate: &Value,
    revision: u64,
) -> Result<(), String> {
    let router = {
        let rt = runtime().lock().map_err(|_| "TLS runtime unavailable")?;
        if rt.revision != revision {
            return Err("HTTPS settings changed before installation.".into());
        }
        let Some(router) = rt.router.clone() else {
            return super::native_acme::save_candidate(state_dir, expected, candidate);
        };
        router
    };
    activate(
        router,
        state_dir,
        candidate,
        Some(Pending { expected, revision }),
    )
    .await
    .inspect_err(|error| record_failure(revision, error))
    .map(|_| ())
}

fn record_failure(expected: u64, error: &str) {
    if let Ok(mut rt) = runtime().lock()
        && rt.revision == expected
    {
        rt.last_error = error.to_owned();
    }
}

async fn activate(
    router: Router,
    state_dir: &Path,
    https: &Value,
    pending: Option<Pending<'_>>,
) -> Result<SocketAddr, String> {
    let (revision, current_tls, current_http) = {
        let rt = runtime().lock().map_err(|_| "TLS runtime unavailable")?;
        (rt.revision, rt.tls_socket.clone(), rt.http_socket.clone())
    };

    let mode = https.get("mode").and_then(Value::as_str).unwrap_or("off");
    if mode == "off" {
        return Err("https_disabled".to_owned());
    }
    fn port_number(https: &Value, key: &str, default: u16) -> Result<u16, String> {
        match https.get(key) {
            None => Ok(default),
            Some(v) => v
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .ok_or_else(|| format!("Invalid {key}")),
        }
    }
    let port = port_number(https, "port", 443)?;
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
    let http_port = port_number(https, "httpPort", if redirect { 80 } else { 0 })?;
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

    let id = store_id_for_mode(mode);
    let (cert, key) = if pending.is_none() && super::native_acme::pair_present(state_dir, id) {
        super::native_acme::read_pem_pair(state_dir, id)
    } else {
        (
            https["certPem"].as_str().map(str::to_owned),
            https["keyPem"].as_str().map(str::to_owned),
        )
    };
    let cert_pem = cert.ok_or("No TLS certificate PEM available")?;
    let key_pem = key.ok_or("No TLS private key PEM available")?;
    let tls_cfg = build_server_config(&cert_pem, &key_pem)?;
    let listener = prepare_socket(&bind_host, port, current_tls).await?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("Cannot read HTTPS bound address: {e}"))?;

    let http_socket = if redirect && http_port > 0 {
        if http_port == local_addr.port() {
            return Err("Use different HTTP and HTTPS ports.".into());
        }
        Some(prepare_socket(&bind_host, http_port, current_http).await?)
    } else {
        None
    };
    // Nothing is stopped until both sockets are available. Commit without awaiting.
    let mut rt = runtime().lock().map_err(|_| "TLS runtime unavailable")?;
    if rt.revision != revision {
        return Err("HTTPS configuration changed during reload.".into());
    }
    if let Some(change) = pending {
        if change.revision != revision {
            return Err("HTTPS settings changed before installation.".into());
        }
        super::native_acme::save_candidate(state_dir, change.expected, https)?;
    }
    rt.revision = revision.wrapping_add(1);
    if let Some(task) = rt.tls_task.take() {
        task.abort();
    }
    if let Some(task) = rt.http_task.take() {
        task.abort();
    }
    rt.tls_socket = Some(listener.clone());
    rt.http_socket = http_socket.clone();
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
                        axum_req
                            .extensions_mut()
                            .insert(axum::extract::ConnectInfo(peer));
                        axum_req.extensions_mut().insert(TlsConnection);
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

    rt.http_task = http_socket.map(|socket| {
        let hosts = [domain, ip].into_iter().filter(|s| !s.is_empty()).collect();
        spawn_http_challenge_redirect_listener(socket, hosts, local_addr.port())
    });
    rt.tls_task = Some(tls_task);
    rt.bound_addr = Some(local_addr);
    rt.active = true;
    rt.last_error.clear();
    Ok(local_addr)
}

/// Reloads the registered gateway router using current vault HTTPS settings.
pub async fn reload_registered(state_dir: &Path) -> Result<Option<SocketAddr>, String> {
    let settings = crate::storage::load_settings(state_dir).ok_or("Cannot load HTTPS settings")?;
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
    let current = runtime()
        .lock()
        .ok()
        .and_then(|rt| rt.router.clone().map(|r| (r, rt.revision)));
    let Some((router, expected)) = current else {
        return Ok(None);
    };
    match start_or_reload(router, state_dir, &settings).await {
        Ok(addr) => Ok(Some(addr)),
        Err(e) => {
            record_failure(expected, &e);
            Err(e)
        }
    }
}

/// Supplied only by the TLS accept loop, never inferred from forwarded headers.
#[derive(Clone, Copy)]
pub(super) struct TlsConnection;
