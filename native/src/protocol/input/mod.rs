#[cfg(test)]
mod needs;
#[cfg(test)]
pub(crate) use needs::requirements;
mod anthropic;
mod parts;
mod responses;
mod shared;
use serde_json::{Value, json};

const EMPTY: &str = "A non-empty messages/input conversation is required";
const MODEL: &str = "model is required; use auto or a model from /v1/models";

pub(crate) enum Issue {
    Invalid(String),
    Unsupported,
    Compatibility,
}

impl From<&str> for Issue {
    fn from(message: &str) -> Self {
        Self::Invalid(message.to_owned())
    }
}

type Result<T> = std::result::Result<T, Issue>;

fn blank(s: &str) -> bool {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .is_empty()
}

pub(crate) fn normalize(kind: &str, body: Value) -> Result<Value> {
    if !body.is_object() {
        return Err("A JSON request object is required".into());
    }
    let mut chat = match kind {
        "chat" => body,
        "anthropic" => anthropic::convert(&body)?,
        "responses" => responses::convert(&body)?,
        "completions" => {
            let mut chat = body;
            let prompt = chat["prompt"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("prompt must be a non-empty string")?;
            chat["messages"] = json!([{"role":"user","content":prompt}]);
            chat
        }
        _ => return Err(Issue::Compatibility),
    };
    let messages = chat["messages"]
        .as_array()
        .filter(|m| !m.is_empty())
        .ok_or(EMPTY)?;
    if matches!(kind, "responses" | "anthropic") && messages.iter().all(|m| m["role"] == "system") {
        return Err(EMPTY.into());
    }
    if chat["model"].as_str().is_none_or(blank) {
        return Err(MODEL.into());
    }
    chat["stream"] = json!(true);
    chat["stream_options"] = json!({"include_usage":true});
    Ok(chat)
}
