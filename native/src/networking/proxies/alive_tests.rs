use super::*;
use crate::gateway::proxy_pool::ProxyPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn probe(path: &str, status: u16, body: &str) -> Option<(u64, Option<String>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let target = format!("http://probe.invalid{path}");
    let timeout = Duration::from_secs(3);
    let serve = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        while !received.ends_with(b"\r\n\r\n") {
            assert!(received.len() < 8192);
            received.push(socket.read_u8().await.unwrap());
        }
        assert!(received.starts_with(format!("GET {target} HTTP/1.1").as_bytes()));
        let reply = format!(
            "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    };
    tokio::time::timeout(timeout, async {
        tokio::join!(check_alive_one(&client, &proxy, &target, timeout), serve).0
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn trace_and_no_content_probes_require_the_expected_response() {
    let trace = "fl=932f70\nh=cloudflare.com\nip=198.51.100.42\nts=1796825081.000\n";
    let (ms, ip) = probe("/cdn-cgi/trace", 200, trace).await.unwrap();
    assert_eq!(ip.as_deref(), Some("198.51.100.42"));
    let pool = ProxyPool::default();
    pool.upsert_verified(vec![("http://127.0.0.1:8080".into(), ms, ip, 1000)]);
    assert_eq!(pool.list()[0].exit_ip.as_deref(), Some("198.51.100.42"));
    assert!(
        probe("/cdn-cgi/trace-bad", 200, "hello=world\n")
            .await
            .is_none()
    );
    assert!(probe("/cdn-cgi/trace", 407, trace).await.is_none());
    assert!(probe("/generate_204", 204, "").await.is_some());
    assert!(probe("/generate_204", 200, "ok").await.is_none());
    assert!(probe("/generate_204_wrong", 200, "ok").await.is_none());
}

#[test]
fn verified_pool_keeps_latency_order_after_reload_and_removal() {
    let pool = ProxyPool::default();
    let slow = "http://127.0.0.1:1111";
    let fast = "http://127.0.0.1:2222";
    pool.upsert_verified(vec![
        (slow.into(), 900, None, 1),
        (fast.into(), 100, None, 1),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("proxy-pool.json");
    pool.save_to_file(&file).unwrap();
    let restored = ProxyPool::default();
    assert_eq!(restored.load_from_file(&file), 2);
    let urls = || {
        restored
            .list()
            .into_iter()
            .map(|e| e.url)
            .collect::<Vec<_>>()
    };
    assert_eq!(urls(), [fast, slow]);
    assert_eq!(restored.remove_by_url_or_masked(&HashSet::from([fast])), 1);
    assert_eq!(urls(), [slow]);
    assert_eq!(restored.remove_by_url_or_masked(&HashSet::from([slow])), 1);
    assert!(urls().is_empty());
}

#[tokio::test]
async fn refused_proxy_batch_finishes_once_and_stopped_generations_cannot_publish() {
    let (_dir, state, _, _) = crate::gateway::native_mcp_http::tests::fixture().await;
    let (mut list, _) = native_proxy_parser::parse_proxy_text("203.0.113.7:8080", "all", false);
    assert_eq!(list.len(), 3);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    for row in &mut list {
        row.host = addr.ip().to_string();
        row.port = addr.port();
        row.url = format!("{}://{addr}", row.proto);
        row.proxy = row.url.clone();
    }
    let (old, new) = {
        let mut s = scan_state().lock().unwrap();
        s.list = EngineJob {
            running: true,
            ..Default::default()
        };
        let old = s.list.cancel.clone();
        s.list.stop(now_ms());
        assert_eq!(s.list.phase, "stopped");
        s.list = EngineJob {
            running: true,
            kind: "import".into(),
            ..Default::default()
        };
        (old, s.list.cancel.clone())
    };
    assert!(old.load(Ordering::SeqCst));
    assert!(active_list(&old).is_none());
    run_alive_phase(
        state.clone(),
        vec![],
        2500,
        (2, "https://127.0.0.1:443/cdn-cgi/trace".into()),
        String::new(),
        false,
        old,
    )
    .await;
    assert_eq!(list_snapshot()["running"], true);
    let refused = async {
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.read_u8().await.unwrap();
            socket
                .write_all(b"HTTP/1.1 407 Refused\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            run_alive_phase(
                state.clone(),
                list,
                2500,
                (2, "https://127.0.0.1:443/cdn-cgi/trace".into()),
                String::new(),
                false,
                new
            ),
            refused
        );
    })
    .await
    .unwrap();
    let job = list_snapshot();
    assert_eq!(job["running"], false);
    assert_eq!(job["phase"], "done");
    assert_eq!(job["done"], 3);
    assert_eq!(job["total"], 3);
    assert_eq!(job["passed"], 0);
    assert!(job["message"].as_str().unwrap().contains("0 of 3"));
    assert_eq!(state.proxies.total_count(), 0);
    scan_state().lock().unwrap().list = EngineJob::default();
}
