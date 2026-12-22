//! The most output one attempt can produce, for keys with a token limit.
//! These are accounting estimates, not provider tokenizers.
use super::bounds::Bound;
use super::tokens::MAX_TOKENS;
use serde_json::Value;

const ZAI_MAX_OUTPUT: u64 = 128_000;

fn text_part(part: &Value) -> bool {
    match part["type"].as_str() {
        Some("text" | "input_text") => part["text"].is_string(),
        Some("thinking" | "redacted_thinking" | "tool_use") => true,
        Some("tool_result") => text_content(&part["content"]),
        _ => false,
    }
}

fn text_content(content: &Value) -> bool {
    match content {
        Value::Null | Value::String(_) => true,
        Value::Array(parts) => parts.iter().all(text_part),
        _ => false,
    }
}

fn positive(value: &Value, problem: &str) -> Result<Option<u64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_f64()
        .filter(|n| *n >= 1.0 && n.fract() == 0.0 && *n <= MAX_TOKENS as f64)
        .map(|n| Some(n as u64))
        .ok_or_else(|| problem.to_owned())
}

/// `ceiling` is the model's known output limit, or 0. `input` is the estimate.
pub(super) fn bound(
    kind: &str,
    model: (&str, &str),
    ceiling: u64,
    chat: &Value,
    input: u64,
) -> Result<Bound, String> {
    if matches!(kind, "free" | "opencode") {
        return Err("Token-limited API keys cannot use OpenCode Free while its bridge retries are not individually accounted. Use a bounded Chat Completions or Z.ai provider, or an unrestricted key.".into());
    }
    if !matches!(kind, "zai" | "deepai") && !chat["max_output_tokens"].is_null() {
        return Err("max_output_tokens is a Responses-only output field. For token-limited Chat Completions requests use max_completion_tokens or max_tokens instead.".into());
    }
    // Media grows after it leaves here, so its size cannot be bounded from the request.
    let modes = &chat["modalities"];
    let text_only = chat["audio"].is_null()
        && (modes.is_null()
            || modes
                .as_array()
                .is_some_and(|m| m.iter().all(|mode| mode == "text")))
        && chat["messages"].as_array().into_iter().flatten().all(|m| {
            m["audio"].is_null() && m["attachments"].is_null() && text_content(&m["content"])
        });
    if !text_only {
        return Err("Token-limited API keys currently support text-only input. Image, audio and file inputs need provider-specific token accounting; use a text request or an unrestricted key.".into());
    }
    let limit = |field: &str| {
        positive(
            &chat[field],
            &format!("{field} must be a positive integer for a token-limited API key"),
        )
    };
    let output = limit("max_output_tokens")?;
    let completion = limit("max_completion_tokens")?;
    let max = limit("max_tokens")?;
    let n = positive(
        &chat["n"],
        "n must be a positive integer for a token-limited API key",
    )?
    .unwrap_or(1);
    let few = "best_of must be an integer at least n for a token-limited API key";
    let best = positive(&chat["best_of"], few)?.unwrap_or(n);
    if best < n {
        return Err(few.into());
    }
    let ceiling = match kind {
        "zai" if model.1 == "GLM-5.4" => 131_072,
        "zai" => ZAI_MAX_OUTPUT,
        _ => ceiling,
    };
    let bound = Bound {
        kind: kind.to_owned(),
        input,
        ceiling,
        fixed: false,
        max,
        completion,
        output,
        n,
        best,
    };
    if bound.amount().is_none() {
        return Err(format!(
            "Cannot establish an output token bound for {} with this token-limited API key. Set max_completion_tokens/max_tokens, or use a provider/model with a known output ceiling.",
            model.0
        ));
    }
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn amount(kind: &str, ceiling: u64, chat: Value) -> Result<u64, String> {
        bound(kind, ("p/m", "m"), ceiling, &chat, 10).map(|b| b.amount().unwrap())
    }

    #[test]
    fn bounds_follow_the_request_and_refuse_what_cannot_be_counted() {
        let ask = |extra: Value| {
            let mut chat = json!({"messages":[{"role":"user","content":"hi"}]});
            chat.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            chat
        };
        assert_eq!(
            amount("openai", 0, ask(json!({"max_tokens":40,"n":2}))),
            Ok(90)
        );
        assert_eq!(amount("openai", 50, ask(json!({"max_tokens":400}))), Ok(60));
        assert_eq!(amount("zai", 0, ask(json!({}))), Ok(128_010));
        for (kind, chat) in [
            ("openai", ask(json!({}))),
            ("free", ask(json!({"max_tokens":5}))),
            ("openai", ask(json!({"max_tokens":0}))),
            ("openai", ask(json!({"max_tokens":"5"}))),
            ("openai", ask(json!({"max_tokens":5,"n":3,"best_of":2}))),
            ("other", ask(json!({"max_tokens":5}))),
            (
                "openai",
                json!({"max_tokens":5,"messages":[{"content":[{"type":"image_url"}]}]}),
            ),
        ] {
            assert!(amount(kind, 0, chat.clone()).is_err(), "{kind} {chat}");
        }
    }
}
