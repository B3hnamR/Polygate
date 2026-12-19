use super::{annotate, messages, reasoning, system, tools};
use serde_json::{Value, json};

fn validate(chat: &Value) -> Result<(), String> {
    if !chat["n"].is_null() && chat["n"].as_f64() != Some(1.) {
        return Err("Only n=1 is supported.".into());
    }
    if !chat["logprobs"].is_null() && chat["logprobs"] != false {
        return Err("logprobs is not supported.".into());
    }
    if !chat["top_logprobs"].is_null() {
        return Err("top_logprobs is not supported.".into());
    }
    Ok(())
}

fn limit(source: &Value, cap: u64, native: bool) -> Result<u64, String> {
    let mut asked = &source["max_tokens"];
    if !native && asked.is_null() {
        asked = &source["max_completion_tokens"]
    }
    if asked.is_null() {
        return Ok(cap);
    }
    asked
        .as_f64()
        .filter(|n| *n > 0. && n.fract() == 0.)
        .map(|n| (n as u64).min(cap))
        .ok_or_else(|| "max_tokens must be a positive integer".into())
}

fn chat_fields(out: &mut Value, chat: &Value) -> Result<(), String> {
    if !chat["response_format"].is_null() {
        return Err("response_format is not supported by Z.ai's coding plan.".into());
    }
    for key in ["temperature", "top_p", "top_k", "metadata"] {
        if !chat[key].is_null() {
            out[key] = chat[key].clone()
        }
    }
    let stop = &chat["stop"];
    if !stop.is_null() {
        out["stop_sequences"] = if stop.is_string() {
            json!([stop])
        } else {
            stop.clone()
        };
    }
    Ok(())
}

pub(super) fn build(model: &str, input: &Value) -> Result<Value, String> {
    let cap = input["cap"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("Missing Z.ai output cap.")?;
    let harness = input["harness"] == true;
    let policy = &input["policy"];
    let native = input["native"] == true;
    let source = &input["source"];
    validate(if native { &input["checks"] } else { source })?;
    let mut out = if native {
        let mut fields = source
            .as_object()
            .ok_or("Expected a Messages request.")?
            .clone();
        fields.shift_remove("account");
        fields.shift_remove("account_id");
        fields.insert("model".into(), json!(model));
        Value::Object(fields)
    } else {
        let rows = source["messages"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let converted = messages::convert(rows)?;
        json!({"model":model,"messages":converted})
    };
    if native {
        reasoning::initial(&mut out, source, policy, true)?
    }
    tools::apply(&mut out, source, native)?;
    if !native {
        chat_fields(&mut out, source)?
    }
    out["max_tokens"] = json!(limit(source, cap, native)?);
    if !native {
        reasoning::initial(&mut out, source, policy, false)?
    }
    let blocks = system::bootstrap(&out["system"], harness)?;
    out["system"] = Value::Array(blocks);
    reasoning::history(&mut out, source, policy)?;
    system::guidance(&mut out, policy, harness);
    annotate::apply(&mut out, true)?;
    out["stream"] = json!(true);
    Ok(out)
}
