//! Axum backpressure is demand-driven. Count actual reads and observe teardown
//! while downstream still owns the final frame, including an in-flight read.
use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::task::Poll;

#[derive(Default)]
struct Probe {
    reads: AtomicUsize,
    drops: AtomicUsize,
    endings: Mutex<Vec<Ending>>,
}
struct Source(Arc<Probe>);
impl Drop for Source {
    fn drop(&mut self) {
        self.0.drops.fetch_add(1, Ordering::SeqCst);
    }
}
fn frame(content: &str, finish: Option<&str>) -> String {
    let v = json!({"id":"c","model":"m","choices":[{"index":0,"delta":{"content":content},"finish_reason":finish}]});
    format!("data: {v}\n\n")
}
fn stream(
    format: Option<Format>,
    parts: Vec<String>,
    allowance: Option<u64>,
) -> (BodyDataStream, Arc<Probe>) {
    let stats = Arc::new(Probe::default());
    let source = Source(stats.clone());
    let mut parts = parts.into_iter();
    let upstream = futures_util::stream::poll_fn(move |_| {
        let probe = &source;
        probe.0.reads.fetch_add(1, Ordering::SeqCst);
        match parts.next() {
            Some(data) => Poll::Ready(Some(Ok::<_, std::convert::Infallible>(data))),
            None => Poll::Pending,
        }
    });
    let settled = stats.clone();
    let body = relay(
        Body::from_stream(upstream),
        Observer::new(1, None).metered(0, allowance),
        format,
        "m",
        Duration::from_secs(30),
        Box::new(move |ending, _| settled.endings.lock().unwrap().push(ending)),
    );
    (body.into_data_stream(), stats)
}
async fn through(body: &mut BodyDataStream, needle: &str) -> String {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut output = String::new();
        while !output.contains(needle) {
            let bytes = body.next().await.expect("premature EOF").unwrap();
            output.push_str(std::str::from_utf8(&bytes).unwrap());
        }
        output
    })
    .await
    .expect("relay stalled")
}
const FORMATS: [Option<Format>; 3] = [None, Some(Format::Responses), Some(Format::Anthropic)];

#[tokio::test]
async fn demand_controls_reads_until_one_terminal_frame() {
    for format in FORMATS {
        let marker = match format {
            None | Some(Format::Completions) => "data: [DONE]",
            Some(Format::Responses) => "event: response.completed",
            Some(Format::Anthropic) => "event: message_stop",
        };
        for size in [3, 70_000] {
            let text = "x".repeat(size);
            let final_frame = frame("two", None) + &frame("", Some("stop")) + "data: [DONE]\n\n";
            let (mut body, probe) = stream(format, vec![frame(&text, None), final_frame], None);
            assert_eq!(probe.reads.load(Ordering::SeqCst), 0);
            let first = through(&mut body, &text).await;
            tokio::task::yield_now().await;
            assert_eq!(probe.reads.load(Ordering::SeqCst), 1);
            assert!(!first.contains("two"));
            assert!(probe.endings.lock().unwrap().is_empty());
            let last = through(&mut body, marker).await;
            assert!(last.contains("two") && !last.contains("\"error\":{"));
            assert_eq!(last.matches(marker).count(), 1);
            tokio::task::yield_now().await;
            assert_eq!(probe.reads.load(Ordering::SeqCst), 2);
            assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
            assert!(body.next().await.is_none());
            assert_eq!(*probe.endings.lock().unwrap(), [Ending::Complete]);
        }
    }
}

#[tokio::test]
async fn dropping_paused_or_pending_body_cancels_once() {
    for format in FORMATS {
        for pending in [false, true] {
            let (mut body, probe) = stream(format, vec![frame("first-text", None)], None);
            through(&mut body, "first-text").await;
            if pending {
                assert!(futures_util::FutureExt::now_or_never(body.next()).is_none());
            }
            drop(body);
            assert_eq!(
                probe.reads.load(Ordering::SeqCst),
                if pending { 2 } else { 1 }
            );
            assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
            assert_eq!(*probe.endings.lock().unwrap(), [Ending::Cancelled]);
        }
    }
}

