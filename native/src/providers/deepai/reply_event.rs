use super::{State, Value, choice, json, truthy};

pub(super) fn apply<'a>(
    head: &Value,
    state: &mut State,
    data: &'a Value,
    chunks: &mut Vec<Value>,
) -> Option<(&'static str, &'a Value)> {
    let kind = data["type"].as_str().unwrap_or("");
    let delta = match kind {
        "response.output_text.delta" | "response.reasoning_summary_text.delta"
            if data["delta"].is_string() =>
        {
            let mut delta = json!({});
            delta[if kind == "response.output_text.delta" {
                "content"
            } else {
                "reasoning_content"
            }] = data["delta"].clone();
            state.role(delta, false)
        }
        "response.output_item.added" if data["item"]["type"] == "function_call" => {
            state.call(&data["item"], false)
        }
        "response.function_call_arguments.delta" if data["delta"].is_string() => {
            let index = state
                .tools
                .get(data["item_id"].as_str().unwrap_or_default())
                .copied()
                .unwrap_or_default();
            json!({"tool_calls":[{"index":index,"function":{"arguments":data["delta"]}}]})
        }
        "response.completed" | "response.incomplete" => {
            let reason = if kind == "response.incomplete" {
                "length"
            } else {
                "stop"
            };
            return Some((reason, &data["response"]["usage"]));
        }
        _ if matches!(kind, "response.failed" | "error") || truthy(&data["error"]) => {
            let error=[&data["response"]["error"],&data["error"]].into_iter().find(|e|truthy(e)).cloned()
                .unwrap_or_else(||json!({"message":data["message"].as_str().filter(|s|!s.is_empty()).unwrap_or("Upstream responses error")}));
            state.error = true;
            chunks.push(json!({"error":error}));
            return None;
        }
        _ => return None,
    };
    chunks.push(choice(head, delta, None));
    None
}
