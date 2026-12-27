//! Route internal projections only for exact dashboard GETs. Client-supplied
//! markers never decide what the authenticated worker returns.
use super::{activity, events, http::Backend, responses};
use axum::{
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::Response,
};

pub(super) enum Dashboard {
    Usage(usize),
    Metrics { hours: i64, history: bool },
    Events { export: bool },
    Activity(activity::View),
}

impl Dashboard {
    pub(super) fn select(method: &Method, uri: &Uri, headers: &mut HeaderMap) -> Option<Self> {
        headers.remove("x-pg-analytics");
        if method != Method::GET {
            return None;
        }
        let query = |name: &str| {
            url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        let target = match uri.path() {
            "/admin/usage" => Self::Usage(query("days").and_then(|d| d.parse().ok()).unwrap_or(30)),
            "/admin/metrics" => Self::Metrics {
                hours: match query("range").as_deref() {
                    Some("1" | "1h") => 1,
                    Some("6" | "6h") => 6,
                    _ => 24,
                },
                history: query("view").as_deref() == Some("overview"),
            },
            "/admin/events" => Self::Events { export: false },
            "/admin/events/export" => Self::Events { export: true },
            path => Self::Activity(activity::View::route(path)?),
        };
        let marker = match &target {
            Self::Events { .. } => "events",
            Self::Activity(_) => "requests",
            _ => "1",
        };
        headers.insert("x-pg-analytics", HeaderValue::from_static(marker));
        Some(target)
    }

    pub(super) async fn respond(
        self,
        backend: &Backend,
        upstream: reqwest::Response,
        headers: HeaderMap,
    ) -> Result<Response, StatusCode> {
        match self {
            Self::Activity(view) => activity::respond(backend, view, upstream, headers).await,
            Self::Events { export } => events::respond(backend, export, upstream, headers).await,
            Self::Usage(days) => {
                responses::report(backend, true, days, 24, false, upstream, headers).await
            }
            Self::Metrics { hours, history } => {
                responses::report(backend, false, 30, hours, history, upstream, headers).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_reads_select_reports() {
        for (method, path, marker) in [
            (Method::GET, "/admin/state", Some("requests")),
            (Method::GET, "/admin/diagnostics", Some("requests")),
            (Method::GET, "/admin/request?id=demo", Some("requests")),
            (
                Method::GET,
                "/admin/events/export?format=json",
                Some("events"),
            ),
            (Method::GET, "/admin/metrics?range=1h", Some("1")),
            (Method::POST, "/admin/events", None),
            (Method::GET, "/admin/state/other", None),
            (Method::GET, "/v1/models", None),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("x-pg-analytics", HeaderValue::from_static("spoofed"));
            let selected = Dashboard::select(&method, &path.parse().unwrap(), &mut headers);
            assert_eq!(selected.is_some(), marker.is_some());
            assert_eq!(
                headers.get("x-pg-analytics").map(|v| v.to_str().unwrap()),
                marker
            );
        }
    }
}
