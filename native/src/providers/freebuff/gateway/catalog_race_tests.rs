use super::*;
use axum::{Json, Router, routing::get};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

#[tokio::test]
async fn removed_freebuff_accounts_cannot_publish_late_catalogs() {
    let (dir, state, _, _) = crate::gateway::native_mcp_http::tests::fixture().await;
    let seen = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let wait = seen.clone();
    let resume = release.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/api/v1/freebuff/models",
        get(move || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            let seen = seen.clone();
            let release = release.clone();
            async move {
                if n != 1 {
                    seen.notify_one();
                    release.notified().await;
                }
                Json(
                    json!({"data":[{"id":if n==1{"current"}else{"obsolete"}},{"id":"unselected"}]}),
                )
            }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(socket, app).await;
    });
    let mut settings = crate::storage::load_settings(dir.path()).unwrap();
    settings["routes"] = json!([{"id":"direct","kind":"direct","enabled":true}]);
    settings["providers"] = json!([{"id":"freebuff","kind":"freebuff","enabled":true,"selected":["freebuff/current","obsolete"]}]);
    settings["freebuff"] =
        json!({"baseUrl":base,"routeId":"direct","accounts":[{"id":"a","token":"fixture"}]});
    let save = |s: &Value| {
        crate::storage::update_settings(dir.path(), |current| {
            current["routes"] = s["routes"].clone();
            current["providers"] = s["providers"].clone();
            current["freebuff"] = s["freebuff"].clone();
            Ok::<(), ()>(())
        })
        .unwrap()
        .unwrap()
    };
    save(&settings);
    for newer in [true, false] {
        let old = state.clone();
        let pending = tokio::spawn(async move { catalog_refresh(&old, &json!({}), 1).await });
        tokio::time::timeout(std::time::Duration::from_secs(3), wait.notified())
            .await
            .unwrap();
        let before = settings.clone();
        settings["freebuff"]["accounts"] = json!([]);
        save(&settings);
        if newer {
            save(&before);
            let fresh = catalog_refresh(&state, &json!({}), 2).await;
            assert_eq!(fresh.status(), StatusCode::OK);
        }
        resume.notify_one();
        let reply = pending.await.unwrap();
        let bytes = axum::body::to_bytes(reply.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["ok"],
            false
        );
        assert_eq!(
            state.providers.freebuff.cached_models(),
            ["current", "unselected"]
        );
        assert!(state.models.get("freebuff/current").is_some());
        assert!(state.models.get("freebuff/obsolete").is_none());
        assert!(state.models.get("freebuff/unselected").is_none());
    }
}
