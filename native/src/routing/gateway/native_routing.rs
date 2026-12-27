//! Native routing helpers: model chains, needs-based selection, exit-exhaustion
//! detection, OpenCode core-tool trimming, and unambiguous tool-argument repair.
use super::model_registry::ModelRecord;
use super::route_selector::{RouteSelector, Strategy};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

pub const CORE_TOOLS: &[&str] = &[
    "bash",
    "shell",
    "read",
    "edit",
    "write",
    "glob",
    "grep",
    "list",
    "patch",
    "apply_patch",
    "multiedit",
    "webfetch",
    "websearch",
    "codesearch",
    "task",
    "todowrite",
    "todoread",
    "skill",
    "question",
    "lsp",
    "batch",
    "invalid",
];

#[derive(Debug, Clone, Copy, Default)]
pub struct Needs {
    pub tools: bool,
    pub images: bool,
    pub tokens: u64,
}

pub fn needs_of(chat: &Value) -> Needs {
    let tools = chat
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let images = chat
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|msgs| {
            msgs.iter().any(|m| {
                m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| {
                        parts.iter().any(|p| {
                            matches!(
                                p.get("type").and_then(Value::as_str),
                                Some("image_url" | "input_image" | "image")
                            )
                        })
                    })
            })
        });
    let tokens = super::catalog::estimate(chat)["input_tokens"]
        .as_u64()
        .unwrap_or_default();
    Needs {
        tools,
        images,
        tokens,
    }
}

fn fits_needs(m: &ModelRecord, needs: Needs) -> bool {
    if (needs.images && m.images==Some(false)) || needs.tools && !m.tools {
        return false;
    }
    if needs.tokens > 0 && m.context > 0 && needs.tokens > m.context {
        return false;
    }
    true
}

fn rank_auto(usable: &[ModelRecord], mode: &str, needs: Needs) -> Vec<ModelRecord> {
    let mut list: Vec<ModelRecord> = usable.iter().filter(|m| fits_needs(m, needs)).cloned().collect();
    if list.is_empty() {
        list = usable.to_vec();
    }
    if mode=="auto:smart"{list.retain(|m|m.reasoning || m.score>=65);}
    list.sort_by_key(|m|(m.priority,std::cmp::Reverse(m.score-m.penalty),m.latency==0,m.latency));
    if mode=="auto:fast"{list.sort_by_key(|m|(m.latency==0,m.latency));}
    list
}

pub fn resolve_alias<'a>(requested:&'a str,settings:&Value,all:&'a [ModelRecord])->&'a str{
    if all.iter().any(|m|m.id==requested||m.upstream_id==requested){return requested;}
    let Some((id,key))=requested.split_once(['/',':']) else{return requested;};
    if !settings["providers"].as_array().into_iter().flatten().any(|p|p["enabled"]==true&&p["kind"]=="qwenwork"&&p["id"].as_str().is_some_and(|s|s.eq_ignore_ascii_case(id))){return requested;}
    let lower=key.to_ascii_lowercase();
    let alias=match lower.as_str(){
    "flash"|"standard"=>"qwen3.8-flash","pro"=>"glm-5.3","flagship"=>"gpt-6.1-sol",
    "deepseek-v4.1-flash"=>"deepseek-flash","qwen-3.8-flash"=>"qwen3.8-flash",
    "qwen-3.8-max"=>"qwen3.8-max","qwen-4-max"=>"qwen4-max","minimax-m3.1"=>"minimax-m3.1-flash","kimi-k3.1"=>"kimi-k3.1-pro",_=>key};
    let eligible=all.iter().filter(|m|m.provider_id.eq_ignore_ascii_case(id));
    eligible.clone().find(|m|m.upstream_id.eq_ignore_ascii_case(key)||m.name.eq_ignore_ascii_case(key))
      .or_else(||eligible.into_iter().find(|m|m.upstream_id==alias)).map_or(requested,|m|m.id.as_str())
}

