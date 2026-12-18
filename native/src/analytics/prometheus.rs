use super::window::window;
use serde::Deserialize;
use sqlx::SqlitePool;

#[derive(Deserialize)]
pub struct ScrapeState {
    now: i64,
    uptime: u64,
    ready: bool,
    active: u64,
    waiting: u64,
    routes: u64,
    models: u64,
}

// Expose aggregate numeric values only. Keep keys, account labels and errors private.
pub async fn render(pool: &SqlitePool, state: ScrapeState) -> sqlx::Result<String> {
    let mut tx = pool.begin().await?;
    let m = window(&mut tx, 24, state.now).await?;
    tx.commit().await?;
    Ok(format!(
        r#"# HELP polygate_requests_24h Requests in the last 24 hours.
# TYPE polygate_requests_24h gauge
polygate_requests_24h{{result="success"}} {success}
polygate_requests_24h{{result="error"}} {errors}
# HELP polygate_tokens_24h Tokens in the last 24 hours.
# TYPE polygate_tokens_24h gauge
polygate_tokens_24h{{type="input"}} {input}
polygate_tokens_24h{{type="output"}} {output}
# HELP polygate_latency_ms Successful request latency over 24 hours.
# TYPE polygate_latency_ms gauge
polygate_latency_ms{{quantile="0.5"}} {p50}
polygate_latency_ms{{quantile="0.95"}} {p95}
polygate_latency_ms{{quantile="0.99"}} {p99}
# HELP polygate_requests_per_minute Requests in the last minute.
# TYPE polygate_requests_per_minute gauge
polygate_requests_per_minute {rpm}
# HELP polygate_queue Admission queue state.
# TYPE polygate_queue gauge
polygate_queue{{state="active"}} {active}
polygate_queue{{state="waiting"}} {waiting}
# HELP polygate_ready 1 when the gateway can serve requests.
# TYPE polygate_ready gauge
polygate_ready {ready}
# HELP polygate_models_ready Models that are not unavailable.
# TYPE polygate_models_ready gauge
polygate_models_ready {models}
# HELP polygate_routes_up Enabled routes that are not cooling down.
# TYPE polygate_routes_up gauge
polygate_routes_up {routes}
# HELP polygate_uptime_seconds Process uptime.
# TYPE polygate_uptime_seconds counter
polygate_uptime_seconds {uptime}
"#,
        success = m.n - m.errors,
        errors = m.errors,
        input = m.input,
        output = m.output,
        p50 = m.p50,
        p95 = m.p95,
        p99 = m.p99,
        rpm = m.rpm,
        active = state.active,
        waiting = state.waiting,
        ready = u8::from(state.ready),
        models = state.models,
        routes = state.routes,
        uptime = state.uptime
    ))
}
