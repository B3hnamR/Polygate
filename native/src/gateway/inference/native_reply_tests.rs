use super::*;
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Option<(Ending, Usage)>>>;

fn body(parts: &[&str]) -> Body {
    let parts: Vec<_> = parts
        .iter()
        .map(|p| Ok::<_, std::io::Error>(p.as_bytes().to_vec()))
        .collect();
    Body::from_stream(futures_util::stream::iter(parts))
}

fn recorder() -> (Seen, OnEnd) {
    let seen = Seen::default();
    let target = seen.clone();
    let on_end = Box::new(move |ending, usage| {
        *target.lock().unwrap() = Some((ending, usage));
    });
    (seen, on_end)
}

fn guard(pairs: &[(&str, &str)]) -> Option<ToolGuard> {
    let allowed = pairs.iter().map(|(a, b)| ((*a).into(), (*b).into()));
    Some(ToolGuard::new(allowed.collect()))
}

const IDLE: Duration = Duration::from_secs(5);

async fn relayed(parts: &[&str], observer: Observer, format: Option<Format>) -> (String, Seen) {
    let (seen, on_end) = recorder();
    let out = relay(body(parts), observer, format, "p/m", IDLE, on_end);
    let bytes = axum::body::to_bytes(out, 1 << 20).await.unwrap();
    (String::from_utf8(bytes.to_vec()).unwrap(), seen)
}

const CALLS: &[&str] = &[
    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"h\"}}]}\r\n\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"t1\",\"function\":{\"name\":\"read_\",\"arguments\":\"\"}}]}}]}\n\nda",
    "ta: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"client\",\"arguments\":\"{\\\"a\\\"\"}}]}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":null,\"arguments\":\":1}\"}}]}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3}}\n\ndata: [DONE]\n\n",
];

#[tokio::test]
async fn collects_split_tool_calls_and_restores_the_client_name() {
    let observer = Observer::new(1, guard(&[("read_client", "read")]));
    let (data, usage) = collect(body(CALLS), observer, IDLE).await;
    let data = data.unwrap();
    let choice = &data["choices"][0];
    assert_eq!(data["id"], "c1");
    assert_eq!(choice["finish_reason"], "tool_calls");
    assert_eq!(choice["message"]["content"], "h");
    let call = &choice["message"]["tool_calls"][0];
    assert_eq!(call["id"], "t1");
    assert_eq!(
        call["function"],
        json!({"name":"read","arguments":"{\"a\":1}"})
    );
    assert_eq!((usage.input, usage.output), (7, 3));
}

#[tokio::test]
async fn relays_chat_bytes_unchanged_without_a_guard() {
    let parts = [
        "data: {\"choices\":[{\"delta\":{\"content\":\"\u{645}\"}}]}\n",
        "\ndata: [DONE]\n\n",
    ];
    let (out, seen) = relayed(&parts, Observer::new(1, None), None).await;
    assert_eq!(out, parts.concat());
    assert_eq!(seen.lock().unwrap().as_ref().unwrap().0, Ending::Complete);
}

