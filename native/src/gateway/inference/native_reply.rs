//! Every native provider answer becomes one OpenAI chat SSE stream here. The
//! stream is checked for completeness, metered, and then relayed or collected
//! in the protocol the client asked for.
use super::metering::{Evidence, Pair};
use super::native_tool_guard::ToolGuard;
use crate::protocol::{Format, sse::Decoder};
use axum::body::{Body, BodyDataStream};
use futures_util::{StreamExt, stream::unfold};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

pub(super) const EXCEEDED: &str = "Upstream exceeded the reserved token allowance; the request was stopped. Increase the explicit output allowance or the key limit.";
const CUT_SHORT: &str = "Upstream stream ended before a terminal event";
const MAX_LINE: usize = 32 * 1024 * 1024;
const MAX_COLLECTED: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Usage {
    pub input: u64,
    pub output: u64,
}

/// How the answer ended. `Cancelled` means the client stopped reading first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Ending {
    Complete,
    Failed(String),
    Timeout,
    /// Stopped by the gateway: the answer outgrew what the key set aside.
    Exceeded,
    Cancelled,
}

pub(super) type OnEnd = Box<dyn FnOnce(Ending, Usage) + Send>;

/// Line-based observer: normalize SSE endings before a tool guard may
/// restore names. It holds partial lines so split UTF-8 survives framing.
pub(super) struct Observer {
    pub(super) on_text: Option<Box<TextSink>>,
    pub(super) on_reasoning: Option<Box<TextSink>>,
    public_model:Option<String>,
    endings: crate::protocol::sse::LineEndings,
    line: Vec<u8>,
    continued: Vec<u8>,
    guard: Option<ToolGuard>,
    asked: usize,
    finished: Vec<u64>,
    other_choice_seen: bool,
    done: bool,
    error: Option<String>,
    exceeded: bool,
    timed_out: bool,
    /// Estimated input, used when the provider does not report a final count.
    estimated: u64,
    characters: u64,
    reported: Usage,
    terminal: Option<Usage>,
    allowance: Option<u64>,
    on_end: Option<OnEnd>,
}

type TextSink = dyn FnMut(&str) + Send + Sync;

impl Observer {
    pub fn new(asked: usize, guard: Option<ToolGuard>) -> Self {
        Self {
            on_text: None,
            on_reasoning: None,
            public_model:None,
            endings: Default::default(),
            line: Vec::new(),
            continued: Vec::new(),
            guard,
            asked: asked.max(1),
            finished: Vec::new(),
            other_choice_seen: false,
            done: false,
            error: None,
            exceeded: false,
            timed_out: false,
            estimated: 0,
            characters: 0,
            reported: Usage::default(),
            terminal: None,
            allowance: None,
            on_end: None,
        }
    }

    /// Counts against an estimate, and stops at `allowance` when there is one.
    pub fn metered(mut self, estimated: u64, allowance: Option<u64>) -> Self {
        self.estimated = estimated;
        self.allowance = allowance;
        self
    }

    /// Reports the result once: when it is known, or when the answer is dropped.
    pub fn on_end(mut self, on_end: OnEnd) -> Self {
        self.on_end = Some(on_end);
        self
    }

    fn usage(&self) -> Usage {
        let pair = |u: Usage| Pair {
            input: u.input,
            output: u.output,
        };
        let used = Evidence {
            estimated: self.estimated,
            characters: self.characters,
            reported: pair(self.reported),
            terminal: self.terminal.filter(|_| self.complete()).map(pair),
            refused: None,
        }
        .usage();
        Usage {
            input: used.input,
            output: used.output,
        }
    }

    fn settle(&mut self) {
        let Some(on_end) = self.on_end.take() else {
            return;
        };
        let ending = match &self.error {
            Some(_) if self.exceeded => Ending::Exceeded,
            Some(_) if self.timed_out => Ending::Timeout,
            Some(message) => Ending::Failed(message.clone()),
            None if self.complete() => Ending::Complete,
            None => Ending::Cancelled,
        };
        on_end(ending, self.usage());
    }

