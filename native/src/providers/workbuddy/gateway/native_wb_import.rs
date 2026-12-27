//! WorkBuddy JSON account import handler (split out of `native_qw_wb_live.rs`).
//! Supports pasted arrays, `{accounts:[...]}`, single account objects, and desktop `auth.json`.
use super::native_qw_wb_hubs::{
    err_json, ok_json, parse_expiry_ms, save_and_sync, upsert_account_preserving, valid_uid,
};
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};

fn apply_import(settings: &mut Value, text: &str) -> Result<(usize, usize, usize), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Paste JSON account data to import.".to_owned());
    }
    let parsed: Value =
        serde_json::from_str(trimmed).map_err(|_| "Invalid JSON payload.".to_owned())?;
    let items: Vec<Value> = if let Some(a) = parsed.as_array() {
        a.clone()
    } else if let Some(a) = parsed.get("accounts").and_then(Value::as_array) {
        a.clone()
    } else if parsed.is_object() {
        vec![parsed]
    } else {
        Vec::new()
    };
    let mut imported = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    for item in items {
        let auth = item.get("auth").unwrap_or(&Value::Null);
        let account = item.get("account").unwrap_or(&Value::Null);
        let raw_uid = item
            .get("uid")
            .or_else(|| item.get("user_id"))
            .or_else(|| item.get("id"))
            .or_else(|| account.get("uid"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let tok = item
            .get("token")
            .or_else(|| item.get("accessToken"))
            .or_else(|| auth.get("accessToken"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !valid_uid(raw_uid) || tok.is_empty() {
            skipped += 1;
            continue;
        }
        let declared_site = item
            .get("site")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "intl" | "cn" | "workbuddy"));
        let domain = item
            .get("domain")
            .or_else(|| auth.get("domain"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let realm = item
            .get("realm")
            .or_else(|| auth.get("realm"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let site = declared_site.unwrap_or_else(|| {
            if raw_uid.starts_with("cn:")
                || domain.contains("workbuddy.cn")
                || domain.ends_with("codebuddy.cn")
                || realm == "cn"
                || realm.starts_with("cn:")
            {
                "cn"
            } else if domain.contains("codebuddy.ai") {
                "intl"
            } else if domain.contains("workbuddy.ai") {
                "workbuddy"
            } else {
                "intl"
            }
        });
        let uid = if raw_uid.starts_with("cn:") || raw_uid.starts_with("global:") {
            raw_uid.to_owned()
        } else if site == "cn" {
            format!("cn:{raw_uid}")
        } else {
            format!("global:{raw_uid}")
        };
        let existed = settings
            .get("workbuddy")
            .and_then(|p| p.get("accounts"))
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter().any(|a| {
                    a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                        == Some(uid.as_str())
                })
            });
        let name = item
            .get("name")
            .or_else(|| item.get("nickname"))
            .or_else(|| account.get("nickname"))
            .or_else(|| account.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&uid);
        let acct = json!({
            "id": uid,
            "uid": uid,
            "name": name,
            "site": site,
            "token": tok,
            "refresh": item.get("refreshToken").or_else(|| item.get("refresh")).or_else(|| auth.get("refreshToken")).and_then(Value::as_str).unwrap_or(""),
            "expires": parse_expiry_ms(item.get("expiresAt").or_else(|| item.get("expires")).or_else(|| auth.get("expiresAt")), 86_400_000),
            "deviceToken": item.get("deviceToken").or_else(|| item.get("device_token")).or_else(|| auth.get("deviceToken")).or_else(|| auth.get("device_token")).and_then(Value::as_str).unwrap_or(""),
            "group": item.get("group").and_then(Value::as_str).unwrap_or(""),
            "remark": item.get("remark").and_then(Value::as_str).unwrap_or(""),
            "paused": false,
            "disabled": item.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            "credits": Value::Null,
            "total": Value::Null,
            "history": [],
        });
        upsert_account_preserving(settings, "workbuddy", &uid, acct);
        if existed {
            updated += 1;
        } else {
            imported += 1;
        }
    }
    if imported == 0 && updated == 0 {
        return Err("No valid WorkBuddy accounts found in payload.".to_owned());
    }
    Ok((imported, updated, skipped))
}

pub(super) fn handle_import(state: &StandaloneState, mut settings: Value, val: &Value) -> Response {
    let text = val.get("text").and_then(Value::as_str).unwrap_or("");
    let (imported, updated, skipped) = match apply_import(&mut settings, text) {
        Ok(counts) => counts,
        Err(msg) => return err_json(StatusCode::BAD_REQUEST, &msg),
    };
    if let Err(r) = save_and_sync(state, "workbuddy", settings) {
        return r;
    }
    ok_json(json!({ "ok": true, "imported": imported, "updated": updated, "skipped": skipped }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_reimport_preserves_refresh_device_token_and_models() {
        let mut settings = json!({});
        let initial = r#"{
            "auth": {
                "accessToken": "at-1",
                "refreshToken": "rt-1",
                "deviceToken": "dev-1",
                "expiresAt": 1800000000,
                "domain": "www.codebuddy.cn"
            },
            "account": { "uid": "u-keep", "nickname": "Keep Me" }
        }"#;
        assert_eq!(apply_import(&mut settings, initial).unwrap(), (1, 0, 0));
        settings["workbuddy"]["accounts"][0]["models"] = json!(["cn:glm-5"]);

        let partial = r#"{
            "uid": "cn:u-keep",
            "accessToken": "at-2"
        }"#;
        assert_eq!(apply_import(&mut settings, partial).unwrap(), (0, 1, 0));
        let acct = &settings["workbuddy"]["accounts"][0];
        assert_eq!(acct["token"], "at-2");
        assert_eq!(acct["refresh"], "rt-1");
        assert_eq!(acct["deviceToken"], "dev-1");
        assert_eq!(acct["models"], json!(["cn:glm-5"]));
    }
}
