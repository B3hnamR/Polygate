//! Freebuff cloud turns. One journal per state directory prevents duplicate submissions.
use super::{compatible_exit::Exit, native_exit_resolver::request_for_exit};
use axum::body::{Body, Bytes};
use serde_json::{Value, json};
use std::{collections::HashSet, io::Write, path::Path, time::Duration};
use tokio::sync::mpsc::{self, Receiver, Sender};
type Failure = (u16, &'static str);
const FAILED: Failure = (
    502,
    "Workspace response unconfirmed. Check the pending run before retrying.",
);
const INVALID: Failure = (400, "Invalid workspace configuration or prompt");
pub fn journal_path(root: &Path, s: &Value) -> Result<std::path::PathBuf, Failure> {
    let name = s["freebuff"]["workspace"]["pendingPath"]
        .as_str()
        .unwrap_or("")
        .trim();
    let name = if name.is_empty() {
        "pending.json"
    } else {
        name
    };
    // Windows resolves device names even with an extension, including NUL.json.
    let stem = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "NUL" | "AUX" | "PRN")
        || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| matches!(suffix.as_bytes(), [b'1'..=b'9']));
    if device || name.len() > 200
        || !name.ends_with(".json")
        || name.starts_with('.')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err((400, "Use a JSON filename for the workspace journal"));
    }
    Ok(root.join("providers/freebuff").join(name))
}

pub fn pending(root: &Path, s: &Value) -> Option<Value> {
    let path = journal_path(root, s).ok()?;
    let entry: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(
        json!({"runId":entry["runId"].as_str()?,"workspaceId":entry["workspaceId"].as_str()?,"createdAt":entry["createdAt"]}),
    )
}

pub fn active(s: &Value) -> bool {
    let f = &s["freebuff"];
    match f["transportMode"].as_str() {
        Some("workspace") => true,
        None | Some("auto") => f["workspace"]["enabled"] == true,
        _ => false,
    }
}
// Check the original request before normalization can discard unsupported options.
pub fn accepts_chat(request: &Value) -> bool {
    request.as_object().is_some_and(|obj| {
        obj.keys().all(|key| matches!(key.as_str(), "model" | "messages" | "stream" | "workspace_id"))
            && obj.get("stream").is_none_or(Value::is_boolean)
            && single_message(request).is_some()
    })
}

pub fn chat_prompt<'a>(s: &Value, body: &'a Value) -> Option<&'a str> {
    if body.get("workspace_id").is_some_and(|id| *id != s["freebuff"]["workspace"]["workspaceId"]) {
        return None;
    }
    single_message(body)
}

