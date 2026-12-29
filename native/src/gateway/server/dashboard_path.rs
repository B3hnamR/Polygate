use axum::{
    body::Body,
    extract::Request,
    http::{Method, StatusCode, header},
    response::Response,
};

pub(super) fn configured() -> String {
    normalize(&std::env::var("POLYGATE_DASHBOARD_PATH").unwrap_or_default()).to_owned()
}

fn normalize(raw: &str) -> &str {
    let path = raw.trim().strip_suffix('/').unwrap_or(raw.trim());
    if let Some(tail) = path.strip_prefix('/')
        && tail.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(&c))
        })
    {
        return path;
    }
    ""
}

pub(super) fn address(base: String, prefix: &str) -> String {
    if base.is_empty() || prefix.is_empty() {
        return base;
    }
    let root = base.trim_end_matches('/');
    if root.ends_with(prefix) {
        format!("{root}/")
    } else {
        format!("{root}{prefix}/")
    }
}

pub(super) struct Target {
    pub path: String,
    pub assets: bool,
    pub redirect: Option<Response>,
}

pub(super) fn resolve(req: &Request, prefix: &str) -> Target {
    let raw = req.uri().path();
    let mounted = raw
        .strip_prefix(prefix)
        .filter(|tail| tail.starts_with('/'));
    let redirect =
        if !prefix.is_empty() && (raw == prefix || (raw == "/" && req.method() == Method::GET)) {
            let query = req
                .uri()
                .query()
                .map(|q| format!("?{q}"))
                .unwrap_or_default();
            let status = if raw == prefix {
                StatusCode::MOVED_PERMANENTLY
            } else {
                StatusCode::FOUND
            };
            Some(
                Response::builder()
                    .status(status)
                    .header(header::LOCATION, format!("{prefix}/{query}"))
                    .body(Body::empty())
                    .expect("validated mount and URI"),
            )
        } else {
            None
        };
    Target {
        path: mounted.unwrap_or(raw).to_owned(),
        assets: mounted.is_some(),
        redirect,
    }
}

#[test]
fn mount_accepts_only_safe_segments() {
    for raw in [
        "polygate", "/a b", "/../x", "//x", "/x?y", "/", "/x//", "/a/./b", "/a/%2e",
    ] {
        assert_eq!(normalize(raw), "");
    }
    assert_eq!(normalize(" /my/panel/ "), "/my/panel");
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct TestPrefix(pub String);