#[tokio::test]
async fn streams_tool_use_to_anthropic_clients() {
    let observer = Observer::new(1, guard(&[("read_client", "read")]));
    let (out, seen) = relayed(CALLS, observer, Some(Format::Anthropic)).await;
    assert!(out.starts_with("event: message_start"));
    assert!(out.contains(r#""name":"read""#) && !out.contains("read_client"));
    assert!(out.contains(r#""stop_reason":"tool_use""#));
    let (ending, usage) = seen.lock().unwrap().clone().unwrap();
    assert_eq!((ending, usage.output), (Ending::Complete, 3));
}

#[tokio::test]
async fn refuses_calls_to_injected_placeholder_tools() {
    let observer = Observer::new(1, guard(&[("search", "search")]));
    let (out, seen) = relayed(CALLS, observer, None).await;
    assert!(out.contains("not permitted") && !out.contains("read_"));
    let ending = seen.lock().unwrap().clone().unwrap().0;
    assert!(matches!(ending, Ending::Failed(_)));
}

#[tokio::test]
async fn a_cut_or_failed_stream_is_an_error_never_a_short_answer() {
    let cut = ["data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n"];
    let (data, _) = collect(body(&cut), Observer::new(1, None), IDLE).await;
    assert_eq!(data.unwrap_err(), CUT_SHORT);
    let (out, _) = relayed(&cut, Observer::new(1, None), Some(Format::Responses)).await;
    assert!(out.contains(CUT_SHORT) && !out.contains("response.completed"));

    let failed = ["data: {\"error\":{\"message\":\"quota\"}}\n\n"];
    let (data, _) = collect(body(&failed), Observer::new(1, None), IDLE).await;
    assert_eq!(data.unwrap_err(), "quota");
}

#[tokio::test]
async fn an_upstream_that_goes_silent_times_out() {
    let source = Body::from_stream(futures_util::stream::pending::<
        Result<Vec<u8>, std::io::Error>,
    >());
    let (data, _) = collect(source, Observer::new(1, None), Duration::from_millis(20)).await;
    assert_eq!(data.unwrap_err(), "Upstream stopped responding");
}

#[tokio::test]
async fn a_client_that_leaves_is_recorded_as_cancelled() {
    let (seen, on_end) = recorder();
    let parts = [
        "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
        "data: [DONE]\n\n",
    ];
    let out = relay(
        body(&parts),
        Observer::new(1, None),
        None,
        "p/m",
        IDLE,
        on_end,
    );
    let mut stream = out.into_data_stream();
    stream.next().await.unwrap().unwrap();
    drop(stream);
    assert_eq!(seen.lock().unwrap().as_ref().unwrap().0, Ending::Cancelled);
}

#[tokio::test]
async fn plain_json_answers_keep_tool_calls_and_usage() {
    let raw = json!({"id":"c","choices":[{"finish_reason":"tool_calls","message":{"content":null,
        "tool_calls":[{"id":"t","function":{"name":"go","arguments":{"x":1}}}]}}],
        "usage":{"prompt_tokens":2,"completion_tokens":4}});
    let sse = json_as_stream(&raw.to_string()).unwrap();
    let (data, usage) = collect(Body::from(sse), Observer::new(1, None), IDLE).await;
    let call = data.unwrap()["choices"][0]["message"]["tool_calls"][0].clone();
    assert_eq!(
        call["function"],
        json!({"name":"go","arguments":"{\"x\":1}"})
    );
    assert_eq!(usage.output, 4);
    assert!(json_as_stream("{\"ok\":true}").is_err());
    assert_eq!(json_as_stream(r#"{"error":"nope"}"#).unwrap_err(), "nope");
}

#[test]
fn incremental_text_precedes_done_and_handles_split_utf8() {
    let chunks = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = chunks.clone();
    let mut observer = Observer::new(1, None);
    observer.on_text = Some(Box::new(move |text| {
        output.lock().unwrap().push(text.to_owned())
    }));
    for part in ["hé", "🦀"] {
        let line = format!(
            "data: {}\n\n",
            serde_json::json!({"choices":[{"index":0,"delta":{"content":part}}]})
        );
        for byte in line.bytes() {
            observer.push(&[byte]);
        }
        assert_eq!(chunks.lock().unwrap().last().unwrap(), part);
    }
    assert_eq!(chunks.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn idle_timeout_closes_each_protocol_with_one_failure() {
    for format in [None, Some(Format::Responses), Some(Format::Anthropic)] {
        let start =
            body(&["data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n"]);
        let input = Body::from_stream(
            start
                .into_data_stream()
                .chain(futures_util::stream::pending()),
        );
        let (seen, on_end) = recorder();
        let reply = relay(
            input,
            Observer::new(1, None),
            format,
            "m",
            Duration::from_millis(15),
            on_end,
        );
        let bytes = axum::body::to_bytes(reply, 65536).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(
            text.contains("partial") && text.contains("Upstream stopped responding") && text.contains("\"timeout\""),
            "{text}"
        );
        if format.is_none() {
            assert!(text.trim_end().ends_with("data: [DONE]"));
            assert_eq!(text.matches("[DONE]").count(), 1);
        } else {
            assert_eq!(text.matches("event: error").count(), 1);
            assert!(!text.contains("response.completed"));
        }
        assert_eq!(seen.lock().unwrap().as_ref().unwrap().0, Ending::Timeout);
    }
}

#[tokio::test]
async fn upstream_error_stops_before_success_in_same_or_next_chunk() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let failed = "data: {\"error\":{\"message\":\"provider failed\"}}\n\n";
    let success = "data: {\"choices\":[{\"delta\":{\"content\":\"forbidden\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    for parts in [
        vec![failed.to_owned() + success],
        vec![failed.into(), success.into()],
    ] {
        let reads = Arc::new(AtomicUsize::new(0));
        let n = reads.clone();
        let upstream = Body::from_stream(futures_util::stream::iter(parts).map(move |part| {
            n.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::io::Error>(part)
        }));
        let (seen, on_end) = recorder();
        let reply = relay(upstream, Observer::new(1, None), None, "m", IDLE, on_end);
        let bytes = axum::body::to_bytes(reply, 4096).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&bytes).unwrap(),
            format!("{failed}data: [DONE]\n\n")
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(matches!(
            seen.lock().unwrap().as_ref().unwrap().0,
            Ending::Failed(_)
        ));
    }
}

#[tokio::test]
async fn transport_error_after_finish_invalidates_low_usage_before_done() {
    let truncated = || {
        let chunk = json!({"choices":[{"index":0,"delta":{"content":"x".repeat(400)},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1}});
        Body::from_stream(futures_util::stream::iter([
            Ok(format!("data: {chunk}\n\n")),
            Err(std::io::Error::other("broken body")),
        ]))
    };
    let observer = || Observer::new(1, None).metered(42, None);
    let expected = Usage { input: 42, output: 100 };
    let (seen, end) = recorder();
    let reply = relay(truncated(), observer(), None, "m", IDLE, end);
    let bytes = axum::body::to_bytes(reply, 4096).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), Some((Ending::Failed(CUT_SHORT.into()), expected)));
    let output = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(output.contains(CUT_SHORT) && output.ends_with("data: [DONE]\n\n"));
    let (answer, usage) = collect(truncated(), observer(), IDLE).await;
    assert_eq!(answer.unwrap_err(), CUT_SHORT);
    assert_eq!(usage, expected);
}

#[tokio::test]
async fn clean_eof_after_finish_without_done_retains_final_usage() {
    let frame = json!({"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":1,"completion_tokens":1}});
    let line = format!("data: {frame}\n\n");
    let observer = || Observer::new(1, None).metered(42, None);
    let expected = Usage { input: 1, output: 1 };
    let (_, seen) = relayed(&[&line], observer(), None).await;
    assert_eq!(*seen.lock().unwrap(), Some((Ending::Complete, expected)));
    let (answer, usage) = collect(body(&[&line]), observer(), IDLE).await;
    assert!(answer.is_ok());
    assert_eq!(usage, expected);
}

#[test]
fn resumed_choice_invalidates_provisional_token_totals() {
    for index in [0, 1] {
        let mut observer = Observer::new(1, None).metered(10, Some(100));
        let first = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":2,"completion_tokens":1}});
        let next = json!({"choices":[{"index":index,"delta":{"content":"more"}}]});
        observer.push(format!("data: {first}\n\ndata: {next}\n\ndata: [DONE]\n\n").as_bytes());
        assert_eq!(observer.usage(), Usage { input: 10, output: 1 });
    }
}

#[test]
fn settlement_consumes_callback_once_per_independent_attempt() {
    let events = Arc::new(Mutex::new(Vec::new()));
    for (model, route, estimate, chunk) in [
        ("m", "r", 10, json!({"choices":[{"delta":{"reasoning":"1234",
            "tool_calls":[{"function":{"arguments":"abcd"}}]}}],"usage":{"prompt_tokens":2,"completion_tokens":1}})),
        ("second", "other", 20, json!({"choices":[{"delta":{},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":2,"completion_tokens":0}})),
    ] {
        let log = events.clone();
        let mut observer = Observer::new(1, None).metered(estimate, Some(50))
            .on_end(Box::new(move |_, usage| {
                log.lock().unwrap().push((model, route, usage.input, usage.output));
            }));
        observer.push(format!("data: {chunk}\n\n").as_bytes());
        observer.settle();
        observer.settle();
    }
    assert_eq!(*events.lock().unwrap(), [("m","r",10,2),("second","other",2,0)]);
}

#[test]
fn invalid_report_preserves_estimate_and_rounds_fractional_output() {
    let mut observer = Observer::new(1, None).metered(10, Some(12));
    let chunk = json!({"choices":[],"usage":{"prompt_tokens":1e100,"completion_tokens":2.1}});
    observer.push(format!("data: {chunk}\n\n").as_bytes());
    assert!(observer.exceeded);
    assert_eq!(observer.usage(), Usage { input: 10, output: 3 });
}
