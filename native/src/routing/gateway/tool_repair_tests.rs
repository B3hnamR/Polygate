use super::{repair_completion_tool_args, wrap_stream_arg_repair};
use axum::body::{Body, Bytes, to_bytes};
use serde_json::{Value, json};

fn schemas() -> Value {
    let string = json!({"type":"string"});
    json!([
        {"type":"function","function":{"name":"read","parameters":{"properties":{"filePath":string,"offset":{"type":"number"}},"required":["filePath"]}}},
        {"type":"function","function":{"name":"edit","parameters":{"properties":{"filePath":string,"oldString":string,"newString":string},"required":["filePath","oldString","newString"]}}},
        {"type":"function","function":{"name":"bash","parameters":{"properties":{"command":string,"description":string},"required":["command","description"]}}}
    ])
}

fn repaired(name: &str, raw: &str) -> String {
    let mut reply = json!({"choices":[{"message":{"tool_calls":[{"function":{"name":name,"arguments":raw}}]}}]});
    repair_completion_tool_args(&mut reply, Some(&schemas()));
    reply
        .pointer("/choices/0/message/tool_calls/0/function/arguments")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn unique_aliases_repair_only_missing_matching_fields() {
    assert_eq!(
        repaired("read", r#"{"path":"src/a.ts"}"#),
        r#"{"filePath":"src/a.ts"}"#
    );
    for (name, input, expected) in [
        (
            "edit",
            json!({"file_path":"a.ts","old_string":"x","new_string":"y"}),
            json!({"filePath":"a.ts","oldString":"x","newString":"y"}),
        ),
        (
            "bash",
            json!({"cmd":"ls","description":"List files"}),
            json!({"command":"ls","description":"List files"}),
        ),
    ] {
        assert_eq!(
            serde_json::from_str::<Value>(&repaired(name, &input.to_string())).unwrap(),
            expected
        );
    }
    for raw in [
        r#"{"filePath":"a.ts","path":"b.ts"}"#,
        r#"{"path":"a.ts","file":"b.ts"}"#,
        r#"{"path":42}"#,
        r#"{"path":"a.ts""#,
    ] {
        assert_eq!(repaired("read", raw), raw);
    }
    let raw = r#"{"path":"a.ts"}"#;
    assert_eq!(repaired("unknown", raw), raw);
}

fn chunk(delta: Value, reason: Value) -> Value {
    json!({"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":delta,"finish_reason":reason}]})
}

