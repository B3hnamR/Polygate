use super::{Issue, Result};
use serde_json::{Value, json};

pub(super) fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(super) fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

pub(super) fn first<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if a.is_null() { b } else { a }
}

pub(super) fn copy(from: &Value, to: &mut Value, keys: &[&str]) {
    for &key in keys {
        if !from[key].is_null() {
            to[key] = from[key].clone();
        }
    }
}

pub(super) fn base(body: &Value, messages: Vec<Value>, responses: bool) -> Result<Value> {
    let mut chat = json!({"model":body["model"]});
    chat["messages"] = Value::Array(messages);
    copy(body, &mut chat, &["temperature", "top_p"]);
    let (source, target) = if responses {
        ("max_output_tokens", "max_completion_tokens")
    } else {
        ("max_tokens", "max_tokens")
    };
    let raw = first(&body[source], &body["max_tokens"]);
    if !raw.is_null() {
        let n = match raw {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => return Err(Issue::Compatibility),
        };
        let Some(n) = n else {
            return Err(Issue::Compatibility);
        };
        if !n.is_finite() || n <= 0. || n.fract() != 0. {
            return Err(Issue::Invalid(format!(
                "{source} must be a positive integer"
            )));
        }
        if n > 9_007_199_254_740_991.0 {
            return Err(Issue::Compatibility);
        }
        chat[target] = json!(n as u64);
    }
    let mut tools = vec![];
    for t in array(&body["tools"]) {
        let name = if responses {
            first(&t["name"], &t["function"]["name"])
        } else {
            &t["name"]
        };
        let Some(name) = nonempty(name) else {
            continue;
        };
        if responses && t["type"] == "function" && t["function"].is_object() {
            tools.push(t.clone());
            continue;
        }
        let params = &t[if responses {
            "parameters"
        } else {
            "input_schema"
        }];
        let mut function = json!({"name":name});
        if let Some(desc) = nonempty(&t["description"]) {
            function["description"] = json!(desc);
        }
        function["parameters"] = if params.is_null() {
            json!({"type":"object","properties":{}})
        } else {
            params.clone()
        };
        tools.push(json!({"type":"function","function":function}));
    }
    if !tools.is_empty() {
        chat["tools"] = Value::Array(tools);
    }
    Ok(chat)
}

pub(super) fn call(id: &Value, name: &Value, args: &Value) -> Value {
    let args = match args {
        Value::String(s) => s.clone(),
        Value::Null => "{}".to_owned(),
        v => v.to_string(),
    };
    json!({"id":id.as_str().unwrap_or("call_0"),"type":"function",
        "function":{"name":name.as_str().unwrap_or("unknown"),"arguments":args}})
}
