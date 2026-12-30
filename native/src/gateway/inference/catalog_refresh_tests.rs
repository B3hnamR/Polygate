use super::*;
use axum::{Json, Router, routing::get};
use serde_json::json;
use tokio::net::TcpListener;

#[tokio::test]
async fn kilo_refresh_reconciles_only_successful_catalogs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/error/models",get(||async {axum::http::StatusCode::SERVICE_UNAVAILABLE}))
        .route("/broken/models",get(||async {Json(json!({"data":[{"id":"new","isFree":true},{"id":null,"isFree":true}]}))}))
        .route("/empty/models",get(||async {Json(json!({"data":[]}))}))
        .route("/success/models",get(||async {Json(json!({"data":[
            {"id":"current","isFree":true},{"id":"new","isFree":true},{"id":"paid","isFree":false}
        ]}))}));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let models = ModelRegistry::default();
    for (provider, id) in [("kilo", "old"), ("kilo", "current"), ("other", "keep")] {
        models.upsert(ModelRecord {
            id: format!("{provider}/{id}"),
            provider_id: provider.into(),
            upstream_id: id.into(),
            state: ModelState::Available,
            priority: 7,
            latency: 12,
            ..Default::default()
        });
    }
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let exit = Exit::Direct {};
    for case in ["error", "broken"] {
        let error = sync_kilo_models_via_exit(
            &client,
            &exit,
            &models,
            &format!("{base}/{case}"),
            None,
            &[],
        )
        .await
        .unwrap_err();
        assert!(
            error.contains(if case == "broken" {
                "invalid_entry"
            } else {
                "503"
            }),
            "{error}"
        );
        assert_eq!(models.get("kilo/old").unwrap().state, ModelState::Available);
        assert!(models.get("kilo/new").is_none());
    }
    let url = format!("{base}/success");
    assert_eq!(
        sync_kilo_models_via_exit(&client, &exit, &models, &url, None, &[])
            .await
            .unwrap(),
        2
    );
    let current = models.get("kilo/current").unwrap();
    assert_eq!(
        (current.priority, current.latency, current.state),
        (7, 12, ModelState::Available)
    );
    assert_eq!(models.get("kilo/new").unwrap().state, ModelState::Unchecked);
    assert!(models.get("kilo/paid").is_none());
    assert!(models.get("kilo/old").is_none());
    models.record_outcome("kilo/old", 200, false, true, 0, 0.0, 100);
    assert!(models.get("kilo/old").is_none());
    for id in ["current", "kilo/current"] {
        assert_eq!(
            sync_kilo_models_via_exit(&client, &exit, &models, &url, None, &[id.into()])
                .await
                .unwrap(),
            1
        );
        assert!(models.get("kilo/new").is_none());
        assert!(models.get("kilo/current").is_some());
    }
    assert_eq!(
        sync_kilo_models_via_exit(
            &client,
            &exit,
            &models,
            &format!("{base}/empty"),
            None,
            &["current".into()]
        )
        .await
        .unwrap(),
        0
    );
    assert_eq!(models.all().len(), 1);
    assert!(models.get("other/keep").is_some());
    // A completion arriving after retirement must not reinsert the old model.
    models.record_outcome("kilo/current", 200, false, true, 0, 0.0, 100);
    assert!(models.get("kilo/current").is_none());
    sync_kilo_models_via_exit(&client, &exit, &models, &url, None, &[])
        .await
        .unwrap();
    let restored = models.get("kilo/current").unwrap();
    assert_eq!(restored.state, ModelState::Unchecked);
    assert_eq!(restored.latency, 0);
    assert_ne!(restored.priority, current.priority);
    server.abort();
}

