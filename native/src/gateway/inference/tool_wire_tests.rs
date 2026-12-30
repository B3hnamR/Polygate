use super::*;

pub(super) fn answer(case: &str) -> Response {
    if matches!(case, "one" | "both" | "ignored") {
        let mut raw = String::new();
        for (index, text) in ["A", "B"].into_iter().enumerate() {
            if index == 1 && case != "both" {
                break;
            }
            let row = json!({"choices":[{"index":index,"delta":{"content":text},"finish_reason":"stop"}]});
            raw.push_str(&format!("data: {row}\n\n"));
        }
        if case == "ignored" {
            raw.push_str("data: [DONE]\n\n");
        }
        return ([(header::CONTENT_TYPE, "text/event-stream")], raw).into_response();
    }
    match case {
        "json"=>return axum::Json(json!({"choices":[{"index":0,"message":{"tool_calls":[{"id":"call_json","function":{"name":"read","arguments":{"path":"src/json.ts"}}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":7,"completion_tokens":3}})).into_response(),
        "error"=>return sse(&[json!({"error":{"message":"fixture stream failure"}})]),
        "cut"=>return sse(&[json!({"choices":[{"index":0,"delta":{"content":"A"},"finish_reason":"stop"},{"index":1,"delta":{"content":"partial B"}}]})]),
        "cr"=>return ([(header::CONTENT_TYPE,"text/event-stream")],"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"}}]}\r\rdata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\r\rdata: [DONE]\r\r").into_response(),
        _=>{}
    }
    let raw = if case == "valid" {
        r#"{"filePath": "src/a.ts"}"#
    } else {
        r#"{"path": "src/a.ts"}"#
    };
    let (a, b) = raw.split_at(raw.len() / 2);
    sse(&[
        json!({"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Reading it."}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":a}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":b}}]}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
    ])
}
const CHAT: &str = "/v1/chat/completions";
fn ask(case: &str, stream: bool) -> Value {
    json!({"model":"oa/text","stream":stream,"messages":[{"role":"user","content":format!("wire/{case}")}],
        "tools":[{"type":"function","function":{"name":"read","description":"Read a file","parameters":{"type":"object","properties":{"filePath":{"type":"string"}},"required":["filePath"]}}}]})
}
#[tokio::test]
async fn gateway_repairs_split_arguments_and_preserves_valid_argument_bytes() {
    let f = fixture().await;
    for case in ["split", "valid"] {
        let (status, text) = f.send(CHAT, ask(case, true)).await;
        assert_eq!(status, 200, "{text}");
        assert!(text.contains("Reading it."), "{text}");
        let mut args = String::new();
        for row in text
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .filter(|s| *s != "[DONE]")
        {
            let frame: Value = serde_json::from_str(row).unwrap();
            if let Some(part) = frame
                .pointer("/choices/0/delta/tool_calls/0/function/arguments")
                .and_then(Value::as_str)
            {
                args.push_str(part);
            }
        }
        assert_eq!(
            serde_json::from_str::<Value>(&args).unwrap(),
            json!({"filePath":"src/a.ts"})
        );
        if case == "valid" {
            assert_eq!(args, r#"{"filePath": "src/a.ts"}"#);
        }
    }
    for case in ["split", "json"] {
        let reply = f.json(CHAT, ask(case, false)).await;
        let args = reply
            .pointer("/choices/0/message/tool_calls/0/function/arguments")
            .unwrap()
            .as_str()
            .unwrap();
        let file = if case == "json" {
            "src/json.ts"
        } else {
            "src/a.ts"
        };
        assert_eq!(
            serde_json::from_str::<Value>(args).unwrap(),
            json!({"filePath":file})
        );
        if case == "json" {
            assert_eq!(reply["usage"]["prompt_tokens"], 7);
            assert_eq!(reply["usage"]["completion_tokens"], 3);
        }
    }
    let mut body = ask("split", false);
    body["max_tokens"] = json!(100);
    body["tools"] = json!([{"name":"read","description":"Read a file","input_schema":body["tools"][0]["function"]["parameters"]}]);
    let reply = f.json("/v1/messages", body).await;
    assert!(
        reply["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["type"] == "tool_use" && b["input"] == json!({"filePath":"src/a.ts"})),
        "{reply}"
    );
}

#[tokio::test]
async fn missing_choices_or_embedded_errors_cannot_be_completed_by_done() {
    for (case, stream) in [
        ("json", false),
        ("cut", false),
        ("cut", true),
        ("error", false),
    ] {
        let f = fixture().await;
        let mut body = ask(case, stream);
        if case != "error" {
            body["n"] = json!(2);
        }
        let (status, reply) = f.send(CHAT, body).await;
        assert_eq!(status, if stream { 200 } else { 502 }, "{reply}");
        if case == "error" {
            assert_eq!(f.models.get("oa/text").unwrap().last_status, 502);
        }
        if stream {
            assert!(
                reply.contains("partial B") && reply.contains("\"error\""),
                "{reply}"
            );
        }
        assert!(
            reply.contains(if case == "error" {
                "fixture stream failure"
            } else {
                "terminal event"
            }),
            "{reply}"
        );
    }
}

#[tokio::test]
async fn lone_cr_framing_survives_both_gateway_delivery_modes() {
    let f = fixture().await;
    let reply = f.json(CHAT, ask("cr", false)).await;
    assert_eq!(reply["choices"][0]["message"]["content"], "Hello world");
    let (status, wire) = f.send(CHAT, ask("cr", true)).await;
    assert_eq!(status, 200);
    assert!(
        wire.contains("world") && !wire.contains("\"error\""),
        "{wire}"
    );
}

#[tokio::test]
async fn explicit_single_answer_and_missing_second_choice_have_distinct_endings() {
    for stream in [false, true] {
        let f = fixture().await;
        let mut body = ask("one", stream);
        body["n"] = json!(2);
        let (status, reply) = f.send(CHAT, body).await;
        assert_eq!(status, if stream { 200 } else { 502 });
        assert!(reply.contains("ended before a terminal event") && reply.contains("\"error\""), "{reply}");
    }
    for (case, expected) in [("both", vec!["A", "B"]), ("ignored", vec!["A"]), ("one", vec!["A"])] {
        let f = fixture().await;
        let mut body = ask(case, false);
        if case != "one" {
            body["n"] = json!(2);
        }
        let reply = f.json(CHAT, body).await;
        let choices = reply["choices"].as_array().unwrap();
        assert_eq!(choices.iter().map(|c| c["message"]["content"].as_str().unwrap()).collect::<Vec<_>>(), expected);
    }
}