    fn meter(&mut self, chunk: &Value) {
        let mut add = |text: &Value| {
            if text.is_string() {
                let quoted = text.to_string();
                self.characters += quoted.encode_utf16().count() as u64 - 2;
            }
        };
        for choice in chunk["choices"].as_array().into_iter().flatten() {
            let delta = &choice["delta"];
            for field in ["content", "reasoning_content", "reasoning"] {
                add(&delta[field]);
            }
            add(&delta["function_call"]["arguments"]);
            for call in delta["tool_calls"].as_array().into_iter().flatten() {
                add(&call["function"]["arguments"]);
            }
        }
        // A provider can resume a choice after reporting provisional totals.
        // Never bill later deltas against that earlier, smaller usage report.
        let ended = self.complete() && chunk["choices"].as_array().is_none_or(|choices| {
            choices.iter().all(|choice| choice["finish_reason"].is_string())
        });
        if !ended {
            self.terminal = None;
        }
        if chunk["usage"].is_object() {
            let count = |field: &str| {
                let n = chunk["usage"][field].as_f64()?;
                (0.0..=super::tokens::MAX_TOKENS as f64)
                    .contains(&n)
                    .then(|| n.ceil() as u64)
            };
            let (input, output) = (count("prompt_tokens"), count("completion_tokens"));
            self.reported.input = self.reported.input.max(input.unwrap_or(0));
            self.reported.output = self.reported.output.max(output.unwrap_or(0));
            self.terminal = match (input, output) {
                (Some(input), Some(output)) if ended => Some(Usage { input, output }),
                _ => None,
            };
        }
    }

    fn over_allowance(&self) -> bool {
        self.allowance.is_some_and(|most| {
            let input = self.estimated.max(self.reported.input);
            let output = self.characters.div_ceil(4).max(self.reported.output);
            input.saturating_add(output) > most
        })
    }

    fn stopped(&self) -> bool {
        self.done || self.error.is_some()
    }

    fn complete(&self) -> bool {
        self.error.is_none() && (self.done || self.finished.len() >= self.asked)
    }

