//! Shared page validation for compatible provider discovery and the picker.
use serde_json::Value;
use std::sync::LazyLock;

pub(super) struct Page {
    pub rows: Vec<Value>,
    pub complete: bool,
}

pub(super) fn model_id(entry: &Value) -> Option<&str> {
    entry
        .get("id")
        .unwrap_or(entry)
        .as_str()
        .filter(|s| !s.trim().is_empty())
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub(super) async fn read(reply: reqwest::Response) -> Result<Page, String> {
    static NEXT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i);\s*rel\s*=\s*(?:"[^"]*\bnext\b[^"]*"|next\b)"#).unwrap()
    });
    let linked = reply
        .headers()
        .get_all("link")
        .iter()
        .any(|h| h.to_str().map_or(true, |s| NEXT.is_match(s)));
    let bytes = reply
        .bytes()
        .await
        .map_err(|_| "Could not read the model list")?;
    let mut doc: Value =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
            .map_err(|_| "Invalid catalog response")?;
    let partial = linked
        || [
            "has_more",
            "hasMore",
            "next_page",
            "next_cursor",
            "nextPageToken",
            "next",
        ]
        .iter()
        .any(|k| truthy(&doc[*k]));
    let key = if truthy(&doc["data"]) {
        "data"
    } else {
        "models"
    };
    let rows = doc
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .ok_or("Catalog response has no model list")?;
    let complete = !partial && rows.iter().all(|row| model_id(row).is_some());
    Ok(Page { rows, complete })
}

pub(in crate::gateway) async fn picker(reply: reqwest::Response) -> Result<Vec<String>, String> {
    let page = read(reply).await?;
    let mut ids = page
        .rows
        .iter()
        .filter_map(model_id)
        .filter(|id| id.encode_utf16().count() < 200)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

#[tokio::test]
async fn compatible_pages_distinguish_next_and_previous_links_without_following_them() {
    for (link, complete) in [
        (r#"</other>; rel="next""#, false),
        ("</last>; rel=last, </2>; rel=next", false),
        (r#"</1>; rel="prev""#, true),
    ] {
        let reply = axum::http::Response::builder()
            .header("link", link)
            .body(r#"{"models":["m"]}"#)
            .unwrap();
        let page = read(reply.into()).await.unwrap();
        assert_eq!(page.complete, complete);
        assert_eq!(page.rows, vec![Value::from("m")]);
    }
}
