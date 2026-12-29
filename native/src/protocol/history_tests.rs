use super::{Format, input::normalize, sse::Decoder};
use serde_json::{Value, json};

fn call(id: &str) -> Value {
    json!({"type":"function_call","call_id":id,"name":"read","arguments":json!({"id":id}).to_string()})
}
fn output(id: &str) -> Value {
    json!({"type":"function_call_output","call_id":id,"output":id})
}
fn messages(items: Value) -> Vec<Value> {
    let v = normalize("responses", json!({"model":"fixture","input":items}))
        .ok()
        .unwrap();
    v["messages"].as_array().unwrap().clone()
}

#[test]
fn response_history_keeps_images_roles_and_parallel_call_groups() {
    let m = messages(json!([
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Inspect this"},{"type":"input_image","image_url":"data:image/png;base64,AA=="}]},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Previous answer"}]},
        call("call_1"),output("call_1"),{"type":"message","role":"user","content":[{"type":"input_text","text":"Continue"}]}
    ]));
    let roles = |m: &[Value]| {
        m.iter()
            .map(|v| v["role"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        roles(&m),
        ["user", "assistant", "assistant", "tool", "user"]
    );
    assert_eq!(
        m[1]["content"],
        json!([{"type":"text","text":"Previous answer"}])
    );
    assert_eq!(
        m[0]["content"][1],
        json!({"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}})
    );
    assert_eq!(m[2]["tool_calls"][0]["id"], "call_1");
    assert_eq!(m[3]["tool_call_id"], "call_1");
    let m = messages(
        json!([call("a"),{"type":"reasoning"},call("b"),output("a"),output("b"),call("c"),output("c"),{"role":"user","content":"next"},call("d")]),
    );
    assert_eq!(
        roles(&m),
        [
            "assistant",
            "tool",
            "tool",
            "assistant",
            "tool",
            "user",
            "assistant"
        ]
    );
    for (i, ids) in [(0, &["a", "b"][..]), (3, &["c"][..]), (6, &["d"][..])] {
        let got: Vec<_> = m[i]["tool_calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_str().unwrap())
            .collect();
        assert_eq!(got, ids);
    }
    assert_eq!(
        m[0]["tool_calls"][1]["function"]["arguments"],
        r#"{"id":"b"}"#
    );
    assert_eq!(m[1]["tool_call_id"], "a");
    assert_eq!(m[2]["tool_call_id"], "b");
}

#[test]
fn image_detail_and_one_output_limit_survive_conversion() {
    let body = json!({"model":"fixture","max_output_tokens":32000,"input":[{"role":"user","content":[
        {"type":"input_image","image_url":"https://fixture.invalid/a.png","detail":"low"},
        {"type":"input_image","image_url":{"url":"data:image/png;base64,AA==","detail":"high"}}
    ]}]});
    let chat = normalize("responses", body).ok().unwrap();
    assert_eq!(
        chat["messages"][0]["content"],
        json!([
            {"type":"image_url","image_url":{"url":"https://fixture.invalid/a.png","detail":"low"}},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AA==","detail":"high"}}
        ])
    );
    assert_eq!(chat["max_completion_tokens"], 32000);
    assert!(chat.get("max_tokens").is_none());
    assert!(chat.get("max_output_tokens").is_none());
}

fn stream(format: Format, deltas: Vec<Value>, finish: &str) -> Vec<Value> {
    let mut decoder = Decoder::new(format);
    let mut wire = Vec::new();
    for delta in deltas {
        let data = json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
        wire.extend(decoder.push("fixture", format!("data: {data}\n\n").as_bytes(), false));
    }
    let tail = json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    wire.extend(decoder.push(
        "fixture",
        format!("data: {tail}\n\ndata: [DONE]\n\n").as_bytes(),
        true,
    ));
    std::str::from_utf8(&wire)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[test]
fn streamed_and_collected_finish_reasons_agree_with_tool_items() {
    for (finish, why) in [
        ("length", "max_output_tokens"),
        ("content_filter", "content_filter"),
        ("stop", ""),
        ("tool_calls", ""),
    ] {
        let delta = json!({"content":"partial","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":"{\"filePath\":\"a\"}"}}]});
        let data = Format::Responses
            .convert(
                &json!({"choices":[{"message":delta,"finish_reason":finish}]}),
                "fixture",
            )
            .unwrap();
        assert_eq!(
            data["status"],
            if why.is_empty() {
                "completed"
            } else {
                "incomplete"
            }
        );
        if why.is_empty() {
            assert!(data.get("incomplete_details").is_none());
        } else {
            assert_eq!(data["incomplete_details"], json!({"reason":why}));
        }
        assert_eq!(data["output"][1]["name"], "read");
        let events = stream(Format::Responses, vec![delta], finish);
        let last = events.last().unwrap();
        assert_eq!(
            last["type"],
            if why.is_empty() {
                "response.completed"
            } else {
                "response.incomplete"
            }
        );
        if !why.is_empty() {
            assert!(!events.iter().any(|e| e["type"] == "response.completed"));
        }
        let response = &last["response"];
        for field in ["status", "incomplete_details"] {
            assert_eq!(response.get(field), data.get(field));
        }
        assert_eq!(response["output"][0]["content"][0]["text"], "partial");
        assert_eq!(response["output"][1]["arguments"], r#"{"filePath":"a"}"#);
        let item = events
            .iter()
            .find(|e| {
                e["type"] == "response.output_item.added" && e["item"]["type"] == "function_call"
            })
            .unwrap();
        assert!(item["item"]["id"].is_string());
        for kind in [
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
        ] {
            assert_eq!(
                events.iter().find(|e| e["type"] == kind).unwrap()["item_id"],
                item["item"]["id"]
            );
        }
    }
}

#[test]
fn anthropic_content_blocks_stay_contiguous_across_parallel_tools() {
    let open = |index: u8, name: &str, args: &str| json!({"tool_calls":[{"index":index,"id":format!("call_{index}"),"function":{"name":name,"arguments":args}}]});
    let more = |index: u8, args: &str| json!({"tool_calls":[{"index":index,"function":{"arguments":args}}]});
    for only in [false, true] {
        let input = if only {
            vec![open(8, "read", "{}")]
        } else {
            vec![
                json!({"reasoning_content":"think"}),
                json!({"content":"answer"}),
                json!({"reasoning_content":"again"}),
                open(8, "read", "{\"a\":"),
                json!({"content":"between"}),
                open(2, "shell", "{\"b\":"),
                more(8, "1}"),
                json!({"reasoning_content":"later"}),
                more(2, "2}"),
                json!({"content":"last"}),
            ]
        };
        let events = stream(Format::Anthropic, input, "tool_calls");
        let mut active = None;
        let mut types = vec![];
        let mut ids = vec![];
        let mut args = vec![];
        for event in &events {
            match event["type"].as_str().unwrap() {
                "content_block_start" => {
                    assert!(active.is_none());
                    assert_eq!(event["index"], types.len());
                    let block = &event["content_block"];
                    let kind = block["type"].as_str().unwrap();
                    active = Some((types.len(), kind));
                    types.push(kind);
                    if kind == "tool_use" {
                        ids.push(block["id"].as_str().unwrap());
                    }
                }
                "content_block_delta" => {
                    let (index, kind) = active.unwrap();
                    assert_eq!(event["index"], index);
                    let expected = match kind {
                        "text" => "text_delta",
                        "thinking" => "thinking_delta",
                        "tool_use" => {
                            args.push(event["delta"]["partial_json"].as_str().unwrap());
                            "input_json_delta"
                        }
                        _ => panic!("unexpected block {kind}"),
                    };
                    assert_eq!(event["delta"]["type"], expected);
                }
                "content_block_stop" => assert_eq!(event["index"], active.take().unwrap().0),
                _ => {}
            }
        }
        assert!(active.is_none());
        assert_eq!(events.last().unwrap()["type"], "message_stop");
        if only {
            assert_eq!(types, ["tool_use"]);
            assert_eq!(ids, ["call_8"]);
            assert_eq!(args, ["{}"]);
        } else {
            assert_eq!(
                types,
                [
                    "thinking", "text", "thinking", "tool_use", "text", "tool_use", "thinking",
                    "text"
                ]
            );
            assert_eq!(ids, ["call_8", "call_2"]);
            assert_eq!(args, [r#"{"a":1}"#, r#"{"b":2}"#]);
        }
    }
}

#[test]
fn structured_schema_file_parts_and_explicit_tool_preferences() {
    let chat=normalize("anthropic",json!({"model":"fixture","messages":[{"role":"user","content":"hi"}],"tool_choice":{"type":"none","disable_parallel_tool_use":true}})).ok().unwrap();
    assert_eq!(chat["tool_choice"], "none");
    assert_eq!(chat["parallel_tool_calls"], false);
    let convert = |part: Value| {
        normalize(
            "responses",
            json!({"model":"fixture","input":[{"role":"user","content":[part]}],"text":{"format":{"type":"json_schema","name":"answer","schema":{"type":"object"},"strict":true}}}),
        )
    };
    let chat = convert(
        json!({"type":"input_file","file_data":"data:text/plain;base64,QQ==","filename":"a.txt"}),
    )
    .ok()
    .unwrap();
    assert_eq!(
        chat["messages"][0]["content"],
        json!([{"type":"file","file":{"file_data":"data:text/plain;base64,QQ==","filename":"a.txt"}}])
    );
    assert_eq!(
        chat["response_format"],
        json!({"type":"json_schema","json_schema":{"name":"answer","schema":{"type":"object"},"strict":true}})
    );
    for part in [
        json!({"type":"input_image","file_id":"file-1"}),
        json!({"type":"input_file","file_url":"https://fixture.invalid/a"}),
        json!({"type":"unknown"}),
    ] {
        assert!(matches!(
            convert(part),
            Err(super::input::Issue::Invalid(_))
        ));
    }
}

#[test]
fn deferred_ids_and_original_tool_names_survive_parallel_streams() {
    let args = json!({"filePath":"a"});
    let first =
        json!({"tool_calls":[{"index":0,"function":{"name":"read","arguments":args.to_string()}}]});
    let last = json!({"tool_calls":[{"index":0,"id":"real_call_42"}]});
    let events = stream(
        Format::Anthropic,
        vec![first.clone(), last.clone()],
        "tool_calls",
    );
    let start = events
        .iter()
        .find(|e| e["type"] == "content_block_start")
        .unwrap();
    assert_eq!(start["content_block"]["name"], "read");
    assert_eq!(start["content_block"]["id"], "real_call_42");
    let delta = events
        .iter()
        .find(|e| e["delta"]["type"] == "input_json_delta")
        .unwrap();
    assert_eq!(delta["delta"]["partial_json"], args.to_string());
    let second = json!({"tool_calls":[{"index":1,"id":"second","function":{"name":"write","arguments":"{}"}}]});
    let events = stream(Format::Responses, vec![first, second, last], "tool_calls");
    let added = events
        .iter()
        .filter(|e| e["type"] == "response.output_item.added")
        .collect::<Vec<_>>();
    assert_eq!(added.len(), 2);
    for (i, id) in ["real_call_42", "second"].into_iter().enumerate() {
        assert_eq!(added[i]["output_index"], i);
        assert_eq!(added[i]["item"]["call_id"], id);
    }
    let shell = json!({"command":"pwd","workdir":"/project"});
    let calls = json!([{"id":"a","function":{"name":"read","arguments":args.to_string()}},{"id":"b","function":{"name":"shell","arguments":shell.to_string()}}]);
    let converted = Format::Anthropic
        .convert(
            &json!({"choices":[{"message":{"tool_calls":calls},"finish_reason":"tool_calls"}]}),
            "fixture",
        )
        .unwrap();
    for (i, (name, input)) in [("read", args), ("shell", shell)].into_iter().enumerate() {
        assert_eq!(converted["content"][i]["name"], name);
        assert_eq!(converted["content"][i]["input"], input);
    }
}
