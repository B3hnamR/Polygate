//! Pure Freebuff cloud workspace validation, OpenAI bridge contract and event mapping.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::OnceLock;

const MAX_PROMPT_BYTES: usize = 65_536;
const COOKIE_PREFIX: &str = "__Secure-next-auth.session-token=";
const ALLOWED_OPENAI_KEYS: &[&str] = &["model", "messages", "stream", "workspace_id"];
const UNSUPPORTED_MSG: &str = "workspace bridge accepts one new user text message, not replayed history/system/tools; use /v1/agent/turns";
const PROMPT_ERR: &str = "prompt must contain 1..65536 bytes of text";

fn uuid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap()
    })
}

fn project_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{1,200}$").unwrap())
}

pub(super) fn has_secure_session_cookie(cookie: &str) -> bool {
    cookie.split(';').any(|part| {
        let trimmed = part.trim();
        trimmed.starts_with(COOKIE_PREFIX) && trimmed.len() > COOKIE_PREFIX.len()
    })
}

#[derive(Deserialize)]
pub(super) struct ConfigInput {
    enabled: bool,
    workspace_id: String,
    device_session_id: String,
    binding_id: String,
    instance_id: String,
    project_id: String,
    model: String,
    effort: String,
}

fn validate_config(input: &ConfigInput) -> Value {
    if !input.enabled {
        return json!({ "ok": true });
    }
    let uuid = uuid_re();
    for (name, value) in [
        ("workspaceId", input.workspace_id.as_str()),
        ("deviceSessionId", input.device_session_id.as_str()),
        ("bindingId", input.binding_id.as_str()),
        ("instanceId", input.instance_id.as_str()),
    ] {
        if !uuid.is_match(value.trim()) {
            return json!({ "ok": false, "error": format!("workspace.{name} must be a UUID") });
        }
    }
    if input.project_id.is_empty() || !project_id_re().is_match(&input.project_id) {
        return json!({
            "ok": false,
            "error": "workspace.projectId must be 1\u{2013}200 alphanumeric/-/_ characters",
        });
    }
    if input.model.trim().is_empty() || !matches!(input.effort.as_str(), "low" | "medium" | "high")
    {
        return json!({ "ok": false, "error": "workspace model/effort is invalid" });
    }
    json!({ "ok": true })
}

fn validate_prompt_value(prompt: &Value) -> Value {
    let Some(text) = prompt.as_str() else {
        return json!({ "ok": false, "error": PROMPT_ERR });
    };
    if text.trim().is_empty() || text.len() > MAX_PROMPT_BYTES {
        return json!({ "ok": false, "error": PROMPT_ERR });
    }
    json!({ "ok": true, "prompt": text })
}

fn extract_openai_prompt(
    body: &Value,
    workspace_id: &str,
    model: &str,
    allow_implicit_workspace_id: bool,
) -> Value {
    let Some(obj) = body.as_object() else {
        return json!({ "ok": false, "error": "request must be an object" });
    };
    for key in obj.keys() {
        if !ALLOWED_OPENAI_KEYS.contains(&key.as_str()) {
            return json!({
                "ok": false,
                "error": format!("unsupported workspace bridge option: {key}"),
            });
        }
    }
    let body_ws = obj.get("workspace_id");
    if (!allow_implicit_workspace_id || body_ws.is_some())
        && body_ws.and_then(Value::as_str) != Some(workspace_id)
    {
        return json!({
            "ok": false,
            "error": "workspace_id must match the configured persistent agent",
        });
    }
    if let Some(raw_model) = obj.get("model") {
        let model_str = match raw_model {
            Value::String(s) => s.clone(),
            Value::Null => "null".to_owned(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        let exact = raw_model.as_str() == Some(model);
        let bare = model_str
            .split_once('/')
            .map(|(_, rest)| rest)
            .unwrap_or("");
        if !exact && bare != model {
            return json!({
                "ok": false,
                "error": "model must match the configured workspace model",
            });
        }
    }
    if let Some(stream) = obj.get("stream")
        && !stream.is_boolean()
    {
        return json!({ "ok": false, "error": "stream must be boolean" });
    }
    let Some(messages) = obj.get("messages").and_then(Value::as_array) else {
        return json!({ "ok": false, "error": UNSUPPORTED_MSG });
    };
    if messages.len() != 1 {
        return json!({ "ok": false, "error": UNSUPPORTED_MSG });
    }
    let Some(msg) = messages[0].as_object() else {
        return json!({ "ok": false, "error": UNSUPPORTED_MSG });
    };
    if msg.get("role").and_then(Value::as_str) != Some("user")
        || msg.keys().any(|k| k != "role" && k != "content")
    {
        return json!({ "ok": false, "error": UNSUPPORTED_MSG });
    }
    validate_prompt_value(msg.get("content").unwrap_or(&Value::Null))
}

fn number_or_zero(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Number(n)) if n.as_f64().is_some_and(|v| v.is_finite() && v != 0.0) => {
            Value::Number(n.clone())
        }
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                json!(0)
            } else if let Ok(v) = trimmed.parse::<f64>() {
                if v.is_finite() && v != 0.0 {
                    if v.fract() == 0.0 && v >= i64::MIN as f64 && v <= i64::MAX as f64 {
                        json!(v as i64)
                    } else {
                        json!(v)
                    }
                } else {
                    json!(0)
                }
            } else {
                json!(0)
            }
        }
        Some(Value::Bool(true)) => json!(1),
        _ => json!(0),
    }
}