    pub fn fail(&mut self, message: &str, out: &mut Vec<u8>) {
        if self.stopped() {
            return;
        }
        self.error = Some(message.to_owned());
        let (kind, code) = if self.exceeded {
            ("insufficient_quota", 429)
        } else if self.timed_out {
            ("timeout", 504)
        } else {
            ("upstream_error", 502)
        };
        let frame = json!({"error":{"message":message,"type":kind,"code":code}});
        // A blank line first closes any event the upstream left unfinished.
        out.extend_from_slice(format!("\n\ndata: {frame}\n\n").as_bytes());
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        let bytes = self.endings.normalize(bytes);
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.stopped() {
                break;
            }
            if self.continued.len() + self.line.len() + part.len() > MAX_LINE {
                self.fail("Upstream sent an oversized stream event", &mut out);
                break;
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.consume(&mut out);
            }
        }
        out
    }

    pub fn end(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.stopped() && !self.line.is_empty() {
            self.line.extend_from_slice(b"\n\n");
            self.consume(&mut out);
        }
        if !self.stopped() && !self.continued.is_empty() {
            self.finish_continued(&mut out);
        }
        if !self.complete() {
            self.fail(CUT_SHORT, &mut out);
        } else if !self.stopped() {
            // All requested choices finished without an explicit terminator.
            self.line.extend_from_slice(b"data: [DONE]\n");
            self.consume(&mut out);
        }
        out
    }

    fn consume(&mut self, out: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        // Keep the low-latency path for complete single-line events. An
        // incomplete JSON value belongs to the event until its blank line.
        if !self.continued.is_empty() {
            if let Some(data) = line.strip_prefix(b"data:") {
                self.continued.push(b'\n');
                self.continued.extend_from_slice(data.trim_ascii());
            } else if line == b"\n" {
                self.finish_continued(out);
            } else {
                out.extend_from_slice(&line);
            }
            return;
        }
        let Some(data) = line.strip_prefix(b"data:").map(<[u8]>::trim_ascii) else {
            out.extend_from_slice(&line);
            return;
        };
        if data == b"[DONE]" {
            // Some SSE providers ignore n and explicitly end a single answer.
            // Never forgive a second choice that started but did not finish.
            let ignored_n = !self.other_choice_seen && self.finished.as_slice() == [0];
            if self.asked > 1 && self.finished.len() < self.asked && !ignored_n {
                return self.fail(CUT_SHORT, out);
            }
            if let Some(guard) = &mut self.guard {
                match guard.finish() {
                    Ok(Some(chunk)) => {
                        out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
                    }
                    Ok(None) => {}
                    Err(message) => return self.fail(message, out),
                }
            }
            self.done = true;
            out.extend_from_slice(b"data: [DONE]\n\n");
            return;
        }
        let parsed = serde_json::from_slice::<Value>(data);
        if !data.is_empty() && parsed.as_ref().is_err_and(|e| e.is_eof()) {
            self.continued.extend_from_slice(data);
            return;
        }
        let Ok(chunk) = parsed else {
            if self.guard.is_some() && !data.is_empty() {
                return self.fail("Upstream sent malformed SSE data", out);
            }
            out.extend_from_slice(&line);
            return;
        };
        self.emit_chunk(chunk, Some(&line), out);
    }

    fn finish_continued(&mut self, out: &mut Vec<u8>) {
        let data = std::mem::take(&mut self.continued);
        match serde_json::from_slice(&data) {
            Ok(chunk) => self.emit_chunk(chunk, None, out),
            Err(_) => self.fail("Upstream sent malformed SSE data", out),
        }
    }

    fn emit_chunk(&mut self, mut chunk: Value, line: Option<&[u8]>, out: &mut Vec<u8>) {
        let rewrite=self.public_model.is_some() && chunk["model"].is_string() && chunk["error"].is_null();
        if rewrite {chunk["model"]=json!(self.public_model);}
        if !chunk["error"].is_null() {
            let error = &chunk["error"];
            self.error = Some(
                error["message"]
                    .as_str()
                    .or_else(|| error.as_str())
                    .unwrap_or("Upstream stream error")
                    .to_owned(),
            );
            out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
            return;
        }
        for choice in chunk["choices"].as_array().into_iter().flatten() {
            let index = choice["index"].as_u64().unwrap_or(0);
            self.other_choice_seen |= index != 0;
            if choice["finish_reason"].is_string() && index < self.asked as u64 && !self.finished.contains(&index) {
                self.finished.push(index);
            }
        }
        self.meter(&chunk);
        if self.over_allowance() {
            self.exceeded = true;
            return self.fail(EXCEEDED, out);
        }
        let decision = self.guard.as_mut().map(|g| g.feed(&mut chunk));
        if matches!(decision, None | Some(Ok(true))) {
            if let Some(sink) = &mut self.on_reasoning
                && let Some(reasoning) = chunk
                    .pointer("/choices/0/delta/reasoning_content")
                    .or_else(|| chunk.pointer("/choices/0/delta/reasoning"))
                    .and_then(Value::as_str)
                && !reasoning.is_empty()
            {
                sink(reasoning);
            }
            if let Some(sink) = &mut self.on_text
                && let Some(text) = chunk.pointer("/choices/0/delta/content").and_then(Value::as_str)
                && !text.is_empty()
            {
                sink(text);
            }
        }
        match decision {
            None if rewrite && line.is_some() => {
                out.extend_from_slice(format!("data: {chunk}\n").as_bytes())
            }
            None => match line {
                Some(raw) => out.extend_from_slice(raw),
                None => out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes()),
            },
            Some(Ok(true)) => out.extend_from_slice(format!("data: {chunk}\n\n").as_bytes()),
            Some(Ok(false)) => {}
            Some(Err(message)) => self.fail(message, out),
        }
    }
}

