use super::responses;
use axum::{
    body::{Body, HttpBody},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
#[derive(Clone)]
pub(super) struct Backend {
    pub(super) address: String,
    pub(super) input_secret: String,
    pub(super) projection: String,
    pub(super) db: sqlx::SqlitePool,
    pub(super) url: String,
    pub(super) client: reqwest::Client,
}
pub(super) fn strip(headers: &mut HeaderMap) {
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}
pub(super) async fn dispatch(
    State(backend): State<Backend>,
    req: Request,
) -> std::result::Result<Response, StatusCode> {
    let (mut parts, body) = req.into_parts();
    if parts
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|v| {
            v != backend.address.as_str() && v != backend.address.replace("127.0.0.1", "localhost")
        })
    {
        return Err(StatusCode::FORBIDDEN);
    }
    if parts.uri.authority().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    if parts.method == "POST"
        && let Some(kind) = parts.uri.path().strip_prefix(super::normalize::PREFIX)
    {
        return Ok(
            super::normalize::handle(&backend.input_secret, &parts.headers, kind, body).await,
        );
    }
    parts.headers.remove("x-pg-input");
    if parts.method == "GET" {
        if let Some(asset) = super::assets::serve(parts.uri.path()) {
            if let Some(origin) = parts.headers.get(header::ORIGIN) {
                let expected = format!(
                    "http://{}",
                    parts.headers[header::HOST].to_str().unwrap_or_default()
                );
                if origin != expected.as_str() {
                    return Err(StatusCode::FORBIDDEN);
                }
            }
            return Ok(asset);
        }
        if parts.uri.path().starts_with("/assets/") {
            return Err(StatusCode::NOT_FOUND);
        }
    }
    let path = parts.uri.path_and_query().map_or("/", |v| v.as_str());
    strip(&mut parts.headers);
    let query = |name: &str| {
        url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let days = query("days")
        .and_then(|d| d.parse::<usize>().ok())
        .unwrap_or(30);
    let usage = parts.method == "GET" && parts.uri.path() == "/admin/usage";
    let metrics = parts.method == "GET" && parts.uri.path() == "/admin/metrics";
    let hours = match query("range").as_deref() {
        Some("1" | "1h") => 1,
        Some("6" | "6h") => 6,
        _ => 24,
    };
    let history = parts.method == "GET"
        && parts.uri.path() == "/admin/metrics"
        && query("view").as_deref() == Some("overview");
    let event_export = parts.uri.path() == "/admin/events/export";
    let events = parts.method == "GET" && (event_export || parts.uri.path() == "/admin/events");
    let activity = if parts.method == "GET" {
        super::activity::View::route(parts.uri.path())
    } else {
        None
    };
    parts.headers.remove("x-pg-analytics");
    if activity.is_some() {
        parts.headers.insert(
            "x-pg-analytics",
            header::HeaderValue::from_static("requests"),
        );
    }
    if events {
        parts
            .headers
            .insert("x-pg-analytics", header::HeaderValue::from_static("events"));
    }
    if usage || metrics {
        parts
            .headers
            .insert("x-pg-analytics", header::HeaderValue::from_static("1"));
    }
    let models = parts.method == "GET" && parts.uri.path() == "/v1/models";
    let count = parts.method == "POST" && parts.uri.path() == "/v1/messages/count_tokens";
    parts.headers.remove("x-pg-projection");
    let scrape = parts.method == "GET" && parts.uri.path() == "/metrics";
    let format = (parts.method == "POST")
        .then(|| crate::protocol::Format::route(parts.uri.path()))
        .flatten();
    if count || models || scrape || format.is_some() {
        parts.headers.insert(
            "x-pg-projection",
            backend
                .projection
                .parse()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
        );
    }
    let mut pending = Some(body);
    if count {
        parts.headers.remove(header::CONTENT_LENGTH);
    }
    let mut outbound = backend
        .client
        .request(parts.method, format!("{}{path}", backend.url))
        .headers(parts.headers);
    if !count && pending.as_ref().is_some_and(|b| !b.is_end_stream()) {
        let body = pending.take().unwrap();
        outbound = outbound.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let upstream = outbound.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut headers = upstream.headers().clone();
    if upstream.status() == StatusCode::OK {
        if let Some(format) = format
            && headers.contains_key("x-pg-reply")
        {
            return super::inference::convert(format, upstream, headers).await;
        }
        if let Some(view) = activity {
            return super::activity::respond(&backend, view, upstream, headers).await;
        }
        if events {
            return super::events::respond(&backend, event_export, upstream, headers).await;
        }
        if scrape {
            return responses::scrape(&backend, upstream, headers).await;
        }
        if models || count {
            return responses::api(models, pending, upstream, headers).await;
        }
        if usage || metrics {
            return responses::report(&backend, usage, days, hours, history, upstream, headers)
                .await;
        }
    }
    if let Some(csp) = headers.get_mut(header::CONTENT_SECURITY_POLICY)
        && let Ok(v) = csp.to_str()
    {
        *csp = v
            .replace(
                "connect-src 'self';",
                "connect-src 'self' ipc: http://ipc.localhost https://ipc.localhost;",
            )
            .parse()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    strip(&mut headers);
    let mut result = Response::builder()
        .status(upstream.status())
        .body(Body::from_stream(upstream.bytes_stream()))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    *result.headers_mut() = headers;
    Ok(result)
}