fn single_message(body: &Value) -> Option<&str> {
    let [msg] = body["messages"].as_array()?.as_slice() else {
        return None;
    };
    if msg["role"] != "user"
        || msg
            .as_object()?
            .keys()
            .any(|k| !matches!(k.as_str(), "role" | "content"))
    {
        return None;
    }
    msg["content"]
        .as_str()
        .filter(|v| !v.trim().is_empty() && v.len() <= 65536)
}
struct Cloud {
    client: reqwest::Client,
    exit: Exit,
    base: String,
    cookie: String,
}
impl Cloud {
    fn request(&self, path: &str, post: bool) -> Result<reqwest::RequestBuilder, Failure> {
        let method = if post {
            reqwest::Method::POST
        } else {
            reqwest::Method::GET
        };
        let url = format!("{}/api/workspace/cloud/{path}", self.base);
        Ok(request_for_exit(&self.client, &self.exit, method, &url)
            .map_err(|_| FAILED)?
            .header("cookie", &self.cookie)
            .header("origin", &self.base)
            .header("x-freebuff-client", "desktop")
            .header("x-freebuff-desktop-version", "0.0.199")
            .header("x-freebuff-cloud-questions", "1")
            .header("x-freebuff-workspace-renderer", "web-workspace")
            .timeout(Duration::from_secs(if post { 45 } else { 20 })))
    }
    async fn get(&self, path: &str) -> Result<Value, Failure> {
        self.request(path, false)?
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| FAILED)?
            .json()
            .await
            .map_err(|_| FAILED)
    }
    async fn follow(&self, id: &str, tx: &Sender<Value>) -> Result<bool, Failure> {
        let path = format!("history/runs/{id}");
        let mut seen = HashSet::new();
        let mut bytes = 0;
        let mut usage = json!({});
        let mut cursor = String::new();
        loop {
            let status = self.get(&path).await?;
            let done = match status["status"].as_str() {
                Some("completed") => true,
                Some("failed" | "cancelled" | "canceled") => return Ok(false),
                None | Some("") => return Err(FAILED),
                _ => false,
            };
            for index in 0..1000 {
                let page = self
                    .get(&format!("{path}/events?limit=100{cursor}"))
                    .await?;
                for event in page["items"].as_array().ok_or(FAILED)? {
                    let n = event["id"]
                        .as_u64()
                        .or_else(|| event["id"].as_str()?.parse().ok())
                        .ok_or(FAILED)?;
                    if !seen.insert(n) {
                        continue;
                    }
                    if seen.len() > 100_000 {
                        return Err(FAILED);
                    }
                    let item = match event["kind"].as_str() {
                        Some("chunk" | "reasoning_chunk") => {
                            let text = event["payload"].as_str().ok_or(FAILED)?;
                            bytes += text.len();
                            if bytes > 16 * 1024 * 1024 {
                                return Err(FAILED);
                            }
                            json!({"type":if event["kind"]=="chunk"{"text"}else{"reasoning"},"id":n.to_string(),"text":text})
                        }
                        Some("metrics") if event["payload"]["usage"].is_object() => {
                            usage = event["payload"]["usage"].clone();
                            json!({"type":"usage","usage":usage})
                        }
                        _ => continue,
                    };
                    let _ = tx.send(item).await;
                }
                let Some(next) = page["nextCursor"].as_str() else {
                    break;
                };
                let next = format!(
                    "&cursor={}",
                    url::form_urlencoded::byte_serialize(next.as_bytes()).collect::<String>()
                );
                if next == cursor || index == 999 {
                    return Err(FAILED);
                }
                cursor = next;
            }
            if done {
                let _ = tx.send(json!({"type":"completed","usage":usage})).await;
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}
pub struct Turn {
    id: String,
    model: String,
    rx: Receiver<Value>,
}
pub async fn start(root: &Path, exit: &Exit, s: &Value, prompt: &str) -> Result<Turn, Failure> {
    let f = &s["freebuff"];
    let cfg = &f["workspace"];
    if cfg["enabled"] != true {
        return Err((503, "Workspace disabled"));
    }
    if prompt.trim().is_empty()
        || prompt.len() > 65536
        || ["workspaceId", "deviceSessionId", "bindingId", "instanceId"]
            .iter()
            .any(|&k| {
                cfg[k]
                    .as_str()
                    .is_none_or(|v| uuid::Uuid::parse_str(v).is_err())
            })
        || cfg["projectId"].as_str().is_none_or(|v| {
            v.is_empty()
                || v.len() > 200
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        || !matches!(cfg["effort"].as_str(), Some("low" | "medium" | "high"))
    {
        return Err(INVALID);
    }
    let model = cfg["model"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or(INVALID)?
        .to_owned();
    let cloud = connect(f, exit)?;
    let guard = LOCK
        .try_lock()
        .map_err(|_| (409, "Workspace turn already running"))?;
    let id = uuid::Uuid::new_v4().to_string();
    let dir = root.join("providers/freebuff");
    std::fs::create_dir_all(&dir).map_err(|_| FAILED)?;
    let journal = journal_path(root, s)?;
    let mut file = std::fs::File::create_new(&journal).map_err(|_| {
        (
            409,
            "Pending Freebuff workspace run. Reconcile the pending run before retrying.",
        )
    })?;
    let pending = json!({"runId":id,"workspaceId":cfg["workspaceId"],"createdAt":super::native_keys::now_ms()});
    write!(file, "{pending}")
        .and_then(|_| file.sync_all())
        .map_err(|_| FAILED)?;
    drop(file);
    let payload = json!({"run":{"adTelemetry":true,"workspaceId":cfg["workspaceId"],"deviceExecution":{"sessionId":cfg["deviceSessionId"],"bindingId":cfg["bindingId"]},"projectId":cfg["projectId"],"runId":id,"instanceId":cfg["instanceId"],"prompt":prompt,"model":model,"agentMode":"build","injectAgentsMd":true,"effort":cfg["effort"]},"admission":{"wire":model,"model":model,"attemptId":id,"walletLimit":0,"catalog":false}});
    let submitted: Value = cloud
        .request("sends", true)?
        .json(&payload)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| FAILED)?
        .json()
        .await
        .map_err(|_| FAILED)?;
    match submitted["kind"].as_str() {
        Some("submitted") => {}
        Some("refused") => {
            let _ = std::fs::remove_file(journal);
            return Err((409, "Workspace admission refused"));
        }
        _ => return Err(FAILED),
    }
    let (tx, rx) = mpsc::channel(64);
    let run = id.clone();
    let timeout = Duration::from_millis(
        f["requestTimeoutMs"]
            .as_u64()
            .unwrap_or(120000)
            .clamp(1000, 600000),
    );
    tokio::spawn(async move {
        let _guard = guard;
        let _ = tx.send(json!({"type":"accepted","run_id":run})).await;
        let result = tokio::time::timeout(timeout, cloud.follow(&run, &tx)).await;
        if matches!(result, Ok(Ok(_))) {
            let _ = std::fs::remove_file(journal);
        }
        if !matches!(result, Ok(Ok(true))) {
            let _=tx.send(json!({"type":"error","run_id":run,"message":if matches!(result,Ok(Ok(false))){"Workspace run failed or was canceled"}else{FAILED.1}})).await;
        }
    });
    Ok(Turn { id, model, rx })
}
impl Turn {
    pub async fn collect(mut self) -> Result<Value, Failure> {
        let (mut text, mut reasoning) = (String::new(), String::new());
        while let Some(e) = self.rx.recv().await {
            let t = e["text"].as_str().unwrap_or_default();
            match e["type"].as_str() {
                Some("text") => text.push_str(t),
                Some("reasoning") => reasoning.push_str(t),
                Some("completed") => {
                    return Ok(
                        json!({"run_id":self.id,"status":"completed","text":text,"reasoning":reasoning,"usage":e["usage"]}),
                    );
                }
                Some("error") => return Err(FAILED),
                _ => {}
            }
        }
        Err(FAILED)
    }
    pub fn stream(self, chat: bool) -> Body {
        let created = super::native_keys::now_ms() / 1000;
        Body::from_stream(futures_util::stream::unfold(
            self,
            move |mut turn| async move {
                loop {
                    let e = turn.rx.recv().await?;
                    let done = e["type"] == "completed";
                    let value = if !chat {
                        e
                    } else if e["type"] == "error" {
                        json!({"error":{"message":e["message"],"type":"workspace_error"}})
                    } else {
                        let delta = match e["type"].as_str() {
                            Some("accepted") => json!({"role":"assistant"}),
                            Some("text") => json!({"content":e["text"]}),
                            Some("reasoning") => json!({"reasoning_content":e["text"]}),
                            Some("completed") => json!({}),
                            _ => continue,
                        };
                        let mut chunk = json!({"id":format!("chatcmpl-{}",turn.id),"model":turn.model,"created":created,"object":"chat.completion.chunk","choices":[{"index":0,"delta":delta,"finish_reason":if done{Some("stop")}else{None}}]});
                        if done {
                            let u = &e["usage"];
                            chunk["usage"] = json!({"prompt_tokens":u["inputTokens"].as_u64().unwrap_or_default(),"completion_tokens":u["outputTokens"].as_u64().unwrap_or_default(),"total_tokens":u["totalTokens"].as_u64().unwrap_or_default()});
                        }
                        chunk
                    };
                    let tail = if chat && done { "data: [DONE]\n\n" } else { "" };
                    return Some((
                        Ok::<_, std::io::Error>(Bytes::from(format!("data: {value}\n\n{tail}"))),
                        turn,
                    ));
                }
            },
        ))
    }
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn connect(f: &Value, exit: &Exit) -> Result<Cloud, Failure> {
    let cfg = &f["workspace"];
    let account = f["accounts"].as_array().into_iter().flatten().find(|a| {
        a["kind"] == "cookie"
            && a["enabled"] != false
            && a["id"].is_string()
            && a["id"] == cfg["cookieAccountId"]
    });
    let cookie = account
        .and_then(|a| a["token"].as_str())
        .or_else(|| cfg["cookie"].as_str())
        .filter(|v| {
            v.split(';').any(|p| {
                p.trim()
                    .strip_prefix("__Secure-next-auth.session-token=")
                    .is_some_and(|s| !s.is_empty())
            })
        })
        .ok_or((400, "Select a valid workspace cookie account"))?;
    let base = f["webHost"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or("https://freebuff.com")
        .trim_end_matches('/');
    let url = url::Url::parse(base).map_err(|_| INVALID)?;
    if url.scheme() != "https" && url.host_str() != Some("127.0.0.1") {
        return Err(INVALID);
    }
    let cloud = Cloud {
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| FAILED)?,
        exit: exit.clone(),
        base: base.into(),
        cookie: cookie.into(),
    };

    Ok(cloud)
}

pub async fn reconcile(
    state: &super::native_server::StandaloneState,
    s: &Value,
    clear: bool,
) -> Result<Value, Failure> {
    let _guard = LOCK
        .try_lock()
        .map_err(|_| (409, "Workspace turn still running"))?;
    let journal = journal_path(&state.backend.state_dir, s)?;
    let bytes = match std::fs::read(&journal) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({"pending":false,"status":"none"}));
        }
        Err(_) => return Err(FAILED),
    };
    let mut status = "cleared".to_string();
    let pending: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    if !pending["workspaceId"].is_string() || !pending["runId"].is_string() {
        return Err(INVALID);
    }
    if !clear {
        if pending["workspaceId"] != s["freebuff"]["workspace"]["workspaceId"] {
            return Err(INVALID);
        }
        let id = uuid::Uuid::parse_str(pending["runId"].as_str().ok_or(INVALID)?)
            .map_err(|_| INVALID)?;
        let (_, exit) = super::native_v1_ext::provider_exit(state, s, "freebuff")
            .map_err(|_| (503, "No workspace route"))?;
        let result = connect(&s["freebuff"], &exit)?
            .get(&format!("history/runs/{id}"))
            .await?;
        status = result["status"].as_str().ok_or(FAILED)?.to_owned();
        if !matches!(
            status.as_str(),
            "completed" | "canceled" | "cancelled" | "failed"
        ) {
            return Ok(json!({"pending":true,"status":status}));
        }
    }
    std::fs::remove_file(journal).map_err(|_| FAILED)?;
    Ok(json!({"pending":false,"status":status}))
}

#[tokio::test]
async fn workspace_confirms_completion_and_deduplicates_history() {
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let app=Router::new().route("/api/workspace/cloud/sends",post(|Json(b):Json<Value>|async move{
 assert_eq!(b["run"]["prompt"],"test");Json(json!({"kind":"submitted"}))}))
 .route("/api/workspace/cloud/history/runs/{id}",get(||async{Json(json!({"status":"completed"}))}))
 .route("/api/workspace/cloud/history/runs/{id}/events",get(||async{Json(json!({"items":[{"kind":"chunk","id":1,"payload":"hello"},{"kind":"chunk","id":"1","payload":"hello"},{"kind":"metrics","id":2,"payload":{"usage":{"inputTokens":4}}}]}))}));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let id = uuid::Uuid::new_v4().to_string();
    let s = json!({"freebuff":{"webHost":host,"workspace":{"cookie":"__Secure-next-auth.session-token=fixture","workspaceId":id,"instanceId":id,"deviceSessionId":id,"bindingId":id,"enabled":true,"model":"m","effort":"low","projectId":"demo"}}});
    let root = tempfile::tempdir().unwrap();
    let run = start(root.path(), &Exit::Direct {}, &s, "test")
        .await
        .unwrap();
    let out = run.collect().await.unwrap();
    assert_eq!(out["text"], "hello");
    assert_eq!(out["usage"]["inputTokens"], 4);
    let run = start(root.path(), &Exit::Direct {}, &s, "test")
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(run.stream(true), 65536).await.unwrap();
    let stream = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(stream.contains("hello") && stream.ends_with("data: [DONE]\n\n"));
    task.abort();
}

#[cfg(test)]
#[path = "workspace_input_tests.rs"]
mod workspace_input_tests;