struct Relay {
    source: BodyDataStream,
    observer: Observer,
    encoder: Option<Decoder>,
    model: String,
    idle: Duration,
    ended: bool,
}

impl Relay {
    async fn next(&mut self) -> Option<Vec<u8>> {
        if let Some(encoder) = &mut self.encoder {
            // Opens the client's envelope before the first upstream byte.
            let opening = encoder.push(&self.model, &[], false);
            if !opening.is_empty() {
                return Some(opening);
            }
        }
        while !self.ended {
            let chat = match tokio::time::timeout(self.idle, self.source.next()).await {
                Ok(Some(Ok(bytes))) => self.observer.push(&bytes),
                Ok(None) => {
                    self.ended = true;
                    self.observer.end()
                }
                failure => {
                    self.ended = true;
                    let message = if failure.is_err() {
                        "Upstream stopped responding"
                    } else {
                        CUT_SHORT
                    };
                    let mut out = Vec::new();
                    // A finish_reason permits clean EOF, but a broken body may
                    // have lost the final usage frame. Settle conservatively.
                    self.observer.timed_out = failure.is_err();
                    self.observer.fail(message, &mut out);
                    out
                }
            };
            // Nothing after [DONE] or an error belongs to the answer.
            self.ended |= self.observer.stopped();
            let out = match &mut self.encoder {
                Some(encoder) => encoder.push(&self.model, &chat, self.ended),
                None if self.observer.error.is_some() => {
                    let mut out = chat;
                    out.extend_from_slice(b"data: [DONE]\n\n");
                    out
                }
                None => chat,
            };
            if self.ended {
                // The downstream may hold its final frame without ever polling EOF.
                // Release the provider connection before handing over that frame.
                self.source = Body::empty().into_data_stream();
                self.observer.settle();
            }
            if !out.is_empty() {
                return Some(out);
            }
        }
        None
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.settle();
    }
}

/// Streams a chat SSE body to the client. `format` is `None` for chat clients.
/// The upstream is polled only as the client reads, and dropped with it.
pub(super) fn relay(
    chat: Body,
    observer: Observer,
    format: Option<Format>,
    model: &str,
    idle: Duration,
    on_end: OnEnd,
) -> Body {
    let mut observer=observer;
    if format.is_none(){observer.public_model=Some(model.into());}
    let relay = Relay {
        source: chat.into_data_stream(),
        observer: observer.on_end(on_end),
        encoder: format.map(Decoder::new),
        model: model.to_owned(),
        idle,
        ended: false,
    };
    Body::from_stream(unfold(relay, |mut relay| async move {
        let out = relay.next().await?;
        Some((Ok::<_, std::io::Error>(out), relay))
    }))
}

/// Reads the whole chat SSE body and reassembles one `chat.completion`.
pub(super) async fn collect(
    chat: Body,
    observer: Observer,
    idle: Duration,
) -> (Result<Value, String>, Usage) {
    let (result, usage, _) = collect_with_deadline(chat, observer, idle).await;
    (result, usage)
}

// Keep timeout evidence separate from messages supplied by the upstream.
pub(super) async fn collect_with_deadline(
    chat: Body,
    mut observer: Observer,
    idle: Duration,
) -> (Result<Value, String>, Usage, bool) {
    let mut source = chat.into_data_stream();
    let mut sse = Vec::new();
    while !observer.stopped() {
        match tokio::time::timeout(idle, source.next()).await {
            Ok(Some(Ok(bytes))) => sse.extend(observer.push(&bytes)),
            Ok(None) => break,
            Ok(Some(Err(_))) => observer.fail(CUT_SHORT, &mut Vec::new()),
            Err(_) => {
                observer.timed_out = true;
                observer.fail("Upstream stopped responding", &mut Vec::new());
            }
        }
        if sse.len() > MAX_COLLECTED {
            observer.fail("Upstream answer is too large", &mut Vec::new());
        }
    }
    sse.extend(observer.end());
    observer.settle();
    let reply = match &observer.error {
        Some(message) => Err(message.clone()),
        None => Ok(assemble(&sse, observer.done)),
    };
    (reply, observer.usage(), observer.timed_out)
}

