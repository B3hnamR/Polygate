use axum::{
    Router,
    body::{Body, HttpBody},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    time::timeout,
};
use uuid::Uuid;

pub const ADDRESS: &str = "127.0.0.1:14317";
pub const ORIGIN: &str = "http://127.0.0.1:14317";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub struct Gateway {
    worker: Child,
    server: tokio::task::JoinHandle<()>,
    pub token: String,
}
impl Drop for Gateway {
    fn drop(&mut self) {
        self.server.abort();
        let _ = self.worker.start_kill();
    }
}
impl Gateway {
    pub async fn stop(&mut self) {
        self.server.abort();
        drop(self.worker.stdin.take());
        if timeout(Duration::from_secs(5), self.worker.wait())
            .await
            .is_err()
        {
            let _ = self.worker.kill().await;
        }
    }
    pub async fn start(root: &Path, profile: &Path, smoke: bool) -> Result<Self> {
        let listener = TcpListener::bind(ADDRESS)
            .await
            .map_err(|e| format!("Cannot bind v2 gateway {ADDRESS}: {e}"))?;
        let fixture = smoke && cfg!(debug_assertions) && std::env::args().any(|a| a == "--fixture");
        let token = if fixture {
            std::env::var("V2_TEST_TOKEN")?
        } else {
            format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
        };
        let runtime = root.join(if cfg!(windows) {
            "runtime/bun.exe"
        } else {
            "runtime/bun"
        });
        if !root.join("dist/index.html").is_file() {
            return Err("Build the React UI before launching".into());
        }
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
        if fixture {
            std::fs::create_dir(profile.join("state"))?;
            cmd.env("POLYGATE_HARNESS", "1");
        }
        cmd.current_dir(root)
            .arg("backend/v2-worker.ts")
            .env("POLYGATE_STATE", profile.join("state"))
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
        let mut lines = BufReader::new(worker.stdout.take().unwrap()).lines();
        let port = timeout(Duration::from_secs(45), async {
            while let Some(line) = lines.next_line().await? {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if v["polygateReady"] == true && v["host"] == "127.0.0.1" && v["https"] == false
                    {
                        if let Some(port) = v["port"].as_u64().filter(|n| (1..=65535).contains(n)) {
                            return Ok::<u64, std::io::Error>(port);
                        }
                    }
                }
            }
            Err(std::io::Error::other(
                "Compatibility worker exited before readiness",
            ))
        })
        .await??;
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let state = Backend {
            smoke,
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
            worker,
            server,
            token,
        })
    }
}
#[derive(Clone)]
struct Backend {
    smoke: bool,
    url: String,
    client: reqwest::Client,
}
fn strip(headers: &mut HeaderMap) {
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}
async fn dispatch(
    State(backend): State<Backend>,
    req: Request,
) -> std::result::Result<Response, StatusCode> {
    let (mut parts, body) = req.into_parts();
    if parts
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|v| v != ADDRESS && v != "localhost:14317")
    {
        return Err(StatusCode::FORBIDDEN);
    }
    if parts.uri.authority().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let path = parts.uri.path_and_query().map_or("/", |v| v.as_str());
    strip(&mut parts.headers);
    let mut outbound = backend
        .client
        .request(parts.method, format!("{}{path}", backend.url))
        .headers(parts.headers);
    if !body.is_end_stream() {
        outbound = outbound.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let upstream = outbound.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut headers = upstream.headers().clone();
    if backend.smoke && !cfg!(debug_assertions) {
        eprintln!("{} {}", upstream.status(), path.split('?').next().unwrap());
    }
    if let Some(csp) = headers.get_mut(header::CONTENT_SECURITY_POLICY) {
        if let Ok(v) = csp.to_str() {
            *csp = v
                .replace(
                    "connect-src 'self';",
                    "connect-src 'self' ipc: http://ipc.localhost https://ipc.localhost;",
                )
                .parse()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        }
    }
    strip(&mut headers);
    let mut result = Response::builder()
        .status(upstream.status())
        .body(Body::from_stream(upstream.bytes_stream()))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    *result.headers_mut() = headers;
    Ok(result)
}