/// Expands a requested model string (explicit model, enabled chain, or `"auto"`)
/// into ordered candidate models, applying needs-based filtering and strategy.
pub fn expand_candidates(settings:&Value, usable:&[ModelRecord], requested:Option<&str>, needs:Needs, strategy:Strategy, selector:&RouteSelector, now_ms:f64)->(Vec<ModelRecord>,bool){
    let (mut picks,chain)=dispatch_candidates(settings,usable,requested,needs,strategy,selector,now_ms);
    if !chain && matches!(requested.unwrap_or("").trim(),""|"auto"|"auto:smart"|"auto:fast"){picks.truncate(3);}
    (picks,chain)
}

pub fn dispatch_candidates(
    settings: &Value,
    usable: &[ModelRecord],
    requested: Option<&str>,
    needs: Needs,
    strategy: Strategy,
    selector: &RouteSelector,
    now_ms: f64,
) -> (Vec<ModelRecord>, bool) {
    let req = resolve_alias(requested.unwrap_or("").trim(),settings,usable);
    if let Some(chain) = settings
        .get("chains")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|c| {
                c.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                    && c.get("name").and_then(Value::as_str) == Some(req)
            })
        })
    {
        let mut picks = Vec::new();
        let mut seen = HashSet::new();
        let steps = chain
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for step in steps.iter().filter_map(Value::as_str) {
            if matches!(step, "auto" | "auto:smart" | "auto:fast") {
                for m in rank_auto(usable, step, needs).into_iter().take(3) {
                    if seen.insert(m.id.clone()) {
                        picks.push(m);
                    }
                }
                continue;
            }
            let step=resolve_alias(step,settings,usable);
            if let Some(m) = usable
                .iter()
                .find(|m| m.id == step || m.upstream_id == step)
                && seen.insert(m.id.clone())
            {
                picks.push(m.clone());
            }
        }
        return (picks, true);
    }

    if req.is_empty() || matches!(req, "auto" | "auto:smart" | "auto:fast") {
        let mut picks=rank_auto(usable,req,needs);
        if matches!(req,""|"auto"){
            picks=selector.select_candidates(&picks,strategy,Some("auto"),now_ms).0;
        }
        if settings["fallback"]==false {picks.truncate(1);}
        return (picks,false);
    }

    let (picks, _) = selector.select_candidates(usable, strategy, Some(req), now_ms);
    (picks, false)
}

/// An HTTP 429 by itself says nothing about a particular exit's allowance.
pub(super) fn opencode_free_limit(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("freeusagelimit") || lower.contains("free usage limit reached")
}

/// A named account or model limit must never trigger a diagnostic request.
pub(super) fn unscoped_free_limit(status: u16, raw: &str) -> bool {
    if status != 429 || !opencode_free_limit(raw) {
        return false;
    }
    let doc = serde_json::from_str::<Value>(raw).unwrap_or_default();
    doc.get("scope").is_none() && doc.pointer("/error/scope").is_none()
}

/// Explicit address evidence can narrow an advertised provider wait.
pub(super) fn address_limit(kind: &str, status: u16, raw: &str) -> bool {
    if kind == "kilo" {
        return super::kilo_service::is_address_limit(status, raw);
    }
    if !matches!(kind, "free" | "opencode") || !matches!(status, 403 | 429) {
        return false;
    }
    let doc = serde_json::from_str::<Value>(raw).unwrap_or_default();
    let error = doc.get("error").filter(|v| v.is_object()).unwrap_or(&doc);
    let scope = error.get("scope").or_else(|| doc.get("scope")).and_then(Value::as_str);
    if let Some(scope) = scope {
        return matches!(scope, "ip" | "address" | "egress")
            && (opencode_free_limit(raw) || raw.to_ascii_lowercase().contains("ip_blocked"));
    }
    raw.trim().eq_ignore_ascii_case("ip_blocked")
        || ["code", "type", "error"].iter().any(|key| {
            error[*key].as_str().is_some_and(|s| s.eq_ignore_ascii_case("ip_blocked"))
        })
}

