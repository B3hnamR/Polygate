use super::*;
use crate::gateway::native_diagnostics::{EventLogbook, LogEvent};
async fn page(f: &Fixture, q: &str) -> Value {
    f.client
        .get(format!("{}/admin/events?{q}", f.base))
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}
#[tokio::test]
async fn logbook_pages_counts_search_and_exports_follow_event_order() {
    let f = fixture().await;
    let book = &f.state.events;
    book.clear();
    let push = |i: u64| {
        book.push(LogEvent {
            ts_ms: i + 100,
            level: if i == 4 { "error" } else { "info" }.into(),
            tag: if i == 4 { "requests" } else { "gateway" }.into(),
            message: format!("entry {i}"),
            status: (i == 4).then_some(502),
            ..Default::default()
        })
    };
    for i in 0..5 {
        push(i);
    }
    let first = page(&f, "limit=2").await;
    assert_eq!(first["more"], true);
    assert_eq!(first["entries"][0]["message"], "entry 4");
    assert_eq!(first["entries"][1]["message"], "entry 3");
    let older = page(
        &f,
        &format!("before={}&limit=10", first["entries"][1]["id"]),
    )
    .await;
    assert_eq!(older["more"], false);
    assert_eq!(
        older["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["message"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["entry 2", "entry 1", "entry 0"]
    );
    push(5);
    let live = page(&f, &format!("after={}", first["entries"][0]["id"])).await;
    assert_eq!(live["total"], 1);
    assert_eq!(live["entries"][0]["message"], "entry 5");
    let filtered = page(&f, "from=103&to=104&level=ERROR,bogus&source=REQUESTS").await;
    assert_eq!(filtered["levels"], json!({"error":1,"info":1}));
    assert_eq!(filtered["total"], 1);
    assert_eq!(page(&f, "q=502").await["total"], 1);
    assert_eq!(page(&f, "q=100%25").await["total"], 0);
    assert_eq!(
        page(&f, "level=bogus&limit=-3&q=%20ENTRY%20").await["total"],
        6
    );
    let export = |q: &str| {
        f.client
            .get(format!("{}/admin/events/export?{q}", f.base))
            .bearer_auth("synthetic")
            .send()
    };
    let text = export("format=txt").await.unwrap().text().await.unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 6);
    assert!(lines[0].contains("INFO gateway entry 0"));
    assert!(lines[4].contains("ERROR requests entry 4"));
    let json = export("format=json&level=error").await.unwrap();
    assert!(
        json.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .ends_with(".ndjson\"")
    );
    let row: Value = json.json().await.unwrap();
    assert_eq!(row["message"], "entry 4");
    assert_eq!(row["detail"]["status"], 502);
}

#[tokio::test]
async fn logbook_reports_approved_actions_and_refusals_without_request_data() {
    let f = fixture().await;
    f.state.events.clear();
    let post = |path: &str, v: Value| {
        f.client
            .post(format!("{}/admin/{path}", f.base))
            .bearer_auth("synthetic")
            .json(&v)
            .send()
    };
    assert!(
        post("settings", json!({"maxConcurrent":6}))
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        post("providers", json!({"name":""}))
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    assert_eq!(
        f.client
            .get(format!("{}/v1/models", f.base))
            .bearer_auth("wrong-key")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let result = page(&f, "").await.to_string();
    for msg in [
        "Gateway settings saved",
        "Provider failed:",
        "401 GET /v1/models",
    ] {
        assert!(result.contains(msg), "{result}");
    }
    assert!(!result.contains("wrong-key"));
    assert_eq!(
        f.client
            .get(format!("{}/admin/events", f.base))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(post("events/clear", json!({})).await.unwrap().status(), 200);
    let remaining = page(&f, "").await;
    assert_eq!(remaining["total"], 1);
    assert_eq!(remaining["entries"][0]["message"], "Logs cleared");
}

#[test]
fn logbook_redacts_generated_keys_in_messages_and_provider_fields_before_disk() {
    let dir = tempfile::tempdir().unwrap();
    let book = EventLogbook::open(dir.path());
    let secret = crate::gateway::native_keys::new_secret().unwrap();
    book.push(LogEvent {
        ts_ms: crate::gateway::native_keys::now_ms(),
        message: format!("sent {secret} with Bearer abc.def"),
        provider: Some(secret.clone()),
        ..Default::default()
    });
    let data = EventLogbook::open(dir.path()).export_ndjson(None, None);
    assert!(data.contains("[redacted]"));
    assert!(!data.contains(&secret));
    assert!(!data.contains("abc.def"));
}

#[test]
fn logbook_start_records_version_and_socket_only() {
    let events = EventLogbook::default();
    events.record_start("user:secret@host");
    events.record_start("127.0.0.1:14318");
    let rows = events.query(None, Some("gateway"), 5);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].message.contains(env!("CARGO_PKG_VERSION")));
    assert!(rows[0].message.contains("127.0.0.1:14318"));
}

#[tokio::test]
async fn analytics_markers_never_grant_admin_access() {
    let f = fixture().await;
    for (path, marker) in [
        ("events?level=error", "events"),
        ("events/export?format=json", "events"),
        ("state", "requests"),
        ("diagnostics?failures=999&baseline=-1", "requests"),
        ("request?id=a%2Fb", "requests"),
    ] {
        let reply = f
            .client
            .get(format!("{}/admin/{path}", f.base))
            .header("x-pg-analytics", marker)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 401, "{path}");
    }
}