async fn pipe(input: &str, width: usize, tools: Option<&Value>) -> String {
    let pieces = input
        .as_bytes()
        .chunks(width)
        .map(|p| Ok::<_, std::io::Error>(Bytes::copy_from_slice(p)))
        .collect::<Vec<_>>();
    let body = wrap_stream_arg_repair(Body::from_stream(futures_util::stream::iter(pieces)), tools);
    String::from_utf8(to_bytes(body, 65536).await.unwrap().to_vec()).unwrap()
}
async fn events(input: &[Value], width: usize, done: bool) -> Vec<Value> {
    let mut s = input
        .iter()
        .map(|v| format!("data: {v}\n\n"))
        .collect::<String>();
    if done {
        s.push_str("data: [DONE]\n\n")
    }
    let out = pipe(&s, width, Some(&schemas())).await;
    let out = if done {
        out.strip_suffix("data: [DONE]\n\n").unwrap()
    } else {
        &out
    };
    out.split_terminator("\n\n")
        .map(|e| serde_json::from_str(e.strip_prefix("data: ").unwrap()).unwrap())
        .collect()
}
fn calls(v: &Value) -> &Value {
    &v["choices"][0]["delta"]["tool_calls"]
}
fn args(out: &[Value], index: u64) -> String {
    out.iter()
        .filter_map(|v| calls(v).as_array())
        .flatten()
        .filter(|c| c["index"] == index)
        .filter_map(|c| c["function"]["arguments"].as_str())
        .collect()
}
#[tokio::test]
async fn fragmented_args_flush_before_finish_and_at_eof() {
    let start = json!({"index":0,"id":"call_1","type":"function","function":{"name":"read"}});
    let mut with_args = start.clone();
    with_args["function"]["arguments"] = json!("");
    let mut input = [
        chunk(
            json!({"role":"assistant","reasoning_content":"Let me read it."}),
            Value::Null,
        ),
        chunk(json!({"tool_calls":[with_args]}), Value::Null),
        chunk(
            json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"pa"}}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls":[{"index":0,"function":{"arguments":"th\": \"src/a.ts\"}"}}]}),
            Value::Null,
        ),
        chunk(json!({}), json!("tool_calls")),
        json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}),
    ];
    for width in [65536, 7] {
        let out = events(&input, width, true).await;
        assert_eq!(args(&out, 0), r#"{"filePath":"src/a.ts"}"#);
        assert_eq!(out[0], input[0]);
        assert_eq!(calls(&out[1])[0], start);
        let finish = out
            .iter()
            .position(|v| v["choices"][0]["finish_reason"] == "tool_calls")
            .unwrap();
        assert_eq!(args(&out[..finish], 0), args(&out, 0));
        assert_eq!(out.last().unwrap(), &input[5]);
    }
    assert_eq!(
        args(&events(&input[..4], 7, false).await, 0),
        r#"{"filePath":"src/a.ts"}"#
    );
    input[2]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] = json!("{\"filePa");
    assert_eq!(
        args(&events(&input, 7, true).await, 0),
        r#"{"filePath": "src/a.ts"}"#
    );
}
#[tokio::test]
async fn parallel_and_inline_calls_keep_indices_order_and_usage() {
    let first = json!({"index":0,"id":"call_9","type":"function","function":{"name":"read","arguments":"{\"path\":\"a.ts\"}"}});
    let raw = r#"{"command":"ls","description":"List"}"#;
    let second =
        json!({"index":1,"id":"b","type":"function","function":{"name":"bash","arguments":raw}});
    let multiple = events(
        &[
            chunk(json!({"tool_calls":[first,second]}), Value::Null),
            chunk(json!({}), json!("tool_calls")),
        ],
        7,
        false,
    )
    .await;
    assert_eq!(args(&multiple, 0), r#"{"filePath":"a.ts"}"#);
    assert_eq!(args(&multiple, 1), raw);
    let mut inline = chunk(
        json!({"role":"assistant","tool_calls":[first]}),
        json!("tool_calls"),
    );
    let usage = json!({"prompt_tokens":3,"completion_tokens":2});
    inline["usage"] = usage.clone();
    let out = events(&[inline], 7, true).await;
    assert_eq!(out.len(), 3);
    assert_eq!(
        calls(&out[0])[0],
        json!({"index":0,"id":"call_9","type":"function","function":{"name":"read"}})
    );
    assert!(out[0]["choices"][0]["finish_reason"].is_null());
    assert_eq!(
        calls(&out[1])[0],
        json!({"index":0,"function":{"arguments":"{\"filePath\":\"a.ts\"}"}})
    );
    assert_eq!(
        out[2]["choices"][0],
        json!({"index":0,"delta":{},"finish_reason":"tool_calls"})
    );
    assert_eq!(out[2]["usage"], usage);
}
#[tokio::test]
async fn raw_text_and_optional_tools_keep_bytes() {
    let optional = json!([{"function":{"name":"x","parameters":{"properties":{}}}}]);
    for tools in [None, Some(&optional), Some(&schemas())] {
        let s = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            chunk(json!({"content":"Hello 🌍 سلام"}), Value::Null),
            chunk(json!({}), json!("stop"))
        );
        assert_eq!(pipe(&s, 1, tools).await, s);
        if tools == Some(&schemas()) {
            assert_eq!(pipe(&s.replace('\n', "\r\n"), 1, tools).await, s);
        }
    }
    for tools in [None, Some(&optional)] {
        let s = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"{}\"}}]}}]}\n\n";
        assert_eq!(pipe(s, 1, tools).await, s);
    }
}

#[test]
fn forced_custom_tool_survives_core_trimming() {
    let tools: Vec<serde_json::Value> = ["read", "custom", "other"]
        .into_iter()
        .map(|name| json!({"type":"function","function":{"name":name}}))
        .collect();
    let choice = json!({"type":"function","function":{"name":"custom"}});
    let trimmed = super::core_only_chat(&json!({"tools":tools,"tool_choice":choice})).unwrap();
    assert_eq!(trimmed["tools"], json!(&tools[..2]));
    assert_eq!(trimmed["tool_choice"], choice);
}