#[test]
fn refusal_evidence_is_provider_specific() {
    let scoped = r#"{"error":{"type":"FreeUsageLimitError","scope":"ip"}}"#;
    assert!(address_limit("free", 429, scoped));
    assert!(address_limit("free", 403, r#"{"error":{"code":"IP_BLOCKED"}}"#));
    assert!(!address_limit("free", 429, "Free usage limit reached"));
    assert!(!address_limit("free", 429, &scoped.replace("ip", "account")));
    assert!(!unscoped_free_limit(429, &scoped.replace("ip", "account")));
    assert!(unscoped_free_limit(429, "Free usage limit reached"));
    assert!(!address_limit("openai", 429, scoped));
    assert!(!address_limit("kilo", 429, scoped));
    assert!(address_limit("kilo", 429, "PROMOTION_MODEL_LIMIT_REACHED"));
}

pub fn is_exhausted_refusal(status: u16, raw: &str) -> bool {
    if status != 429 && status != 403 {
        return false;
    }
    unscoped_free_limit(status, raw) || address_limit("free",status,raw)
}

fn tool_name(t: &Value) -> &str {
    t.pointer("/function/name")
        .or_else(|| t.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Returns a copy of `chat` keeping only core coding tools plus any tool forced
/// or allowlisted by `tool_choice` / `function_call`, or `None` if nothing was trimmed.
pub fn core_only_chat(chat: &Value) -> Option<Value> {
    let tools = chat.get("tools")?.as_array()?;
    if tools.is_empty() {
        return None;
    }
    let mut required = HashSet::new();
    if let Some(forced) = chat
        .pointer("/tool_choice/function/name")
        .or_else(|| chat.pointer("/tool_choice/name"))
        .or_else(|| chat.pointer("/function_call/name"))
        .and_then(Value::as_str)
    {
        required.insert(forced.to_owned());
    }
    if chat.pointer("/tool_choice/type").and_then(Value::as_str) == Some("allowed_tools")
        && let Some(allowed) = chat
            .pointer("/tool_choice/allowed_tools/tools")
            .or_else(|| chat.pointer("/tool_choice/tools"))
            .and_then(Value::as_array)
    {
        for t in allowed {
            let n = tool_name(t);
            if !n.is_empty() {
                required.insert(n.to_owned());
            }
        }
    }
    let kept: Vec<Value> = tools
        .iter()
        .filter(|t| {
            let n = tool_name(t);
            CORE_TOOLS.contains(&n) || required.contains(n)
        })
        .cloned()
        .collect();
    if kept.len() == tools.len() || kept.is_empty() {
        return None;
    }
    let mut next = chat.clone();
    if let Some(obj) = next.as_object_mut() {
        obj.insert("tools".into(), Value::Array(kept));
    }
    Some(next)
}

fn norm_key(k: &str) -> String {
    k.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn key_synonyms(key: &str) -> &'static [&'static str] {
    match key {
        "filepath" => &[
            "path",
            "file",
            "filename",
            "targetfile",
            "absolutepath",
            "fullpath",
        ],
        "path" => &["filepath", "file", "dir", "directory", "folder"],
        "command" => &["cmd", "shellcommand", "script"],
        "content" => &["contents", "text", "filecontent"],
        "pattern" => &["glob", "regex", "query"],
        "url" => &["uri", "link"],
        "query" => &["q", "search", "searchquery"],
        "description" => &["desc"],
        _ => &[],
    }
}

fn type_fits(spec: Option<&Value>, v: &Value) -> bool {
    let Some(ty) = spec.and_then(|s| s.get("type")).and_then(Value::as_str) else {
        return true;
    };
    match ty {
        "string" => v.is_string(),
        "number" | "integer" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

/// Repairs unambiguous misnamed required tool arguments in a collected chat completion
/// using the client's `tools` schemas (matching `toolargs_policy.rs`).
pub fn repair_completion_tool_args(data: &mut Value, tools: Option<&Value>) {
    let Some(tool_list) = tools.and_then(Value::as_array) else {
        return;
    };
    let mut schemas: HashMap<&str, (&Map<String, Value>, Vec<&str>)> = HashMap::new();
    for t in tool_list {
        let f = t.get("function").unwrap_or(t);
        let Some(name) = f.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(props) = f.pointer("/parameters/properties").and_then(Value::as_object) else {
            continue;
        };
        let required: Vec<&str> = f
            .pointer("/parameters/required")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !required.is_empty() {
            schemas.insert(name, (props, required));
        }
    }
    if schemas.is_empty() {
        return;
    }
    let Some(choices) = data.get_mut("choices").and_then(Value::as_array_mut) else {
        return;
    };
    for ch in choices {
        let Some(calls) = ch
            .pointer_mut("/message/tool_calls")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for call in calls {
            let Some(name) = call.pointer("/function/name").and_then(Value::as_str) else {
                continue;
            };
            let Some((props, required)) = schemas.get(name) else {
                continue;
            };
            let Some(raw) = call.pointer("/function/arguments").and_then(Value::as_str) else {
                continue;
            };
            if let Some(fixed) = repair_single_args(props, required, raw)
                && let Some(fn_obj) = call.get_mut("function").and_then(Value::as_object_mut)
            {
                fn_obj.insert("arguments".into(), Value::String(fixed));
            }
        }
    }
}

fn repair_single_args(
    props: &Map<String, Value>,
    required: &[&str],
    raw: &str,
) -> Option<String> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let args = parsed.as_object()?;
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|r| !args.contains_key(*r))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let extra: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|k| !props.contains_key(*k))
        .collect();
    let mut rename_map: HashMap<&str, &str> = HashMap::new();
    let mut taken: HashSet<&str> = HashSet::new();
    for want in missing {
        let w = norm_key(want);
        let alts = key_synonyms(&w);
        let exact: Vec<&str> = extra
            .iter()
            .copied()
            .filter(|k| !taken.contains(*k) && norm_key(k) == w)
            .collect();
        let found: Vec<&str> = if !exact.is_empty() {
            exact
        } else {
            extra
                .iter()
                .copied()
                .filter(|k| !taken.contains(*k) && alts.contains(&norm_key(k).as_str()))
                .collect()
        };
        if found.len() == 1 && type_fits(props.get(want), &args[found[0]]) {
            taken.insert(found[0]);
            rename_map.insert(found[0], want);
        }
    }
    if rename_map.is_empty() {
        return None;
    }
    let mut out = Map::new();
    for (k, v) in args {
        let target = rename_map.get(k.as_str()).copied().unwrap_or(k.as_str());
        out.insert(target.to_owned(), v.clone());
    }
    serde_json::to_string(&Value::Object(out)).ok()
}

/// Returns true when an upstream HTTP refusal says the model rejects images.
pub fn refuses_images(status: u16, raw: &str) -> bool {
    if !matches!(status, 400 | 415 | 422) {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    (lower.contains("image") || lower.contains("vision") || lower.contains("multimodal"))
        && (lower.contains("not support")
            || lower.contains("unsupported")
            || lower.contains("does not accept")
            || lower.contains("cannot process")
            || lower.contains("not allowed"))
}

/// Replaces image parts in `chat.messages` with a short text note.
/// Returns `None` if no image parts were found.
pub fn without_images(chat: &Value) -> Option<Value> {
    let mut next = chat.clone();
    let msgs = next.get_mut("messages")?.as_array_mut()?;
    let mut replaced = 0usize;
    for msg in msgs {
        let Some(parts) = msg.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts {
            let is_img = matches!(
                part.get("type").and_then(Value::as_str),
                Some("image_url" | "input_image" | "image")
            );
            if is_img {
                *part = serde_json::json!({
                    "type": "text",
                    "text": "[Image omitted: this model does not accept images.]"
                });
                replaced += 1;
            }
        }
    }
    (replaced > 0).then_some(next)
}

/// Streaming SSE wrapper that buffers only tool-call argument fragments per
/// `(choice_index, tool_index)` and repairs unambiguous misnamed required
/// arguments right before `finish_reason` (matching `backend/toolargs.ts`).
pub fn wrap_stream_arg_repair(body: axum::body::Body, tools: Option<&Value>) -> axum::body::Body {
    let Some(tool_list) = tools.and_then(Value::as_array) else {
        return body;
    };
    let mut schemas: HashMap<String, (Map<String, Value>, Vec<String>)> = HashMap::new();
    for t in tool_list {
        let f = t.get("function").unwrap_or(t);
        let Some(name) = f.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(props) = f.pointer("/parameters/properties").and_then(Value::as_object) else {
            continue;
        };
        let required: Vec<String> = f
            .pointer("/parameters/required")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        if !required.is_empty() {
            schemas.insert(name.to_owned(), (props.clone(), required));
        }
    }
    if schemas.is_empty() {
        return body;
    }

    use axum::body::Bytes;
    use futures_util::StreamExt;
    use std::collections::BTreeMap;

    struct RepairState {
        source: axum::body::BodyDataStream,
        schemas: HashMap<String, (Map<String, Value>, Vec<String>)>,
        calls: BTreeMap<u64, BTreeMap<u64, (String, String)>>,
        meta: Map<String, Value>,
        scan: Vec<u8>,
        pending: Vec<u8>,
        done: bool,
    }
    fn flush_choice(st: &mut RepairState, choice: u64) {
        let Some(held) = st.calls.remove(&choice) else {
            return;
        };
        let mut tcs = Vec::new();
        for (idx, (name, raw)) in held {
            if raw.is_empty() {
                continue;
            }
            let final_args = st
                .schemas
                .get(&name)
                .and_then(|(props, req)| {
                    let req_refs: Vec<&str> = req.iter().map(String::as_str).collect();
                    repair_single_args(props, &req_refs, &raw)
                })
                .unwrap_or(raw);
            tcs.push(serde_json::json!({
                "index": idx,
                "function": { "arguments": final_args }
            }));
        }
        if !tcs.is_empty() {
            let mut chunk = st.meta.clone();
            chunk.insert(
                "choices".into(),
                serde_json::json!([{ "index": choice, "delta": { "tool_calls": tcs }, "finish_reason": null }]),
            );
            st.pending
                .extend_from_slice(format!("data: {}\n\n", Value::Object(chunk)).as_bytes());
        }
    }
    fn process_block(st: &mut RepairState, block: &str) {
        let data_lines: Vec<&str> = block
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim)
            .collect();
        if data_lines.len() != 1 {
            st.pending
                .extend_from_slice(format!("{block}\n\n").as_bytes());
            return;
        }
        let raw = data_lines[0];
        if raw == "[DONE]" {
            let keys: Vec<u64> = st.calls.keys().copied().collect();
            for k in keys {
                flush_choice(st, k);
            }
            st.pending.extend_from_slice(b"data: [DONE]\n\n");
            return;
        }
        let Ok(mut d) = serde_json::from_str::<Value>(raw) else {
            st.pending
                .extend_from_slice(format!("{block}\n\n").as_bytes());
            return;
        };
        if !d.get("choices").is_some_and(Value::is_array) {
            st.pending
                .extend_from_slice(format!("{block}\n\n").as_bytes());
            return;
        }
        for k in ["id", "object", "created", "model"] {
            if let Some(v) = d.get(k).cloned() {
                st.meta.insert(k.to_owned(), v);
            }
        }
        let Some(choices) = d.get_mut("choices").and_then(Value::as_array_mut) else {
            return;
        };
        let mut changed = false;
        let mut finishing = Vec::new();
        for ch in choices.iter_mut() {
            let ci = ch.get("index").and_then(Value::as_u64).unwrap_or(0);
            if let Some(tcs) = ch.pointer_mut("/delta/tool_calls").and_then(Value::as_array_mut) {
                let held = st.calls.entry(ci).or_default();
                let mut kept = Vec::new();
                for tc in tcs.drain(..) {
                    let ti = tc
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or(held.len() as u64);
                    let entry = held.entry(ti).or_default();
                    if let Some(n) = tc.pointer("/function/name").and_then(Value::as_str) {
                        entry.0.push_str(n);
                    }
                    let mut had_args = false;
                    if let Some(a) = tc.pointer("/function/arguments") {
                        match a {
                            Value::String(s) => {
                                entry.1.push_str(s);
                                had_args = true;
                            }
                            v if v.is_object() => {
                                entry.1.push_str(&v.to_string());
                                had_args = true;
                            }
                            _ => {}
                        }
                    }
                    if had_args {
                        changed = true;
                        let mut stripped = tc.clone();
                        if let Some(f) = stripped.get_mut("function").and_then(Value::as_object_mut)
                        {
                            f.remove("arguments");
                        }
                        let keep_start = stripped.get("id").is_some()
                            || stripped.get("type").is_some()
                            || stripped.pointer("/function/name").is_some();
                        if keep_start {
                            kept.push(stripped);
                        }
                    } else {
                        kept.push(tc);
                    }
                }
                if kept.is_empty() {
                    if let Some(delta) = ch.get_mut("delta").and_then(Value::as_object_mut) {
                        delta.remove("tool_calls");
                    }
                } else {
                    *tcs = kept;
                }
            }
            if ch.get("finish_reason").is_some_and(Value::is_string) {
                finishing.push(ci);
            }
        }
        let ending: Vec<u64> = finishing
            .into_iter()
            .filter(|ci| st.calls.contains_key(ci))
            .collect();
        if !ending.is_empty() {
            let mut reasons = Vec::new();
            if let Some(choices) = d.get_mut("choices").and_then(Value::as_array_mut) {
                for ch in choices {
                    let ci = ch.get("index").and_then(Value::as_u64).unwrap_or(0);
                    if ending.contains(&ci) {
                        reasons.push((ci, ch["finish_reason"].clone()));
                        ch["finish_reason"] = Value::Null;
                    }
                }
            }
            let usage = d.as_object_mut().and_then(|o| o.remove("usage"));
            st.pending
                .extend_from_slice(format!("data: {d}\n\n").as_bytes());
            for ci in &ending {
                flush_choice(st, *ci);
            }
            let mut tail = st.meta.clone();
            tail.insert(
                "choices".into(),
                Value::Array(
                    reasons
                        .into_iter()
                        .map(|(ci, r)| {
                            serde_json::json!({ "index": ci, "delta": {}, "finish_reason": r })
                        })
                        .collect(),
                ),
            );
            if let Some(u) = usage {
                tail.insert("usage".into(), u);
            }
            st.pending
                .extend_from_slice(format!("data: {}\n\n", Value::Object(tail)).as_bytes());
            return;
        }
        if changed {
            st.pending
                .extend_from_slice(format!("data: {d}\n\n").as_bytes());
        } else {
            st.pending
                .extend_from_slice(format!("{block}\n\n").as_bytes());
        }
    }

    let state = RepairState {
        source: body.into_data_stream(),
        schemas,
        calls: BTreeMap::new(),
        meta: Map::new(),
        scan: Vec::new(),
        pending: Vec::new(),
        done: false,
    };
    let stream = futures_util::stream::unfold(state, |mut st| async move {
        loop {
            if !st.pending.is_empty() {
                return Some((
                    Ok::<_, std::io::Error>(Bytes::from(std::mem::take(&mut st.pending))),
                    st,
                ));
            }
            if st.done {
                return None;
            }
            match st.source.next().await {
                Some(Ok(chunk)) => {
                    // HTTP chunks may split either a CRLF or a UTF-8 code point.
                    // Decode only complete events and never rescan the prior prefix.
                    for &byte in chunk.iter() {
                        if byte == b'\n' && st.scan.last() == Some(&b'\r') {
                            st.scan.pop();
                        }
                        if byte == b'\n' && st.scan.last() == Some(&b'\n') {
                            let mut block = std::mem::take(&mut st.scan);
                            block.pop();
                            if !block.is_empty() {
                                process_block(&mut st, &String::from_utf8_lossy(&block));
                            }
                            if block.capacity() <= 65536 {
                                block.clear();
                                st.scan = block;
                            }
                        } else {
                            st.scan.push(byte);
                        }
                    }
                }
                Some(Err(e)) => {
                    st.done = true;
                    return Some((Err(std::io::Error::other(e)), st));
                }
                None => {
                    st.done = true;
                    let rem = std::mem::take(&mut st.scan);
                    let rem = String::from_utf8_lossy(&rem);
                    if !rem.trim().is_empty() {
                        process_block(&mut st, rem.trim_end_matches('\n'));
                    }
                    let keys: Vec<u64> = st.calls.keys().copied().collect();
                    for k in keys {
                        flush_choice(&mut st, k);
                    }
                }
            }
        }
    });
    axum::body::Body::from_stream(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::ModelState;
    use serde_json::json;

    fn mk(id: &str, tools: bool, reasoning: bool, latency: u64, priority: i64) -> ModelRecord {
        ModelRecord {
            id: id.into(),
            provider_id: "p1".into(),
            upstream_id: id.into(),
            name: id.into(),
            state: ModelState::Available,
            tools,
            reasoning,
            latency,
            priority,
            ..ModelRecord::default()
        }
    }

    #[test]
    fn expands_chains_filters_needs_trims_tools_and_repairs_args() {
        let sel = RouteSelector::default();
        let usable = vec![
            mk("slow-tools", true, true, 900, 10),
            mk("fast-no-tools", false, false, 100, 5),
            mk("fast-tools", true, false, 200, 20),
        ];
        let settings = json!({
            "chains": [
                { "name": "coding", "enabled": true, "models": ["auto:fast", "slow-tools"] }
            ]
        });
        let needs = Needs {
            tools: true,
            images: false,
            tokens: 0,
        };
        let (picks, is_chain) = expand_candidates(
            &settings,
            &usable,
            Some("coding"),
            needs,
            Strategy::Single,
            &sel,
            1000.0,
        );
        assert!(is_chain);
        assert_eq!(picks[0].id, "fast-tools");
        assert_eq!(picks[1].id, "slow-tools");

        let chat = json!({
            "tools": [
                { "type": "function", "function": { "name": "read" } },
                { "type": "function", "function": { "name": "custom_noisy_tool" } }
            ]
        });
        let trimmed = core_only_chat(&chat).unwrap();
        assert_eq!(trimmed["tools"].as_array().unwrap().len(), 1);
        assert_eq!(trimmed["tools"][0]["function"]["name"], "read");

        let mut comp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": { "name": "read", "arguments": "{\"path\":\"src/lib.rs\"}" }
                    }]
                }
            }]
        });
        let tools_schema = json!([{
            "type": "function",
            "function": {
                "name": "read",
                "parameters": {
                    "type": "object",
                    "properties": { "filePath": { "type": "string" } },
                    "required": ["filePath"]
                }
            }
        }]);
        repair_completion_tool_args(&mut comp, Some(&tools_schema));
        assert_eq!(
            comp["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"filePath\":\"src/lib.rs\"}"
        );

        assert!(refuses_images(400, "Model does not support image input"));
        let img_chat = json!({
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "describe" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA==" } }
                ]
            }]
        });
        let stripped = without_images(&img_chat).unwrap();
        assert_eq!(stripped["messages"][0]["content"][1]["type"], "text");
    }

    #[tokio::test]
    async fn repairs_streaming_sse_tool_call_arguments_before_finish() {
        let sse = concat!(
            "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let tools_schema = json!([{
            "type": "function",
            "function": {
                "name": "read",
                "parameters": {
                    "type": "object",
                    "properties": { "filePath": { "type": "string" } },
                    "required": ["filePath"]
                }
            }
        }]);
        let body = wrap_stream_arg_repair(axum::body::Body::from(sse), Some(&tools_schema));
        let out = String::from_utf8(
            axum::body::to_bytes(body, 64 * 1024).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(out.contains("filePath"));
        assert!(!out.contains("\\\"path\\\""));
        assert!(out.contains("\"finish_reason\":\"tool_calls\""));
        assert!(out.contains("[DONE]"));
    }
}

#[cfg(test)]
#[path = "tool_repair_tests.rs"]
mod tool_repair_tests;
