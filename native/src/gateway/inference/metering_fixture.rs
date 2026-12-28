use super::*;
use futures_util::{StreamExt, stream};

pub(super) fn reply(scenario: &str) -> Response {
    let mut first = json!({"choices":[{"index":0,"delta":{"content":"x".repeat(400)}}]});
    let mut last = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
    let tiny = json!({"prompt_tokens":1,"completion_tokens":1});
    match scenario {
        "metadata" => {
            first["id"] = json!("metadata".repeat(200));
            first["choices"][0]["delta"] = json!({"content":"text","reasoning_content":"reasoning","tool_calls":[{"index":0,"function":{"arguments":"{\"x\":1}"}}]});
            last["choices"][0]["finish_reason"] = json!("tool_calls");
        }
        "zero" => last["usage"] = json!({"prompt_tokens":0,"completion_tokens":0}),
        "early" => first["usage"] = tiny,
        "partial" => last["usage"] = json!({"prompt_tokens":1}),
        "final" => last["usage"] = json!({"prompt_tokens":2,"completion_tokens":3}),
        "incomplete" => {
            first["usage"] = json!({"prompt_tokens":500,"completion_tokens":300});
            return (
                [(header::CONTENT_TYPE, "text/event-stream")],
                format!("data: {first}\n\n"),
            )
                .into_response();
        }
        "one-of-two" => last["usage"] = tiny,
        "cancel" | "cancel-early" => {
            if scenario == "cancel-early" {
                first["usage"] = tiny;
            }
            let body = stream::once(async move {
                Ok::<_, std::convert::Infallible>(format!("data: {first}\n\n"))
            })
            .chain(stream::pending());
            return (
                [(header::CONTENT_TYPE, "text/event-stream")],
                axum::body::Body::from_stream(body),
            )
                .into_response();
        }
        "collected" => first["choices"][0]["delta"]["content"] = json!("answer"),
        _ => panic!("unknown fixture"),
    }
    sse(&[first, last])
}