#[tokio::test]
async fn compatible_omissions_keep_recent_success_and_revive_absent_models() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/all/models",
            get(|| async {
                Json(json!({"data":[{"id":"a","name":"A","context_length":32000},"b"]}))
            }),
        )
        .route(
            "/part/models",
            get(|| async { Json(json!({"data":[{"id":"a"}]})) }),
        )
        .route("/empty/models", get(|| async { Json(json!({"data":[]})) }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let models = ModelRegistry::default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let sync = async |path: &str, manual: &[String]| {
        sync_openai_compat_models_via_exit(
            &client,
            &Exit::Direct {},
            &models,
            "remote",
            &format!("{base}/{path}"),
            None,
            None,
            Some(manual),
        )
        .await
    };
    assert_eq!(sync("all", &[]).await.unwrap(), 2);
    let mut a = models.get("remote/a").unwrap();
    assert_eq!((a.name.as_str(), a.context), ("A", 32000));
    a.priority = 7;
    models.upsert(a);
    assert!(
        sync("empty", &[])
            .await
            .unwrap_err()
            .contains("empty catalog")
    );
    for id in ["remote/a", "remote/b"] {
        assert_eq!(models.get(id).unwrap().state, ModelState::Unchecked);
    }
    sync("part", &[]).await.unwrap();
    let b = || models.get("remote/b").unwrap();
    assert_eq!(b().state, ModelState::Unavailable);
    assert!(b().error.unwrap().contains("Absent"));
    assert_eq!(models.get("remote/a").unwrap().priority, 7);
    sync("all", &[]).await.unwrap();
    assert_eq!(b().state, ModelState::Unchecked);
    assert!(b().error.is_none());
    let now = crate::gateway::native_keys::now_ms();
    for (age, expected) in [
        (0, ModelState::Available),
        (8 * 86_400_000, ModelState::Unavailable),
    ] {
        let mut row = b();
        row.state = ModelState::Available;
        row.checked_at = now - age;
        models.upsert(row);
        sync("part", &[]).await.unwrap();
        assert_eq!(b().state, expected);
        if age == 0 {
            assert!(b().error.is_none());
        }
    }
    sync("all", &[]).await.unwrap();
    assert_eq!(sync("no-catalog", &["custom".into()]).await.unwrap(), 1);
    assert!(models.get("remote/custom").is_some());
    assert_eq!(b().state, ModelState::Unchecked);
    assert!(
        sync("no-catalog", &[])
            .await
            .unwrap_err()
            .contains("Catalog HTTP 404")
    );
    assert_eq!(models.all().len(), 3);
    server.abort();
}

#[test]
fn refresh_keeps_learned_limits_and_ranking_without_freezing_advertised_limits() {
    let models = ModelRegistry::default();
    let row = |output| ModelRecord {
        id: "sample/old".into(),
        provider_id: "sample".into(),
        upstream_id: "old".into(),
        priority: 50,
        score: 70,
        output,
        ..Default::default()
    };
    models.upsert(row(0));
    models.learn_output("sample/old", "old", 4096);
    for (advertised, expected) in [(8192, 4096), (1024, 1024), (8192, 4096)] {
        let mut next = row(advertised);
        next.priority = 100;
        next.score = 20;
        models
            .publish_compatible("sample", vec![next], &[], true, 0)
            .unwrap();
        let m = models.get("sample/old").unwrap();
        assert_eq!(
            (m.priority, m.score, m.output, m.learned_output),
            (50, 70, expected, 4096)
        );
    }
    models.upsert(row(4096));
    models.refresh(row(8192));
    assert_eq!(models.get("sample/old").unwrap().output, 8192);
}

#[tokio::test]
async fn overlapping_discoveries_and_dashboard_edits_discard_stale_responses() {
    use crate::gateway::native_protocol_tests::fixture;
    use std::sync::Arc;
    use tokio::sync::Notify;
    let f = fixture().await;
    let models = &f.state.models;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (a, b) = (entered.clone(), release.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/slow/models",
            get(move || async move {
                a.notify_one();
                b.notified().await;
                Json(json!({"data":[{"id":"stale"},{"id":"text","maxOutput":8192}]}))
            }),
        )
        .route(
            "/fast/models",
            get(|| async { Json(json!({"data":["latest"]})) }),
        )
        .route(
            "/invalid/models",
            get(|| async { Json(json!({"data":[null,{}]})) }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let sync = async |path: &str| {
        sync_openai_compat_models_via_exit(
            &f.state.backend.client,
            &Exit::Direct {},
            models,
            "oa",
            &format!("{base}/{path}"),
            None,
            None,
            None,
        )
        .await
    };
    let original = models.get("oa/text").unwrap();
    assert!(sync("invalid").await.unwrap_err().contains("empty catalog"));
    assert_eq!(models.get("oa/text").unwrap().state, original.state);
    for action in ["edit", "newer", "route", "delete"] {
        let change = async {
            entered.notified().await;
            match action {
                "newer" => assert_eq!(sync("fast").await.unwrap(), 1),
                "delete" => {
                    models.remove_provider("oa");
                }
                _ => {
                    let mut patch = json!({"id":"oa","kind":"openai","name":"Fixture","baseUrl":format!("{base}/slow")});
                    if action == "edit" {
                        patch["selected"] = json!(["text"]);
                    } else {
                        patch["routes"] = json!({"ids":["direct"]});
                    }
                    let res = f
                        .client
                        .post(format!("{}/admin/providers", f.base))
                        .bearer_auth("synthetic")
                        .json(&patch)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(res.status(), 200, "{}", res.text().await.unwrap());
                }
            }
            release.notify_one();
        };
        let (result, _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(sync("slow"), change)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), 0);
        assert!(models.get("oa/stale").is_none());
        if action == "edit" {
            assert_eq!(models.get("oa/text").unwrap().state, original.state);
        }
        if action == "newer" {
            assert!(models.get("oa/latest").is_some());
        }
        if action == "delete" {
            assert!(models.get("oa/text").is_none());
        }
    }
    models.upsert(original);
    let learn = async {
        entered.notified().await;
        models.learn_output("oa/text", "text", 1024);
        models.upsert(ModelRecord {
            id: "oa/old".into(),
            provider_id: "oa".into(),
            upstream_id: "old".into(),
            state: ModelState::Available,
            checked_at: crate::gateway::native_keys::now_ms(),
            ..Default::default()
        });
        release.notify_one();
    };
    let (result, _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(sync("slow"), learn)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), 2);
    assert_eq!(models.get("oa/text").unwrap().output, 1024);
    assert_eq!(models.get("oa/old").unwrap().state, ModelState::Available);
    assert!(models.get("oa/stale").is_some());
    server.abort();
}

#[tokio::test]
async fn provider_edit_during_earlier_fetch_skips_the_queued_request() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;
    let f = crate::gateway::native_protocol_tests::fixture().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let hits = Arc::new(AtomicUsize::new(0));
    let (a, b, count) = (entered.clone(), release.clone(), hits.clone());
    let app = Router::new()
        .route(
            "/one/models",
            get(move || async move {
                a.notify_one();
                b.notified().await;
                Json(json!({"data":["current"]}))
            }),
        )
        .route(
            "/two/models",
            get(move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                Json(json!({"data":["stale"]}))
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let settings = json!({"enabled":true,"routeId":"direct","routes":[{"id":"direct","kind":"direct","enabled":true}],"providers":[
        {"id":"one","enabled":true,"kind":"openai","baseUrl":format!("{base}/one")},
        {"id":"oa","enabled":true,"kind":"openai","baseUrl":format!("{base}/two")}
    ]});
    crate::storage::save_settings(&f.state_dir, settings.clone()).unwrap();
    let change = async {
        entered.notified().await;
        let response = f
            .client
            .post(format!("{}/admin/providers", f.base))
            .bearer_auth("synthetic")
            .json(&json!({"id":"oa","kind":"openai","name":"Edited","enabled":false}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        release.notify_one();
    };
    let st = &f.state;
    let run = sync_from_settings(
        &st.backend.client,
        &st.providers,
        &st.models,
        &st.proxies,
        &settings,
        None,
        100,
    );
    let ((total, errors), _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(run, change)
    })
    .await
    .unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(total, 1);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(st.models.get("one/current").is_some());
    assert!(st.models.get("oa/stale").is_none());
    server.abort();
}

#[tokio::test]
async fn incomplete_compatible_pages_cannot_retire_models_and_picker_bounds_are_independent() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let edge = "🌐".repeat(99) + "a";
    let long = format!("{edge}b");
    let ids = json!({"models":[long,edge,{"id":edge}]});
    let app = Router::new()
        .route(
            "/partial/models",
            get(|| async { Json(json!({"data":["visible"],"has_more":true})) }),
        )
        .route(
            "/link/models",
            get(|| async {
                (
                    [("link", "<https://fixture.invalid>; rel=\"next\"")],
                    Json(json!({"data":["visible"]})),
                )
            }),
        )
        .route(
            "/bad/models",
            get(|| async {
                Json(json!({"models":[null,{"id":" "},{"id":1},{"id":"valid","name":"Valid"}]}))
            }),
        )
        .route(
            "/invalid/models",
            get(|| async { Json(json!({"data":{"error":true},"models":["ignored"]})) }),
        )
        .route(
            "/empty/models",
            get(|| async { Json(json!({"data":[],"models":["ignored"]})) }),
        )
        .route("/ids/models", get(move || async move { Json(ids) }));
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = async |path: &str| {
        client
            .get(format!("{base}/{path}/models"))
            .send()
            .await
            .unwrap()
    };
    for (path, id) in [
        ("bad", "valid"),
        ("partial", "visible"),
        ("link", "visible"),
    ] {
        assert_eq!(
            compatible_page::picker(read(path).await).await.unwrap(),
            [id]
        );
        for selected in [vec![], vec!["old".into(), id.to_owned(), "manual".into()]] {
            let models = ModelRegistry::default();
            models.upsert(ModelRecord {
                id: "p/old".into(),
                upstream_id: "old".into(),
                provider_id: "p".into(),
                state: ModelState::Available,
                ..Default::default()
            });
            let n = sync_openai_compat_models_via_exit(
                &client,
                &Exit::Direct {},
                &models,
                "p",
                &format!("{base}/{path}"),
                None,
                Some(&selected),
                Some(&["manual".into()]),
            )
            .await
            .unwrap();
            assert_eq!(n, 2);
            assert_eq!(models.get("p/old").unwrap().state, ModelState::Available);
            assert!(models.get("p/manual").is_some());
            let found = models.get(&format!("p/{id}")).unwrap();
            if path == "bad" {
                assert_eq!(found.name, "Valid");
            }
        }
    }
    assert!(
        compatible_page::picker(read("invalid").await)
            .await
            .is_err()
    );
    let models = ModelRegistry::default();
    let sync = async |path: &str, manual: &[String]| {
        sync_openai_compat_models_via_exit(
            &client,
            &Exit::Direct {},
            &models,
            "p",
            &format!("{base}/{path}"),
            None,
            None,
            Some(manual),
        )
        .await
    };
    assert!(
        sync("invalid", &[])
            .await
            .unwrap_err()
            .contains("no model list")
    );
    assert_eq!(sync("invalid", &["manual".into()]).await.unwrap(), 1);
    assert_eq!(sync("empty", &["manual".into()]).await.unwrap(), 1);
    assert!(models.get("p/ignored").is_none());
    let page = compatible_page::read(read("empty").await).await.unwrap();
    assert!(page.complete && page.rows.is_empty());
    assert_eq!(
        compatible_page::picker(read("ids").await).await.unwrap(),
        std::slice::from_ref(&edge)
    );
    assert_eq!(
        compatible_page::read(read("ids").await)
            .await
            .unwrap()
            .rows
            .len(),
        3
    );
    assert_eq!(sync("ids", &["manual".into()]).await.unwrap(), 3);
    for id in [edge, long] {
        assert!(models.get(&format!("p/{id}")).is_some());
    }
    task.abort();
}

#[test]
fn bulk_deletion_invalidates_pending_checks_and_allows_new_discovery() {
    let models = ModelRegistry::default();
    let row = ModelRecord {
        id: "removed/model".into(),
        provider_id: "removed".into(),
        upstream_id: "model".into(),
        ..Default::default()
    };
    models.upsert(row.clone());
    let pending = models.get(&row.id).unwrap();
    let old = models.refreshes.begin("removed");
    assert_eq!(models.remove_provider("removed"), 1);
    let insert = || Ok(models.replace_catalog("removed", vec![row.clone()]));
    assert_eq!(old.publish(insert).unwrap(), 0);
    models.record_current_probe(&pending, 200, 1, true, None, 2);
    assert!(models.get(&row.id).is_none());
    let fresh = models.refreshes.begin("removed");
    assert_eq!(fresh.publish(insert).unwrap(), 1);
    assert_eq!(models.get(&row.id).unwrap().state, ModelState::Unchecked);
}

#[tokio::test]
async fn explicit_extra_ids_survive_restricted_discovery_without_overwriting_selected_metadata() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/models",
        get(|| async {
            Json(json!({"data":[
                {"id":"a","name":"Advertised","context_length":8192},
                {"id":"b","name":"Unselected"},"c","d"
            ]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let models = ModelRegistry::default();
    for (url, count) in [(base.as_str(), 3), ("", 2)] {
        let n = sync_openai_compat_models_via_exit(
            &client,
            &Exit::Direct {},
            &models,
            "p",
            url,
            None,
            Some(&["a".into(), "c".into()]),
            Some(&["a".into(), "b".into(), "b".into()]),
        )
        .await
        .unwrap();
        assert_eq!(n, count);
        assert!(models.get("p/d").is_none());
        assert_eq!(models.get("p/b").unwrap().name, "b");
        if !url.is_empty() {
            let a = models.get("p/a").unwrap();
            assert_eq!(a.name, "Advertised");
            assert_eq!(a.context, 8192);
            assert!(models.get("p/c").is_some());
        }
    }
    server.abort();
}

#[tokio::test]
async fn workbuddy_selection_keeps_basic_models_and_requires_opt_in_for_paid_variants() {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let models = ModelRegistry::default();
    let providers = ProviderRegistry::default();
    let proxies = super::super::proxy_pool::ProxyPool::default();
    for (selected, basic, paid) in [
        (None, true, false),
        (Some(json!([])), true, false),
        (Some(json!(["b"])), false, true),
        (Some(json!(["unknown"])), false, false),
    ] {
        let mut settings = json!({"providers":[{"id":"workbuddy","enabled":true}],
            "workbuddy":{"accounts":[{"models":["a","b"],"paidModelIds":["b"]}]}});
        if let Some(selected) = selected {
            settings["providers"][0]["selected"] = selected;
        }
        let (count, errors) =
            sync_from_settings(&client, &providers, &models, &proxies, &settings, None, 1).await;
        assert!(errors.is_empty());
        assert_eq!(count, usize::from(basic) + usize::from(paid));
        assert_eq!(models.get("workbuddy/a").is_some(), basic);
        assert_eq!(models.get("workbuddy/b").is_some(), paid);
    }
}

#[tokio::test]
async fn qwen_selection_keeps_advertised_windows_and_ignores_duplicate_choices() {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let models = ModelRegistry::default();
    let providers = ProviderRegistry::default();
    let proxies = super::super::proxy_pool::ProxyPool::default();
    let a = QWENWORK_FALLBACK_MODELS[0];
    let b = QWENWORK_FALLBACK_MODELS[1];
    for (selected, count) in [
        (json!([]), QWENWORK_FALLBACK_MODELS.len()),
        (json!([b.0, a.0, b.0]), 2),
        (json!([a.0]), 1),
    ] {
        let settings = json!({"providers":[{"id":"qwenwork","enabled":true,"selected":selected}],
            "qwenwork":{"accounts":[{"enabled":true}]}});
        let (n, errors) =
            sync_from_settings(&client, &providers, &models, &proxies, &settings, None, 1).await;
        assert!(errors.is_empty());
        assert_eq!(n, count);
        let first = models.get(&format!("qwenwork/{}", a.0)).unwrap();
        assert_eq!(
            (first.name.as_str(), first.context, first.reasoning),
            (a.1, a.2, a.3)
        );
        assert_eq!(
            models.get(&format!("qwenwork/{}", b.0)).is_some(),
            count > 1
        );
    }
}
