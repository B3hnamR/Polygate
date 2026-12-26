//! Native Rust handlers for all Wave 1 Agent UI workspace routes (`/admin/agent/*`).
//! Backs sessions, folders/trust, rules, library, skills, models, and MCP view against
//! the encrypted vault (`settings.agent`), `AgentJournal`, `ModelRegistry`, and `McpHub`.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 16 * 1024 * 1024)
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

fn agent_mut(settings: &mut Value) -> Option<&mut serde_json::Map<String, Value>> {
    let root = settings.as_object_mut()?;
    let entry = root.entry("agent").or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry.as_object_mut()
}

fn agent_array_mut<'a>(
    agent: &'a mut serde_json::Map<String, Value>,
    key: &str,
) -> Option<&'a mut Vec<Value>> {
    let entry = agent.entry(key).or_insert_with(|| json!([]));
    if !entry.is_array() {
        *entry = json!([]);
    }
    entry.as_array_mut()
}

fn load_sessions(settings: &Value) -> Vec<Value> {
    settings
        .get("agent")
        .and_then(|a| a.get("sessions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub(super) fn trust_report_json(state: &StandaloneState, folder: &str) -> Value {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let list: Vec<Value> = if let Some(arr) = s
        .pointer("/agent/trustedFolders")
        .or_else(|| s.pointer("/agent/trust"))
        .and_then(Value::as_array)
    {
        arr.clone()
    } else {
        s.pointer("/agent/folders")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|f| f.get("trusted").and_then(Value::as_bool) == Some(true))
                    .filter_map(|f| f.get("folder").cloned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let trusted = !folder.is_empty()
        && (state
            .agent
            .lock()
            .ok()
            .is_some_and(|j| j.is_trusted(folder))
            || list.iter().any(|v| v.as_str() == Some(folder)));
    json!({
        "folder": folder,
        "fingerprint": "",
        "trusted": trusted,
        "complete": true,
        "files": [],
        "problems": [],
        "folders": list,
        "allowed": trusted,
    })
}

pub fn rules_response(state:&StandaloneState,sid:&str)->Response {
    let s=crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
    let folder=load_sessions(&s).into_iter().find(|x|x["id"]==sid).map(|x|x["folder"].clone());
    let rules:Vec<_>=s["agent"]["rules"].as_array().into_iter().flatten().filter(|r|folder.as_ref().is_some_and(|f|f.is_string()&&f==&r["folder"])).collect();
    ok_json(json!({"rules":rules,"inspections":[]}))
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    if !path.starts_with("/admin/agent/") {
        return None;
    }
    let now = now_ms();
    match (method, path) {
        (&Method::GET, "/admin/agent/engine")
        | (&Method::POST, "/admin/agent/engine/install" | "/admin/agent/engine/install/cancel" | "/admin/agent/engine/start" | "/admin/agent/engine/stop") => {
            let root=&state.backend.state_dir;
            if path.ends_with("/start") || path.ends_with("/stop") {
                let stop=path.ends_with("/stop");
                if !matches!(crate::storage::update_settings(root,|s|{
                    agent_mut(s).ok_or(())?.insert("engineStopped".into(),json!(stop));
                    Ok::<(),()>(())
                }),Ok(Ok(()))){return Some(bad_req("Cannot save engine state"))}

            }
            let s=crate::storage::load_settings(root).unwrap_or_default();
            let running=s["agent"]["engineStopped"]!=true;
            if !running && path.ends_with("/stop") {
                for session in load_sessions(&s) {
                    if let Some(id)=session["id"].as_str(){super::native_agent_turn::cancel_session(id);}
                }
            }
            Some(ok_json(json!({"ok":true,"installed":true,"running":running,
                "state":if running{"running"}else{"stopped"},"version":env!("CARGO_PKG_VERSION"),
                "problems":[],"maxSteps":super::native_agent_loop::max_steps(&s),"backups":s["agentBackups"]==true})))
        }
        (&Method::GET, "/admin/agent/models") => {
            let models: Vec<Value> = state
                .models
                .all()
                .into_iter()
                .map(|m| {
                    let usable = m.state != super::model_registry::ModelState::Unavailable
                        && m.cooldown_until <= now as f64;
                    json!({
                        "id": m.id,
                        "name": if m.name.is_empty() { m.upstream_id.clone() } else { m.name },
                        "provider": m.provider_id,
                        "context": m.context,
                        "output": 0,
                        "reasoning": m.reasoning,
                        "efforts": if m.reasoning { json!(["low", "medium", "high"]) } else { json!([]) },
                        "usable": usable,
                    })
                })
                .collect();
            Some(ok_json(json!({
                "models": models,
                "modes": {
                    "plan": "Plan and inspect only",
                    "edit": "Ask before editing files",
                    "auto": "Run trusted workspace edits",
                },
            })))
        }
        (&Method::POST, "/admin/agent/models/sync") => Some(ok_json(json!({
            "ok": true,
            "models": state.models.all().len(),
        }))),
        (&Method::GET, "/admin/agent/folders") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let folders = s
                .get("agent")
                .and_then(|a| a.get("folders"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            Some(ok_json(json!({ "folders": folders, "scratch": "" })))
        }
        (&Method::GET, "/admin/agent/trust") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let trusted: Vec<Value> = if let Some(arr) = s
                .pointer("/agent/trustedFolders")
                .or_else(|| s.pointer("/agent/trust"))
                .and_then(Value::as_array)
            {
                arr.clone()
            } else {
                s.pointer("/agent/folders")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter(|f| f.get("trusted").and_then(Value::as_bool) == Some(true))
                            .filter_map(|f| f.get("folder").cloned())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            Some(ok_json(json!({ "folders": trusted, "trusted": trusted })))
        }
        (&Method::POST, "/admin/agent/trust/allow") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let folder = val
                .get("folder")
                .or_else(|| val.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if folder.is_empty() {
                return Some(bad_req("missing_folder"));
            }
            if let Ok(mut j) = state.agent.lock() {
                j.trust_workspace(folder);
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "folders") {
                if let Some(existing) = list
                    .iter_mut()
                    .find(|f| f.get("folder").and_then(Value::as_str) == Some(folder))
                {
                    if let Some(obj) = existing.as_object_mut() {
                        obj.insert("trusted".into(), json!(true));
                    }
                } else {
                    list.push(json!({ "folder": folder, "trusted": true }));
                }
            }
            if let Some(tf) = agent_array_mut(agent, "trustedFolders")
                && !tf.iter().any(|v| v.as_str() == Some(folder))
            {
                tf.push(json!(folder));
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/trust/revoke") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let folder = val
                .get("folder")
                .or_else(|| val.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if let Ok(mut j) = state.agent.lock() {
                j.untrust_workspace(folder);
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(agent) = agent_mut(&mut settings) {
                if let Some(list) = agent.get_mut("folders").and_then(Value::as_array_mut) {
                    for f in list.iter_mut() {
                        if f.get("folder").and_then(Value::as_str) == Some(folder)
                            && let Some(obj) = f.as_object_mut()
                        {
                            obj.insert("trusted".into(), json!(false));
                        }
                    }
                }
                if let Some(tf) = agent
                    .get_mut("trustedFolders")
                    .and_then(Value::as_array_mut)
                {
                    tf.retain(|v| v.as_str() != Some(folder));
                }
            }
            Some(save_settings(state, settings))
        }
        (&Method::GET, "/admin/agent/mcp") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let selected = s
                .pointer("/agent/mcpTools")
                .or_else(|| s.pointer("/mcp/agentTools"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let sel_arr = selected.as_array().cloned().unwrap_or_default();
            let tools: Vec<Value> = state
                .mcp
                .visible_tools()
                .into_iter()
                .map(|t| {
                    let is_sel = sel_arr.iter().any(|e| {
                        e.as_str() == Some(&t.exposed_name)
                            || e.as_str() == Some(&t.name)
                            || (e.get("server").and_then(Value::as_str) == Some(&t.server_id)
                                && e.get("tool").and_then(Value::as_str) == Some(&t.name))
                    });
                    json!({
                        "id": t.exposed_name,
                        "server": t.server_id,
                        "name": t.name,
                        "description": t.description,
                        "selected": is_sel,
                    })
                })
                .collect();
            let mut snap = state.mcp.snapshot_with_settings(&s);
            if let Some(obj) = snap.as_object_mut() {
                obj.insert("tools".into(), json!(tools));
                obj.insert("selected".into(), selected);
            }
            Some(ok_json(snap))
        }
        (&Method::POST, "/admin/agent/mcp") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let tools = val.get("tools").cloned().unwrap_or_else(|| json!([]));
            let _ = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                if let Some(root) = settings.as_object_mut() {
                    let agent = root.entry("agent").or_insert_with(|| json!({}));
                    if let Some(a) = agent.as_object_mut() {
                        a.insert("mcpTools".into(), tools.clone());
                    }
                    let mcp = root.entry("mcp").or_insert_with(|| json!({}));
                    if let Some(m) = mcp.as_object_mut() {
                        m.insert("agentTools".into(), tools.clone());
                    }
                }
                Ok::<_, ()>(())
            });
            let mut snap = state.mcp.snapshot();
            if let Some(obj) = snap.as_object_mut() {
                obj.insert("selected".into(), tools);
            }
            Some(ok_json(snap))
        }
        (&Method::GET, "/admin/agent/library") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let lib = s.get("agent").and_then(|a| a.get("library"));
            Some(ok_json(json!({
                "instructions": lib.and_then(|l| l.get("instructions")).cloned().unwrap_or_else(|| json!([])),
                "skills": lib.and_then(|l| l.get("skills")).cloned().unwrap_or_else(|| json!([])),
                "revision": lib.and_then(|l| l.get("revision")).and_then(Value::as_u64).unwrap_or(0),
                "builtin": lib.and_then(|l| l.get("builtin")).cloned().unwrap_or_else(|| json!([])),
            })))
        }
        (&Method::POST, "/admin/agent/library") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            let cur_rev = agent
                .get("library")
                .and_then(|l| l.get("revision"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let next_lib = json!({
                "instructions": val.get("instructions").cloned().unwrap_or_else(|| json!([])),
                "skills": val.get("skills").cloned().unwrap_or_else(|| json!([])),
                "builtin": val.get("builtin").cloned().unwrap_or_else(|| json!([])),
                "revision": cur_rev + 1,
            });
            agent.insert("library".into(), next_lib.clone());
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            Some(ok_json(next_lib))
        }
        (&Method::GET, "/admin/agent/skills") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(json!({"running":s["agent"]["engineStopped"]!=true,"skills":super::native_agent_input::skills(&s).iter().map(|k|json!({"id":k["id"],"name":k["name"],"description":k["description"],"auto":k["auto"],"source":"polygate"})).collect::<Vec<_>>(),"templates":[]})))
        }
        (&Method::GET, "/admin/agent/rules") => Some(rules_response(state,"")),
        (&Method::POST, "/admin/agent/rules") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            let Some(rules) = agent_array_mut(agent, "rules") else {
                return Some(bad_req("corrupt_settings"));
            };
            let id = val
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map_or_else(|| Uuid::new_v4().simple().to_string(), str::to_owned);
            let mut item = val;
            if let Some(obj) = item.as_object_mut() {
                obj.insert("id".into(), json!(id));
            }
            rules.push(item);
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/rules/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let rule_id = val
                .get("rule")
                .or_else(|| val.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(rules) = agent_mut(&mut settings)
                .and_then(|a| a.get_mut("rules"))
                .and_then(Value::as_array_mut)
            {
                rules.retain(|r| {
                    r.get("id").and_then(Value::as_str) != Some(rule_id)
                        && r.as_str() != Some(rule_id)
                });
            }
            Some(save_settings(state, settings))
        }
        (&Method::GET, "/admin/agent/sessions") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(
                json!({ "sessions": load_sessions(&s), "failed": 0 }),
            ))
        }
        (&Method::POST, "/admin/agent/session/create") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let session = json!({
                "id": Uuid::new_v4().simple().to_string(),
                "title": val.get("title").and_then(Value::as_str).unwrap_or("New session"),
                "mode": val.get("mode").and_then(Value::as_str).unwrap_or("edit"),
                "model": val.get("model").and_then(Value::as_str).unwrap_or("auto"),
                "effort": val.get("effort").and_then(Value::as_str).unwrap_or(""),
                "folder": val.get("folder").and_then(Value::as_str).unwrap_or(""),
                "created": now,
            });
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "sessions") {
                list.insert(0, session.clone());
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            Some(ok_json(session))
        }
        (&Method::POST, "/admin/agent/session/rename")
        | (&Method::POST, "/admin/agent/session/mode")
        | (&Method::POST, "/admin/agent/session/model") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let field = if path.ends_with("/rename") {
                "title"
            } else if path.ends_with("/mode") {
                "mode"
            } else {
                "model"
            };
            if let Some(list) = agent_mut(&mut settings)
                .and_then(|a| a.get_mut("sessions"))
                .and_then(Value::as_array_mut)
                && let Some(item) = list
                    .iter_mut()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
                && let Some(obj) = item.as_object_mut()
            {
                if let Some(v) = val.get(field).cloned() {
                    obj.insert(field.into(), v);
                }
                if field == "model"
                    && let Some(eff) = val.get("effort").cloned()
                {
                    obj.insert("effort".into(), eff);
                }
            }
            let resp = save_settings(state, settings);
            if field == "mode" && resp.status() == StatusCode::OK {
                super::native_agent_events::publish(
                    &state.backend.state_dir,
                    id,
                    "agent.mode",
                    json!({ "sessionID": id, "mode": val.get("mode").cloned().unwrap_or(json!("ask")) }),
                );
            }
            Some(resp)
        }
        (&Method::POST, "/admin/agent/session/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(list) = agent_mut(&mut settings)
                .and_then(|a| a.get_mut("sessions"))
                .and_then(Value::as_array_mut)
            {
                list.retain(|s| s.get("id").and_then(Value::as_str) != Some(id.as_str()));
            }
            super::native_agent_approvals::forget_session(&id);
            super::native_agent_events::publish(
                &state.backend.state_dir,
                &id,
                "agent.deleted",
                json!({ "sessionID": id }),
            );
            Some(save_settings(state, settings))
        }
        (&Method::GET, "/admin/agent/events") => Some(super::native_agent_events::sse_response(
            state.backend.state_dir.clone(),
            String::new(),
        )),
        (&Method::GET, "/admin/agent/session/changes") => {
            Some(ok_json(json!({ "changes": [], "turns": [] })))
        }
        (&Method::GET, "/admin/agent/session/project") => {
            Some(ok_json(json!({ "instructions": [], "skills": [], "sources": [] })))
        }
        (&Method::GET, "/admin/agent/session/children") => Some(ok_json(json!({ "children": [] }))),
        (&Method::GET, "/admin/agent/session/forms") => Some(ok_json(json!({ "forms": [] }))),
        (&Method::GET, "/admin/agent/session/git") => {
            Some(ok_json(json!({ "repo": false, "files": [] })))
        }
        (&Method::POST, "/admin/agent/session/git") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) = super::native_agent_terminal::inspect_git(state, &val);
            Some(super::direct::json_response(st, doc))
        }
        (&Method::GET, "/admin/agent/session/terminal") => {
            Some(ok_json(super::native_agent_terminal::state_json("")))
        }
        (&Method::POST, "/admin/agent/session/terminal/run") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let (st, doc) = super::native_agent_terminal::handle_run_post(state, &val);
            Some(super::direct::json_response(st, doc))
        }
        (&Method::POST, "/admin/agent/session/terminal/stop") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
            Some(ok_json(super::native_agent_terminal::stop_command(sid)))
        }
        (&Method::POST, "/admin/agent/session/terminal/clear") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
            match super::native_agent_terminal::clear_terminal(sid) {
                Ok(doc) => Some(ok_json(doc)),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/agent/session/cancel") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
            let canceled = !sid.is_empty() && super::native_agent_turn::cancel_session(sid);
            if !sid.is_empty() && !canceled {
                super::native_agent_events::publish(
                    &state.backend.state_dir,
                    sid,
                    "session.status",
                    json!({ "sessionID": sid, "busy": false, "status": "idle", "canceled": true }),
                );
            }
            Some(ok_json(json!({ "ok": true, "canceled": true, "stoppedActiveTurn": canceled })))
        }
        (&Method::POST, "/admin/agent/session/approve") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let decision = val
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or("deny");
            if !matches!(decision, "once" | "always" | "session" | "project" | "deny") {
                return Some(bad_req("invalid_decision"));
            }
            let req_id = val.get("request").and_then(Value::as_str).unwrap_or("");
            let sid=val["id"].as_str().unwrap_or_default();
            if decision=="project" {
                let Some(folder)=load_sessions(&settings).into_iter().find(|x|x["id"]==sid && !sid.is_empty())
                    .and_then(|x|x["folder"].as_str().filter(|v|!v.is_empty()).map(str::to_owned)) else{return Some(bad_req("Project folder required"))};
                let Some(p)=super::native_agent_approvals::list_pending(sid).into_iter().find(|p|p["id"]==req_id) else{return Some(bad_req("Approval expired"))};
                let rules=agent_mut(&mut settings).and_then(|a|agent_array_mut(a,"rules"))?;
                rules.push(json!({"folder":folder,"id":req_id,"effect":"allow","action":p["action"],"input":p["input"],"resources":p["resources"],"created":now}));
            }
            let resumed = if !req_id.is_empty() {
                super::native_agent_approvals::resolve_approval(req_id, decision)
            } else {
                false
            };
            let rec = json!({
                "session": val.get("id").and_then(Value::as_str).unwrap_or(""),
                "request": req_id,
                "decision": decision,
                "resumed": resumed,
                "at": now,
            });
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "approvals") {
                list.push(rec);
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/session/form") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let rec = json!({
                "session": val.get("id").and_then(Value::as_str).unwrap_or(""),
                "form": val.get("form").and_then(Value::as_str).unwrap_or(""),
                "cancel": val.get("cancel").and_then(Value::as_bool).unwrap_or(false),
                "answer": val.get("answer").cloned().unwrap_or(Value::Null),
                "at": now,
            });
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "forms") {
                list.push(rec);
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/session/inbox/cancel")
        | (&Method::POST, "/admin/agent/session/inbox/steer") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let inbox = val.get("inbox").and_then(Value::as_str).unwrap_or("");
            let valid_inbox = !inbox.is_empty()
                && inbox.len() <= 128
                && inbox
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !valid_inbox {
                return Some(bad_req("Name the queued message."));
            }
            let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
            let is_steer = path.ends_with("/steer");
            if is_steer {
                let folder = val.get("folder").and_then(Value::as_str).unwrap_or("");
                if !folder.is_empty()
                    && !state
                        .agent
                        .lock()
                        .map(|j| j.is_trusted(folder))
                        .unwrap_or(false)
                {
                    return Some(super::direct::json_response(
                        StatusCode::FORBIDDEN,
                        json!({ "error": "Folder is not trusted" }),
                    ));
                }
                if let Some(item) =
                    super::native_agent_inbox::take_item_for_steer(&state.backend.state_dir, sid, inbox)
                {
                    let user_msg = super::native_agent_inbox::build_user_message(
                        &item.id,
                        &item.text,
                        &item.files,
                        &item.skills,
                        now,
                    );
                    super::native_agent_events::append_message(
                        &state.backend.state_dir,
                        sid,
                        user_msg,
                    );
                    super::native_agent_events::publish(
                        &state.backend.state_dir,
                        sid,
                        "session.inbox.delivered",
                        json!({ "sessionID": sid, "inboxID": item.id }),
                    );
                    let turn_id = super::native_agent_turn::spawn_turn_with_mode(
                        state.clone(),
                        sid.to_owned(),
                        item.model,
                        item.folder.filter(|f| !f.is_empty()),
                        item.mode,
                    );
                    return Some(ok_json(json!({ "ok": true, "turnId": turn_id, "steered": true })));
                }
            } else {
                let _ = super::native_agent_inbox::cancel_item(&state.backend.state_dir, sid, inbox);
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let rec = json!({
                "session": sid,
                "inbox": inbox,
                "action": if is_steer { "steer" } else { "cancel" },
                "at": now,
            });
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "inboxActions") {
                list.push(rec);
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/session/project")
        | (&Method::POST, "/admin/agent/session/project/source") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let folder = val
                .get("folder")
                .or_else(|| val.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !folder.is_empty()
                && !state
                    .agent
                    .lock()
                    .ok()
                    .is_some_and(|j| j.is_trusted(folder))
            {
                return Some(super::direct::json_response(
                    StatusCode::FORBIDDEN,
                    json!({ "error": "Folder is not trusted" }),
                ));
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            let key = if path.ends_with("/source") {
                "projectSources"
            } else {
                "projects"
            };
            if let Some(list) = agent_array_mut(agent, key) {
                list.push(val);
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/session/recording/resolve") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "recordingDecisions") {
                list.push(val);
            }
            Some(save_settings(state, settings))
        }
        (&Method::POST, "/admin/agent/session/undo") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let folder = load_sessions(&s)
                .into_iter()
                .find(|x| x.get("id").and_then(Value::as_str) == Some(sid))
                .and_then(|x| x.get("folder").and_then(Value::as_str).map(str::to_owned))
                .filter(|f| !f.is_empty() && state.agent.lock().ok().is_some_and(|j| j.is_trusted(f)));
            Some(match super::native_agent_changes::undo_session(&state.backend.state_dir,sid,folder.as_deref().map(std::path::Path::new),val["message"].as_str().unwrap_or("")){
                Ok(v)=>ok_json(v),
                Err(message)=>super::direct::json_response(StatusCode::CONFLICT,json!({"error":{"type":"agent_undo_conflict","message":message}}))
            })
        }
        (&Method::POST, "/admin/agent/session/prompt") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let sid = val.get("id").and_then(Value::as_str).unwrap_or("");
            let prompt = val
                .get("prompt")
                .or_else(|| val.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if sid.is_empty(){return Some(bad_req("Missing session"))}
            if prompt.is_empty() && !["files","skills"].iter().any(|k|val[*k].as_array().is_some_and(|a|!a.is_empty())) {
                return Some(bad_req("Prompt text is required"));
            }
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if settings["agent"]["engineStopped"]==true {return Some(super::direct::json_response(StatusCode::CONFLICT,json!({"error":"Start the Agent engine first"})))}
            if let Err(e)=super::native_agent_input::content(&val,&settings){return Some(bad_req(e))}
            let sess_meta = load_sessions(&settings)
                .into_iter()
                .find(|x| x.get("id").and_then(Value::as_str) == Some(sid));
            let folder = val
                .get("folder")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    sess_meta
                        .as_ref()
                        .and_then(|x| x.get("folder").and_then(Value::as_str))
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_default();
            let model_hint = val
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    sess_meta
                        .as_ref()
                        .and_then(|x| x.get("model").and_then(Value::as_str))
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                });
            let mode_hint = val
                .get("mode")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    sess_meta
                        .as_ref()
                        .and_then(|x| x.get("mode").and_then(Value::as_str))
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                });
            if !folder.is_empty()
                && !state
                    .agent
                    .lock()
                    .ok()
                    .is_some_and(|j| j.is_trusted(&folder))
            {
                return Some(super::direct::json_response(
                    StatusCode::FORBIDDEN,
                    json!({ "error": "Folder is not trusted" }),
                ));
            }
            let delivery = val
                .get("delivery")
                .and_then(Value::as_str)
                .unwrap_or("steer");
            let files = val.get("files").cloned().unwrap_or_else(|| json!([]));
            let skills = val.get("skills").cloned().unwrap_or_else(|| json!([]));
            let msg_id = Uuid::new_v4().simple().to_string();
            if delivery == "queue" && super::native_agent_turn::is_busy(sid) {
                super::native_agent_inbox::enqueue(
                    &state.backend.state_dir,
                    sid,
                    super::native_agent_inbox::QueuedPrompt {
                        id: msg_id.clone(),
                        text: prompt.to_owned(),
                        model: model_hint,
                        folder: (!folder.is_empty()).then_some(folder),
                        mode: mode_hint,
                        files,
                        skills,
                    },
                );
                return Some(ok_json(json!({
                    "ok": true,
                    "queued": true,
                    "id": msg_id,
                    "inboxID": msg_id,
                    "session": sid,
                    "limited": false,
                })));
            }
            let Some(agent) = agent_mut(&mut settings) else {
                return Some(bad_req("corrupt_settings"));
            };
            if let Some(list) = agent_array_mut(agent, "prompts") {
                list.push(json!({ "session": sid, "prompt": prompt, "at": now }));
            }
            let user_msg = super::native_agent_inbox::build_user_message(
                &msg_id, prompt, &files, &skills, now,
            );
            super::native_agent_events::append_message(&state.backend.state_dir, sid, user_msg.clone());
            super::native_agent_events::publish(
                &state.backend.state_dir,
                sid,
                "session.inbox.enqueued",
                json!({
                    "sessionID": sid,
                    "inboxID": msg_id,
                    "item": {
                        "type": "user",
                        "delivery": "steer",
                        "payload": { "text": prompt, "files": files, "skills": skills },
                    }
                }),
            );
            super::native_agent_events::publish(
                &state.backend.state_dir,
                sid,
                "session.inbox.delivered",
                json!({ "sessionID": sid, "inboxID": msg_id }),
            );
            let resp = save_settings(state, settings);
            if resp.status() == StatusCode::OK {
                let turn_id = super::native_agent_turn::spawn_turn_with_mode(
                    state.clone(),
                    sid.to_owned(),
                    model_hint,
                    (!folder.is_empty()).then_some(folder),
                    mode_hint,
                );
                return Some(ok_json(json!({
                    "ok": true,
                    "id": msg_id,
                    "turnId": turn_id,
                    "session": sid,
                    "limited": false,
                })));
            }
            Some(resp)
        }
        _ => None,
    }
}