#[derive(Default)]
struct Choice {
    content: String,
    reasoning: String,
    calls: BTreeMap<u64, Value>,
    finish: Option<String>,
}

fn append(target: &mut Value, part: &Value) {
    if let Some(part) = part.as_str() {
        *target = json!(format!("{}{part}", target.as_str().unwrap_or_default()));
    }
}

fn assemble(sse: &[u8], done: bool) -> Value {
    let mut out = json!({"id":"","object":"chat.completion","created":0,"model":""});
    let mut choices = BTreeMap::from([(0, Choice::default())]);
    for line in sse.split(|b| *b == b'\n') {
        let Some(chunk) = line
            .strip_prefix(b"data:")
            .and_then(|data| serde_json::from_slice::<Value>(data).ok())
        else {
            continue;
        };
        for key in ["id", "created", "model", "usage"] {
            if !chunk[key].is_null() {
                out[key] = chunk[key].clone();
            }
        }
        for item in chunk["choices"].as_array().into_iter().flatten() {
            let choice: &mut Choice = choices
                .entry(item["index"].as_u64().unwrap_or(0))
                .or_default();
            let delta = &item["delta"];
            choice
                .content
                .push_str(delta["content"].as_str().unwrap_or_default());
            let reasoning = [&delta["reasoning_content"], &delta["reasoning"]]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|s| !s.is_empty());
            choice.reasoning.push_str(reasoning.unwrap_or_default());
            for part in delta["tool_calls"].as_array().into_iter().flatten() {
                let index = part["index"].as_u64().unwrap_or(0);
                let call = choice.calls.entry(index).or_insert_with(|| {
                    json!({"id":format!("call_{index}"),"type":"function",
                        "function":{"name":"","arguments":""}})
                });
                if part["id"].as_str().is_some_and(|id| !id.is_empty()) {
                    call["id"] = part["id"].clone();
                }
                append(&mut call["function"]["name"], &part["function"]["name"]);
                append(
                    &mut call["function"]["arguments"],
                    &part["function"]["arguments"],
                );
            }
            if let Some(reason) = item["finish_reason"].as_str() {
                choice.finish = Some(reason.to_owned());
            }
        }
    }
    if out["id"].as_str().is_none_or(str::is_empty) {
        out["id"] = json!(format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()));
    }
    let list = choices.into_iter().map(|(index, choice)| {
        let mut message = json!({"role":"assistant","content":choice.content});
        if !choice.reasoning.is_empty() {
            message["reasoning_content"] = json!(choice.reasoning);
        }
        // Only a properly ended stream may supply a missing finish reason.
        let mut finish = choice.finish.or(done.then(|| "stop".to_owned()));
        if !choice.calls.is_empty() {
            message["tool_calls"] = choice.calls.into_values().collect();
            if finish.as_deref() == Some("stop") {
                finish = Some("tool_calls".to_owned());
            }
        }
        json!({"index":index,"message":message,"finish_reason":finish})
    });
    out["choices"] = list.collect();
    out
}

