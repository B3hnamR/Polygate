use axum::{
    body::Body,
    http::{StatusCode, header},
    response::Response,
};
include!(concat!(env!("OUT_DIR"), "/assets.rs"));
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost https://ipc.localhost; frame-src 'self'; frame-ancestors 'none'";
pub fn serve(path: &str) -> Option<Response> {
    let path = if path == "/" { "/index.html" } else { path };
    let (mime, bytes) = lookup(path)?;
    let cache = if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Some(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, cache)
            .header(header::CONTENT_SECURITY_POLICY, CSP)
            .header(header::REFERRER_POLICY, "no-referrer")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(Body::from(bytes))
            .expect("fixed asset headers"),
    )
}
#[test]
fn serves_only_compiled_files() {
    let page = serve("/").unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let policy = page.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    for directive in ["default-src 'self'", "font-src 'self' data:", "frame-ancestors 'none'"] {
        assert!(policy.split(';').any(|entry| entry.trim() == directive));
    }
    assert!(serve("/theme-boot.js").is_some());
    assert!(serve("/../package.json").is_none());
    assert!(serve("/admin/state").is_none());
}