#[tokio::test]
async fn quota_error_after_paused_output_releases_source_before_drain() {
    for format in FORMATS {
        let (mut body, probe) = stream(
            format,
            vec![
                frame("one", None),
                frame("excess-text", None),
                frame("", Some("stop")),
            ],
            Some(1),
        );
        through(&mut body, "one").await;
        tokio::task::yield_now().await;
        assert_eq!(probe.reads.load(Ordering::SeqCst), 1);
        let last = through(&mut body, "exceeded").await;
        assert!(last.contains("insufficient_quota"));
        assert!(
            !last.contains("excess-text")
                && !last.contains("response.completed")
                && !last.contains("message_stop")
        );
        assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
        assert_eq!(*probe.endings.lock().unwrap(), [Ending::Exceeded]);
        assert!(body.next().await.is_none());
    }
}

#[tokio::test]
async fn immediate_error_without_payload_stops_reads_and_never_completes() {
    for format in FORMATS {
        for (code, kind) in [(429, "insufficient_quota"), (504, "timeout")] {
            let error = json!({"error":{"type":kind,"message":"specific failure","code":code}});
            let (mut body, probe) = stream(
                format,
                vec![format!("data: {error}\n\n"), frame("late", Some("stop"))],
                None,
            );
            let output = through(&mut body, "specific failure").await;
            assert!(output.contains(kind));
            for forbidden in ["response.completed", "message_stop", "late"] {
                assert!(!output.contains(forbidden));
            }
            assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
            assert_eq!(probe.reads.load(Ordering::SeqCst), 1);
            assert!(body.next().await.is_none());
            assert_eq!(
                *probe.endings.lock().unwrap(),
                [Ending::Failed("specific failure".into())]
            );
        }
    }
}

#[tokio::test]
async fn silent_reader_is_released_before_timeout_frame_drains() {
    for format in FORMATS {
        let probe = Arc::new(Probe::default());
        let source = Source(probe.clone());
        let upstream = futures_util::stream::poll_fn(move |_| {
            source.0.reads.fetch_add(1, Ordering::SeqCst);
            Poll::<Option<Result<String, std::io::Error>>>::Pending
        });
        let settled = probe.clone();
        let mut reply = relay(
            Body::from_stream(upstream),
            Observer::new(1, None),
            format,
            "m",
            Duration::from_millis(20),
            Box::new(move |ending, _| settled.endings.lock().unwrap().push(ending)),
        ).into_data_stream();
        let text = through(&mut reply, "Upstream stopped responding").await;
        assert!(!text.contains("response.completed") && !text.contains("message_stop"));
        assert!(probe.reads.load(Ordering::SeqCst) > 0);
        assert_eq!(probe.drops.load(Ordering::SeqCst), 1);
        assert_eq!(*probe.endings.lock().unwrap(), [Ending::Timeout]);
        drop(reply);
        assert_eq!(probe.endings.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn each_chunk_renews_silence_budget_across_all_three_formats() {
    for format in FORMATS {
        let start = tokio::time::Instant::now();
        let parts = futures_util::stream::iter(0..9).then(|i| async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok::<_, std::io::Error>(frame(&format!("word{i}"), (i == 8).then_some("stop")))
        });
        let probe = Arc::new(Probe::default());
        let settled = probe.clone();
        let reply = relay(
            Body::from_stream(parts),
            Observer::new(1, None),
            format,
            "m",
            Duration::from_millis(300),
            Box::new(move |ending, _| settled.endings.lock().unwrap().push(ending)),
        );
        let bytes = axum::body::to_bytes(reply, 65536).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(start.elapsed() > Duration::from_millis(800));
        assert!(text.contains("word8") && !text.contains("timeout"), "{text}");
        assert_eq!(*probe.endings.lock().unwrap(), [Ending::Complete]);
    }
}

#[tokio::test]
async fn paused_downstream_suspends_idle_until_next_read_then_times_out_once() {
    for format in FORMATS {
        let input = futures_util::stream::iter([Ok::<_, std::io::Error>(frame("first", None))])
            .chain(futures_util::stream::pending());
        let probe = Arc::new(Probe::default());
        let settled = probe.clone();
        let mut reply = relay(
            Body::from_stream(input),
            Observer::new(1, None),
            format,
            "m",
            Duration::from_millis(40),
            Box::new(move |ending, _| settled.endings.lock().unwrap().push(ending)),
        ).into_data_stream();
        through(&mut reply, "first").await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(probe.endings.lock().unwrap().is_empty());
        let resumed = tokio::time::Instant::now();
        through(&mut reply, "Upstream stopped responding").await;
        assert!(resumed.elapsed() >= Duration::from_millis(35));
        drop(reply);
        assert_eq!(*probe.endings.lock().unwrap(), [Ending::Timeout]);
    }
}