/// A provider may answer a streamed request with plain JSON. This is the
/// equivalent stream, so both shapes share one path afterwards.
pub(super) fn json_as_stream(raw: &str) -> Result<String, String> {
    let data: Value = serde_json::from_str(raw)
        .map_err(|_| "Upstream answered with JSON that is not a chat completion".to_owned())?;
    if !data["error"].is_null() {
        let error = &data["error"];
        return Err(error["message"]
            .as_str()
            .or_else(|| error.as_str())
            .unwrap_or("Upstream error")
            .to_owned());
    }
    let choices = data["choices"]
        .as_array()
        .filter(|c| !c.is_empty())
        .ok_or("Upstream answered with JSON that is not a chat completion")?;
    let mut out = String::new();
    let mut frame = |choices: Value, usage: Option<&Value>| {
        let mut chunk = json!({"id":data["id"],"object":"chat.completion.chunk",
            "created":data["created"],"model":data["model"],"choices":choices});
        if let Some(usage) = usage {
            chunk["usage"] = usage.clone();
        }
        out.push_str(&format!("data: {chunk}\n\n"));
    };
    for choice in choices {
        let index = choice["index"].as_u64().unwrap_or(0);
        let message = &choice["message"];
        let mut delta = json!({"role":"assistant"});
        for key in ["content", "reasoning_content", "reasoning"] {
            if message[key].is_string() {
                delta[key] = message[key].clone();
            }
        }
        if let Some(calls) = message["tool_calls"].as_array() {
            delta["tool_calls"] = calls
                .iter()
                .enumerate()
                .map(|(i, call)| {
                    let args = match &call["function"]["arguments"] {
                        Value::Null => String::new(),
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    json!({"index":i,"id":call["id"],"type":"function",
                        "function":{"name":call["function"]["name"],"arguments":args}})
                })
                .collect();
        }
        frame(
            json!([{"index":index,"delta":delta,"finish_reason":null}]),
            None,
        );
        if choice["finish_reason"].is_string() {
            frame(
                json!([{"index":index,"delta":{},"finish_reason":choice["finish_reason"]}]),
                None,
            );
        }
    }
    if data["usage"].is_object() {
        frame(json!([]), Some(&data["usage"]));
    }
    // JSON has no upstream [DONE]. Observer::end validates the requested
    // count before emitting the downstream terminator.
    Ok(out)
}

// Only inspect small bodies of known length. Live streams must not be polled
// before the relay owns their cancellation, idle timer and backpressure.
pub(super) async fn check_buffered_reply(
    body: Body,
    timeout: Duration,
) -> Result<Body, (axum::http::StatusCode, &'static str)> {
    use axum::http::StatusCode;
    use axum::body::HttpBody;
    const MAX: usize = 64;
    if !matches!(body.size_hint().exact(), Some(n) if n <= MAX as u64) {
        return Ok(body);
    }
    let bytes = tokio::time::timeout(timeout, axum::body::to_bytes(body, MAX))
        .await
        .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "Upstream stopped responding"))?
        .map_err(|_| (StatusCode::BAD_GATEWAY, "Could not read the upstream reply"))?;
    let has_payload = bytes.split(|&b| b == b'\n' || b == b'\r').any(|line| {
        line.trim_ascii().strip_prefix(b"data:").is_some_and(|data| {
            let data = data.trim_ascii();
            !data.is_empty() && data != b"[DONE]"
        })
    });
    if !has_payload {
        return Err((StatusCode::BAD_GATEWAY, "Upstream stream ended without a response"));
    }
    Ok(Body::from(bytes))
}

#[cfg(test)]
#[path = "native_reply_tests.rs"]
mod tests;

#[tokio::test]
async fn chat_relay_reports_public_model_in_sse(){
 let input=Body::from("data: {\"model\":\"remote\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n");
 let out=relay(input,Observer::new(1,None),None,"p/model",Duration::from_secs(2),Box::new(|_,_|{}));
 let bytes=axum::body::to_bytes(out,4096).await.unwrap();
 let result=std::str::from_utf8(&bytes).unwrap();
 assert!(result.contains("p/model")&&!result.contains("remote"));
}

#[cfg(test)]
#[path = "framing_tests.rs"]
mod framing_tests;

#[cfg(test)]
#[path = "pressure_tests.rs"]
mod pressure_tests;
