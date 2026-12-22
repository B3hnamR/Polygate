//! Stateless ABI with per-stream state returned to its caller. No global
//! stream handles to leak when a client cancels or the worker exits.
mod content;
mod usage;
use super::provider_bridge::{transform, truthy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, Serialize)]
struct State {
    id: String,
    #[serde(default)]
    tools: content::Tools,
    #[serde(default)]
    usage: usage::Usage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frame {
    state: State,
    model: String,
    created: u64,
    include_usage: bool,
    event: Value,
}

impl Frame {
    fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        let mut chunk = json!({"id":self.state.id,"object":"chat.completion.chunk","created":self.created,
            "model":self.model,"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        if self.include_usage {
            chunk["usage"] = Value::Null;
        }
        chunk
    }

    fn convert(mut self) -> Value {
        let e = &self.event;
        let kind = e["type"].as_str().unwrap_or("");
        if kind == "error" || (kind.is_empty() && truthy(&e["error"])) {
            let error = if truthy(&e["error"]) { &e["error"] } else { e };
            let code = [&error["code"], &error["type"]]
                .into_iter()
                .find(|v| truthy(v))
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_else(|| "api_error".into());
            let retryable = matches!(
                code.as_str(),
                "1305"
                    | "overloaded_error"
                    | "api_error"
                    | "server_error"
                    | "internal_server_error"
            );
            let message = error["message"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("the stream reported an error");
            return json!({"error":{"message":message,"code":code,"retryable":retryable}});
        }
        let chunk = match kind {
            "message_start" => {
                let message = &e["message"];
                if truthy(&message["id"]) {
                    let id = message["id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| message["id"].to_string());
                    self.state.id =
                        format!("chatcmpl-{}", id.strip_prefix("chatcmpl-").unwrap_or(&id));
                }
                self.state.usage.merge(&message["usage"]);
                Some(self.chunk(json!({"role":"assistant","content":""}), None))
            }
            "message_delta" => {
                self.state.usage.merge(&e["usage"]);
                e["delta"]["stop_reason"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|stop| {
                        let finish = match stop {
                            "max_tokens" => "length",
                            "tool_use" => "tool_calls",
                            "refusal" => "content_filter",
                            _ => "stop",
                        };
                        self.chunk(json!({}), Some(finish))
                    })
            }
            "message_stop" if self.include_usage => self.state.usage.counters().map(|usage| {
                json!({"id":self.state.id,"object":"chat.completion.chunk","created":self.created,
                    "model":self.model,"choices":[],"usage":usage})
            }),
            _ => {
                let delta = self.state.tools.content(e);
                delta.map(|d| self.chunk(d, None))
            }
        };
        json!({"state":self.state,"chunk":chunk})
    }
}

/// Stateful safe Rust wrapper over `Frame::convert` for in-process streaming.
#[allow(dead_code)]
pub(crate) struct MessagesStream {
    state: State,
    model: String,
    created: u64,
    include_usage: bool,
}

#[allow(dead_code)]
impl MessagesStream {
    pub fn new(model: impl Into<String>, created: u64, include_usage: bool) -> Self {
        Self {
            state: State {
                id: "chatcmpl-0".to_owned(),
                tools: content::Tools::default(),
                usage: usage::Usage::default(),
            },
            model: model.into(),
            created,
            include_usage,
        }
    }

    /// Feeds one decoded Anthropic Messages SSE JSON event.
    /// Returns `Ok(Some(openai_chunk))`, `Ok(None)`, or `Err(error_object)`.
    pub fn feed(&mut self, event: Value) -> Result<Option<Value>, Value> {
        let frame = Frame {
            state: State {
                id: std::mem::take(&mut self.state.id),
                tools: std::mem::take(&mut self.state.tools),
                usage: std::mem::take(&mut self.state.usage),
            },
            model: self.model.clone(),
            created: self.created,
            include_usage: self.include_usage,
            event,
        };
        let out = frame.convert();
        if out.get("error").is_some() {
            return Err(out);
        }
        if let Ok(next_state) = serde_json::from_value::<State>(out["state"].clone()) {
            self.state = next_state;
        }
        Ok(out
            .get("chunk")
            .filter(|v| !v.is_null())
            .cloned())
    }
}

fn normalize(input: &[u8]) -> Option<Vec<u8>> {
    let request = serde_json::from_slice::<Frame>(input).ok()?;
    serde_json::to_vec(&request.convert()).ok()
}

/// # Safety
/// Caller retains separate readable input and writable output buffers during
/// this call. No data is retained after the transformation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_messages_frame_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { transform(normalize, input, len, out, capacity) }
}

#[cfg(test)]
mod tests;