fn usage_to_openai(value: &Value) -> Value {
    let obj = value.as_object();
    json!({
        "prompt_tokens": number_or_zero(obj.and_then(|o| o.get("inputTokens"))),
        "completion_tokens": number_or_zero(obj.and_then(|o| o.get("outputTokens"))),
        "total_tokens": number_or_zero(obj.and_then(|o| o.get("totalTokens"))),
    })
}

fn event_to_openai_chunk(event: &Value, run_id: &str, model: &str, created: i64) -> Value {
    let Some(obj) = event.as_object() else {
        return Value::Null;
    };
    let id = format!("chatcmpl-{run_id}");
    match obj.get("type").and_then(Value::as_str) {
        Some("accepted") => json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{ "index": 0, "delta": { "role": "assistant" }, "finish_reason": null }],
        }),
        Some("text") => {
            let text = obj.get("text").cloned().unwrap_or(Value::Null);
            json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{ "index": 0, "delta": { "content": text }, "finish_reason": null }],
            })
        }
        Some("reasoning") => {
            let text = obj.get("text").cloned().unwrap_or(Value::Null);
            json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{ "index": 0, "delta": { "reasoning_content": text }, "finish_reason": null }],
            })
        }
        Some("completed") => {
            let usage = obj.get("usage").unwrap_or(&Value::Null);
            json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": usage_to_openai(usage),
            })
        }
        _ => Value::Null,
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Request {
    HasSessionCookie {
        cookie: String,
    },
    ValidateConfig(ConfigInput),
    ValidatePrompt {
        prompt: Value,
    },
    ExtractOpenaiPrompt {
        body: Value,
        workspace_id: String,
        model: String,
        allow_implicit_workspace_id: bool,
    },
    UsageToOpenai {
        usage: Value,
    },
    EventToOpenaiChunk {
        event: Value,
        run_id: String,
        model: String,
        created: i64,
    },
}

pub(super) fn run(request: Request) -> Value {
    match request {
        Request::HasSessionCookie { cookie } => {
            json!({ "ok": has_secure_session_cookie(&cookie) })
        }
        Request::ValidateConfig(input) => validate_config(&input),
        Request::ValidatePrompt { prompt } => validate_prompt_value(&prompt),
        Request::ExtractOpenaiPrompt {
            body,
            workspace_id,
            model,
            allow_implicit_workspace_id,
        } => extract_openai_prompt(&body, &workspace_id, &model, allow_implicit_workspace_id),
        Request::UsageToOpenai { usage } => usage_to_openai(&usage),
        Request::EventToOpenaiChunk {
            event,
            run_id,
            model,
            created,
        } => event_to_openai_chunk(&event, &run_id, &model, created),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "11111111-2222-3333-4444-555555555555";

    #[test]
    fn validates_cookie_config_and_openai_prompt_contract() {
        assert!(has_secure_session_cookie(
            "a=1; __Secure-next-auth.session-token=tok"
        ));
        assert!(!has_secure_session_cookie(
            "__Secure-next-auth.session-token="
        ));
        let cfg = |ws: &str, eff: &str| ConfigInput {
            enabled: true,
            workspace_id: ws.to_owned(),
            device_session_id: UUID.to_owned(),
            binding_id: UUID.to_owned(),
            instance_id: UUID.to_owned(),
            project_id: "proj_1".to_owned(),
            model: "gpt-5".to_owned(),
            effort: eff.to_owned(),
        };
        assert_eq!(validate_config(&cfg(UUID, "medium")), json!({ "ok": true }));
        assert_eq!(validate_config(&cfg("bad", "medium"))["ok"], false);
        assert_eq!(validate_config(&cfg(UUID, "ultra"))["ok"], false);
        assert_eq!(
            extract_openai_prompt(
                &json!({
                    "workspace_id": UUID,
                    "model": "freebuff/gpt-5",
                    "stream": true,
                    "messages": [{ "role": "user", "content": "hi" }]
                }),
                UUID,
                "gpt-5",
                false
            ),
            json!({ "ok": true, "prompt": "hi" })
        );
        assert_eq!(
            extract_openai_prompt(
                &json!({ "messages": [{ "role": "user", "content": "hi" }], "temperature": 0.1 }),
                UUID,
                "gpt-5",
                true
            )["error"],
            "unsupported workspace bridge option: temperature"
        );
        assert_eq!(
            event_to_openai_chunk(
                &json!({ "type": "completed", "usage": { "inputTokens": 3, "outputTokens": "4", "totalTokens": 7 } }),
                "r1",
                "gpt-5",
                42
            ),
            json!({
                "id": "chatcmpl-r1",
                "object": "chat.completion.chunk",
                "created": 42,
                "model": "gpt-5",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7 }
            })
        );
    }
}
