use super::*;
use axum::body::{Bytes, to_bytes};
use futures_util::{StreamExt, stream};
use std::time::Duration;

fn body(data: Vec<u8>, wait: bool, encoding: &str) -> (Body, tokio::sync::oneshot::Receiver<()>) {
    let (release, rx) = tokio::sync::oneshot::channel::<()>();
    let bytes = stream::iter(
        data.into_iter()
            .map(|b| Ok::<_, io::Error>(Bytes::from(vec![b]))),
    );
    let end = stream::once(async move {
        let _release = release;
        if wait {
            std::future::pending::<()>().await;
        }
        Ok::<_, io::Error>(Bytes::new())
    });
    let reply = axum::http::Response::builder()
        .header("content-encoding", encoding)
        .body(reqwest::Body::wrap_stream(bytes.chain(end)))
        .unwrap();
    (convert(reply.into()).unwrap(), rx)
}

async fn read(text: &str, wait: bool) -> String {
    let (out, released) = body(text.as_bytes().to_vec(), wait, "identity");
    let bytes = tokio::time::timeout(Duration::from_secs(2), to_bytes(out, 65536))
        .await
        .unwrap()
        .unwrap();
    assert!(released.await.is_err());
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn web_reader_finishes_once_on_split_utf8_eof_or_sentinel() {
    for (tail, wait) in [
        ("data: {\"type\":\"done\"}", false),
        ("data: [DONE]\n\ndata: {\"error\":\"trailing\"}\n\n", true),
        ("", false),
    ] {
        let text = format!(
            "data: {{\"type\":\"delta\",\"text\":\"🌊\"}}\r\n\r\ndata: {{\"type\":\"agent_delta\",\"text\":\"a\"}}\n\n{tail}"
        );
        let out = read(&text, wait).await;
        assert!(out.contains("🌊") && out.contains("\"content\":\"a\""));
        assert!(!out.contains("trailing"));
        assert_eq!(out.matches("[DONE]").count(), 1);
    }
}

#[tokio::test]
async fn web_reader_releases_upstream_on_errors_and_cancellation() {
    let out = read(
        "data: {\"error\":\"stopped\"}\n\ndata: {\"type\":\"done\"}\n\n",
        true,
    )
    .await;
    assert!(out.contains("stopped") && !out.contains("[DONE]"));
    for text in [
        "",
        "data: malformed\n\n",
        "data: {\"type\":\"title\",\"threadId\":\"one\"}\n\n",
    ] {
        let (out, release) = body(text.as_bytes().to_vec(), false, "identity");
        assert!(
            to_bytes(out, 65536)
                .await
                .unwrap_err()
                .to_string()
                .contains("no chat events")
        );
        assert!(release.await.is_err());
    }
    let (out, released) = body(vec![255; 64], true, "gzip");
    let result = tokio::time::timeout(Duration::from_secs(2), to_bytes(out, 65536))
        .await
        .unwrap();
    assert!(result.is_err());
    assert!(released.await.is_err());

    let (out, mut release) = body(vec![], true, "identity");
    let mut pending = Box::pin(to_bytes(out, 65536));
    assert!(
        pending
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            .is_pending()
    );
    assert!(matches!(
        release.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    drop(pending);
    assert!(release.await.is_err());
}

#[test]
fn web_frames_keep_thread_ids_tool_indices_reasoning_and_failure_state() {
    use crate::providers::freebuff_stream::block;
    let mut ids = Vec::new();
    let frame = block(
        r#"data: {"type":"meta","threadId":"th_123"}
data: {"type":"reasoning_delta","text":"think "}
data: {"type":"delta","text":"hello "}
data: {"type":"agent_delta","text":"world"}
data: {"type":"agent_tool","toolName":"read_file","toolCallId":"t1"}
data: {"type":"done"}"#,
        &mut ids,
    );
    assert!(frame.done);
    assert_eq!(frame.thread.as_deref(), Some("th_123"));
    assert_eq!(ids, ["t1"]);
    for part in [
        r#""reasoning_content":"think ""#,
        r#""content":"hello ""#,
        r#""content":"world""#,
        r#""id":"call_t1""#,
        r#""finish_reason":"tool_calls""#,
        "data: [DONE]",
    ] {
        assert!(frame.output.contains(part), "{part}");
    }
    for message in [r#"{"message":"chat_moved"}"#, r#""rate_limited""#] {
        let err = block(&format!("data: {{\"error\":{message}}}"), &mut vec![]);
        assert!(err.done && err.output.contains("\"error\"") && !err.output.contains("[DONE]"));
        let reason = message.trim_matches('"');
        assert!(
            err.error.unwrap().contains(reason)
                && err.output.contains(if message.starts_with('{') {
                    "chat_moved"
                } else {
                    "rate_limited"
                })
        );
    }
}
