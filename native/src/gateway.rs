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

        let projection = Uuid::new_v4().simple().to_string();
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
            .env("POLYGATE_V2_PROJECTION", &projection)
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
            projection,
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
            worker,
            server,
            token,
        })
    }
}
#[derive(Clone)]
struct Backend {
    projection: String,
    db: sqlx::SqlitePool,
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
    if parts.method == "GET" {
        if let Some(asset) = crate::assets::serve(parts.uri.path()) {
            if let Some(origin) = parts.headers.get(header::ORIGIN) {
                let expected = format!(
                    "http://{}",
                    parts.headers[header::HOST].to_str().unwrap_or_default()
                );
                if origin != expected.as_str() {
                    return Err(StatusCode::FORBIDDEN);
                }
            }
            return Ok(asset);
        }
        if parts.uri.path().starts_with("/assets/") {
            return Err(StatusCode::NOT_FOUND);
        }
    }
    let path = parts.uri.path_and_query().map_or("/", |v| v.as_str());
    strip(&mut parts.headers);
    let query = |name: &str| {
        url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let days = query("days")
        .and_then(|d| d.parse::<usize>().ok())
        .unwrap_or(30);
    let usage = parts.method == "GET" && parts.uri.path() == "/admin/usage";
    let metrics = parts.method == "GET" && parts.uri.path() == "/admin/metrics";
    let hours = match query("range").as_deref() {
        Some("1" | "1h") => 1,
        Some("6" | "6h") => 6,
        _ => 24,
    };
    let history = parts.method == "GET"
        && parts.uri.path() == "/admin/metrics"
        && query("view").as_deref() == Some("overview");
    parts.headers.remove("x-pg-analytics");
    if usage || metrics {
        parts
            .headers
            .insert("x-pg-analytics", header::HeaderValue::from_static("1"));
    }
    let models = parts.method == "GET" && parts.uri.path() == "/v1/models";
    let count = parts.method == "POST" && parts.uri.path() == "/v1/messages/count_tokens";
    parts.headers.remove("x-pg-projection");
    if count || models {
        parts.headers.insert(
            "x-pg-projection",
            backend
                .projection
                .parse()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
        );
    }
    let mut pending = Some(body);
    if count {
        parts.headers.remove(header::CONTENT_LENGTH);
    }
    let mut outbound = backend
        .client
        .request(parts.method, format!("{}{path}", backend.url))
        .headers(parts.headers);
    if !count && pending.as_ref().is_some_and(|b| !b.is_end_stream()) {
        let body = pending.take().unwrap();
        outbound = outbound.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let upstream = outbound.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut headers = upstream.headers().clone();
    if (models || count) && upstream.status() == StatusCode::OK {
        let (status, output) = if models {
            let catalog: crate::catalog::Catalog =
                upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
            (StatusCode::OK, catalog.list())
        } else {
            let approval: Value = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
            if approval["authorized"] != true {
                return Err(StatusCode::BAD_GATEWAY);
            }
            match axum::body::to_bytes(pending.take().unwrap(), 8 * 1024 * 1024).await {
                Err(_) => (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    serde_json::json!({"error":{"type":"request_too_large","message":"Request exceeds 8 MiB"}}),
                ),
                Ok(bytes) => match serde_json::from_slice::<Value>(if bytes.is_empty() {
                    b"{}"
                } else {
                    &bytes
                }) {
                    Ok(v) if v.is_object() => (StatusCode::OK, crate::catalog::estimate(&v)),
                    _ => (
                        StatusCode::BAD_REQUEST,
                        serde_json::json!({"error":{"type":"invalid_json","message":"Request body must be a JSON object"}}),
                    ),
                },
            }
        };
        headers.remove(header::CONTENT_LENGTH);
        strip(&mut headers);
        let mut result = Response::new(Body::from(output.to_string()));
        *result.status_mut() = status;
        *result.headers_mut() = headers;
        return Ok(result);
    }
    if (usage || metrics) && upstream.status() == StatusCode::OK {
        let mut payload: Value = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        let now = payload["sampleAt"]
            .as_i64()
            .ok_or(StatusCode::BAD_GATEWAY)?;
        if usage {
            payload = crate::analytics::usage(&backend.db, days, now, &payload)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        } else {
            payload = crate::summary::summary(&backend.db, hours, now, &payload)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if history {
                crate::analytics::history(&backend.db, now, &mut payload)
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            }
        }
        headers.remove(header::CONTENT_LENGTH);
        strip(&mut headers);
        let mut result = Response::new(Body::from(payload.to_string()));
        *result.headers_mut() = headers;
        return Ok(result);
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