#[tokio::test]
async fn live_log_cursor_drains_bursts_without_skipping_unread_rows() {
    let f = fixture().await;
    f.state.events.clear();
    for i in 0..6 {
        f.state.events.record("batch", format!("burst {i}"), 200);
    }
    let mut after = 0;
    for newest in [1, 3, 5] {
        let data = page(&f, &format!("after={after}&limit=2")).await;
        assert_eq!(data["more"], newest != 5);
        for i in 0..2 {
            let expected = format!("burst {}", newest - i);
            assert_eq!(data["entries"][i]["message"], expected);
            assert_eq!(data["events"][i]["message"], expected);
        }
        after = data["entries"][0]["id"].as_u64().unwrap();
    }
    assert_eq!(page(&f, &format!("after={after}")).await["total"], 0);
}

#[test]
fn webhook_errors_are_private_even_without_optional_provider_secrets() {
    let text = "failed at https://hooks.example/secret-webhook";
    assert_eq!(
        crate::gateway::native_diagnostics::redact(text),
        "failed at [redacted]"
    );
}

#[tokio::test]
async fn authenticated_event_filters_keep_chip_counts_and_match_literal_detail_text() {
    let f = fixture().await;
    let book = &f.state.events;
    book.clear();
    for (i, (level, tag, message)) in [
        ("info", "warp", "Frankfurt"),
        ("warning", "routes", "Paused"),
        ("error", "gateway", "Fixture 100x"),
        ("error", "gateway", "Fixture 100%"),
        ("error", "gateway", "Fixture end"),
    ]
    .into_iter()
    .enumerate()
    {
        book.push(LogEvent {
            ts_ms: 100 + i as u64,
            level: level.into(),
            tag: tag.into(),
            message: message.into(),
            provider: (i == 1).then(|| "direct".to_owned()),
            ..Default::default()
        });
    }
    let warn = page(&f, "q=DIRECT").await;
    assert_eq!(warn["total"], 1);
    assert_eq!(warn["entries"][0]["detail"]["provider"], "direct");
    assert_eq!(page(&f, "level=warn,error").await["total"], 4);
    assert_eq!(page(&f, "q=100%25").await["total"], 1);
    assert_eq!(page(&f, "from=105").await["total"], 0);
    let source = page(&f, "source=WARP").await;
    assert_eq!(source["entries"][0]["message"], "Frankfurt");
    assert_eq!(source["levels"], json!({"info":1,"warn":1,"error":3}));
    let path = format!(
        "{}/admin/events?level=ERROR,bad&source=Gateway&q=fixture&limit=2&after=1",
        f.base
    );
    let request = || f.client.get(&path).header("x-pg-analytics", "events");
    assert_eq!(request().send().await.unwrap().status(), 401);
    let result: Value = request()
        .bearer_auth("synthetic")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result["entries"].as_array().unwrap().len(), 2);
    assert_eq!(result["total"], 3);
    for row in result["entries"].as_array().unwrap() {
        assert_eq!(row["source"], "gateway");
        assert_eq!(row["level"], "error");
        assert!(row["id"].as_u64().unwrap() > 1);
    }
}
