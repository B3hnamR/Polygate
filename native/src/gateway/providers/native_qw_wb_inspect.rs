//! Real `inspect` and `capacity` handlers for QwenWork and WorkBuddy.
//! Mirrors `backend/providers/qwenwork/provider.ts` (`qwenInspect`, `qwenCapacity`)
//! and `backend/providers/workbuddy/provider.ts` (`inspectWorkbuddy`, `workbuddyCapacity`).
use super::native_exit_resolver;
use super::native_qw_wb_hubs::{
    QWEN_BASE, provider_base_override, wb_origin, with_qwen_client_headers,
};
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Map, Value, json};
use std::time::Duration;

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn err_json(st: StatusCode, msg: &str) -> Response {
    super::direct::json_response(st, json!({ "error": msg }))
}

fn qwen_usable(a: &Value, now: u64) -> bool {
    !a.get("paused").and_then(Value::as_bool).unwrap_or(false)
        && !a.get("disabled").and_then(Value::as_bool).unwrap_or(false)
        && !a.get("exceeded").and_then(Value::as_bool).unwrap_or(false)
        && a.get("credits").and_then(Value::as_f64) != Some(0.0)
        && a.get("cooldown").and_then(Value::as_u64).unwrap_or(0) <= now
}

fn wb_generation_kind(tags: &[Value]) -> &'static str {
    for t in tags {
        match t.as_str().map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
            "text-to-image" | "image-to-image" => return "image",
            "text-to-video" | "image-to-video" => return "video",
            _ => {}
        }
    }
    ""
}

fn wb_non_chat(id: &str, m: &Value, tags: &[Value]) -> bool {
    let lower = id.to_ascii_lowercase();
    if ["nes-", "completion-", "codewise-"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return true;
    }
    if m.get("maxOutputTokens")
        .and_then(Value::as_u64)
        .is_some_and(|n| n > 0 && n <= 256)
    {
        return true;
    }
    if !wb_generation_kind(tags).is_empty() {
        return true;
    }
    m.get("imageGeneration").and_then(Value::as_bool) == Some(true)
        || m.get("videoGeneration").and_then(Value::as_bool) == Some(true)
}

fn wb_eligible(a: &Value) -> bool {
    !a.get("paused").and_then(Value::as_bool).unwrap_or(false)
        && !a.get("disabled").and_then(Value::as_bool).unwrap_or(false)
}

pub(super) async fn handle_inspect(state: &StandaloneState, provider: &str, now: u64) -> Response {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base_ov = provider_base_override(&settings, provider);
    let route_id = settings
        .get(provider)
        .and_then(|p| p.get("routeId"))
        .and_then(Value::as_str);
    let exit = match native_exit_resolver::resolve_manual_exit(&settings, route_id, &state.proxies, now) {
        Ok((_, e)) => e,
        Err(e) => return err_json(StatusCode::BAD_GATEWAY, &e),
    };
    let mut catalog: Vec<Value> = Vec::new();
    let mut catalog_errors: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::<String>::new();
    let mut paid_by_account = std::collections::HashMap::<String, Vec<String>>::new();
    let mut account_updates: Vec<(String, Vec<String>, Map<String, Value>)> = Vec::new();
    let accounts: Vec<Value> = settings
        .get(provider)
        .and_then(|p| p.get("accounts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if accounts.is_empty() {
        return err_json(
            StatusCode::BAD_REQUEST,
            if provider == "qwenwork" {
                "Add or resume a QwenWork account first."
            } else {
                "Add or resume a WorkBuddy account to load models."
            },
        );
    }

    for a in &accounts {
        let ok = if provider == "qwenwork" {
            !a.get("paused").and_then(Value::as_bool).unwrap_or(false)
                && !a.get("disabled").and_then(Value::as_bool).unwrap_or(false)
        } else {
            wb_eligible(a)
        };
        if !ok {
            continue;
        }
        let uid = a
            .get("uid")
            .or_else(|| a.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let tok = a
            .get("token")
            .or_else(|| a.get("accessToken"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if tok.is_empty() {
            continue;
        }
        if provider == "qwenwork" {
            let base = base_ov.as_deref().unwrap_or(QWEN_BASE);
            let url = format!("{base}/api/desktop/chat-modes");
            if let Ok(req) = native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &url,
            ) && let Ok(resp) = with_qwen_client_headers(
                req.header("accept", "application/json")
                    .header("x-request-id", uuid::Uuid::new_v4().to_string())
                    .bearer_auth(tok),
            )
            .timeout(Duration::from_secs(15))
            .send()
            .await
                && resp.status().is_success()
                && let Ok(doc) = resp.json::<Value>().await
            {
                let rows = doc
                    .get("catalog")
                    .or_else(|| doc.pointer("/data/catalog"))
                    .and_then(Value::as_array);
                if let Some(rows) = rows {
                    let mut formats = Map::new();
                    let mut ids = Vec::new();
                    for row in rows {
                        if row.get("enable").and_then(Value::as_bool) == Some(false) {
                            continue;
                        }
                        let Some(id) = row.get("key").and_then(Value::as_str).filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let fmt = row
                            .get("format")
                            .and_then(Value::as_str)
                            .unwrap_or(if matches!(id, "qwen4-max" | "minimax-m4" | "minimax-m3.1-flash") {
                                "anthropic/messages"
                            } else {
                                "openai/chat-completions"
                            });
                        formats.insert(id.to_owned(), json!(fmt));
                        ids.push(id.to_owned());
                        if seen.insert(id.to_owned()) {
                            let name = row
                                .pointer("/i18n/display_name/en")
                                .and_then(Value::as_str)
                                .unwrap_or(id);
                            catalog.push(json!({
                                "id": id,
                                "name": name,
                                "format": fmt,
                                "region": if fmt == "anthropic/messages" { "Messages" } else { "Chat" },
                                "context_length": row.get("max_input_tokens").and_then(Value::as_u64).unwrap_or(0),
                                "maxOutput": row.get("max_output_tokens").and_then(Value::as_u64).unwrap_or(0),
                                "reasoning": row.get("is_reasoning").and_then(Value::as_bool).unwrap_or(true),
                                "tool_call": row.get("supports_tools").and_then(Value::as_bool).unwrap_or(true),
                                "vendor": "QwenWork",
                            }));
                        }
                    }
                    account_updates.push((uid, ids, formats));
                }
            }
        } else {
            let site = a.get("site").and_then(Value::as_str).unwrap_or("intl");
            let region = if site == "cn" { "cn" } else { "global" };
            let origin = wb_origin(site, base_ov.as_deref());
            let url = format!("{origin}/v3/config");
            let req = match native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &url,
            ) {
                Ok(r) => super::native_wb_headers::apply_catalog_headers(r, site, &uid, tok, super::native_wb_headers::account_device_token(a))
                    .timeout(Duration::from_secs(15)),
                Err(e) => {
                    catalog_errors.push(format!("{uid}: {e}"));
                    continue;
                }
            };
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    catalog_errors.push(format!("{uid}: {e}"));
                    continue;
                }
            };
            if !resp.status().is_success() {
                catalog_errors.push(format!("{uid}: /v3/config HTTP {}", resp.status().as_u16()));
                continue;
            }
            let doc = match resp.json::<Value>().await {
                Ok(d) => d,
                Err(e) => {
                    catalog_errors.push(format!("{uid}: /v3/config invalid JSON: {e}"));
                    continue;
                }
            };
            let code_err = doc.get("code").is_some_and(|c| {
                if let Some(n) = c.as_i64() {
                    n != 0
                } else if let Some(s) = c.as_str() {
                    let t = s.trim();
                    !t.is_empty()
                        && t != "0"
                        && !t.eq_ignore_ascii_case("ok")
                        && !t.eq_ignore_ascii_case("success")
                } else {
                    false
                }
            });
            if code_err {
                catalog_errors.push(format!("{uid}: /v3/config code {}", doc["code"]));
                continue;
            }
            {
                let models = doc
                    .pointer("/data/models")
                    .or_else(|| doc.get("models"))
                    .and_then(Value::as_array);
                let mut ids = Vec::new();
                let mut by_raw: Map<String, Value> = Map::new();
                if let Some(models) = models {
                    for m in models {
                        if m.get("disabled").and_then(Value::as_bool) == Some(true) {
                            continue;
                        }
                        let Some(raw_id) = m
                            .get("id")
                            .or_else(|| m.get("modelId"))
                            .or_else(|| m.get("model"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let tags: Vec<Value> = m
                            .get("tags")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if wb_non_chat(raw_id, m, &tags) {
                            continue;
                        }
                        let id = format!("{region}:{raw_id}");
                        ids.push(id.clone());
                        by_raw.insert(raw_id.to_owned(), m.clone());
                        let paid = ["paidVariantOf", "paid_variant_of"].iter()
                            .filter_map(|k| m[*k].as_str()).map(str::trim).find(|v| !v.is_empty());
                        if paid.is_some() {
                            paid_by_account.entry(uid.clone()).or_default().push(id.clone());
                        }
                        if seen.insert(id.clone()) {
                            catalog.push(json!({
                                "id": id,
                                "name": m.get("name").and_then(Value::as_str).unwrap_or(&id),
                                "paidVariantOf": paid,
                                "region": if region == "cn" { "CN" } else { "Global" },
                                "context_length": m.get("maxInputTokens").and_then(Value::as_u64).unwrap_or(0),
                                "maxOutput": m.get("maxOutputTokens").and_then(Value::as_u64).unwrap_or(0),
                                "reasoning": m.get("supportsReasoning").and_then(Value::as_bool).unwrap_or(false),
                                "tool_call": m.get("supportsToolCall").and_then(Value::as_bool).unwrap_or(false),
                                "vendor": m.get("vendor").and_then(Value::as_str).unwrap_or("WorkBuddy"),
                            }));
                        }
                    }
                }
                // Trial-banner models are absent from data.models but callable.
                let mut found_banners = false;
                if let Some(banners) = doc
                    .pointer("/data/productFeaturesConfig/ModelTrialBanner/banners")
                    .or_else(|| {
                        doc.pointer("/data/productFeaturesConfig/modelTrialBanner/banners")
                    })
                    .and_then(Value::as_array)
                {
                    for b in banners {
                        let Some(raw_id) = b
                            .get("modelId")
                            .or_else(|| b.get("modelID"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        if by_raw.contains_key(raw_id) {
                            continue;
                        }
                        found_banners = true;
                        let target = b
                            .get("targetModelId")
                            .and_then(Value::as_str)
                            .and_then(|t| by_raw.get(t));
                        let id = format!("{region}:{raw_id}");
                        ids.push(id.clone());
                        if seen.insert(id.clone()) {
                            let src = target;
                            catalog.push(json!({
                                "id": id,
                                "name": src.and_then(|m| m.get("name")).and_then(Value::as_str).unwrap_or(&id),
                                "region": if region == "cn" { "CN" } else { "Global" },
                                "context_length": src.and_then(|m| m.get("maxInputTokens")).and_then(Value::as_u64).unwrap_or(0),
                                "maxOutput": src.and_then(|m| m.get("maxOutputTokens")).and_then(Value::as_u64).unwrap_or(0),
                                "reasoning": src.and_then(|m| m.get("supportsReasoning")).and_then(Value::as_bool).unwrap_or(false),
                                "tool_call": src.and_then(|m| m.get("supportsToolCall")).and_then(Value::as_bool).unwrap_or(false),
                                "vendor": src.and_then(|m| m.get("vendor")).and_then(Value::as_str).unwrap_or("WorkBuddy"),
                                "trial": true,
                            }));
                        }
                    }
                }
                if models.is_some() || found_banners {
                    account_updates.push((uid, ids, Map::new()));
                }
            }
        }
    }

    if catalog.is_empty() && !catalog_errors.is_empty() {
        return err_json(StatusCode::BAD_GATEWAY, &catalog_errors.join("; "));
    }

    if !account_updates.is_empty()
        && let Some(arr) = settings
            .get_mut(provider)
            .and_then(|p| p.get_mut("accounts"))
            .and_then(Value::as_array_mut)
    {
        for (uid, ids, formats) in account_updates {
            if let Some(obj) = arr
                .iter_mut()
                .find(|a| a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str) == Some(&uid))
                .and_then(Value::as_object_mut)
            {
                if provider == "qwenwork" {
                    obj.insert("formats".into(), Value::Object(formats));
                } else {
                    obj.insert("models".into(), json!(ids));
                    obj.insert("paidModelIds".into(), json!(paid_by_account.remove(&uid).unwrap_or_default()));
                }
            }
        }
        if let Err(e) = crate::storage::save_settings(&state.backend.state_dir, settings.clone()) {
            return err_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("Failed to save catalog: {e}"),
            );
        }
    }

    let pool_accounts = settings
        .get(provider)
        .and_then(|p| p.get("accounts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let health = if provider == "qwenwork" {
        let usable = pool_accounts.iter().filter(|a| qwen_usable(a, now)).count();
        let disabled = pool_accounts
            .iter()
            .filter(|a| a.get("disabled").and_then(Value::as_bool).unwrap_or(false))
            .count();
        let total = pool_accounts.len();
        json!({
            "total": total,
            "usable": usable,
            "disabled": disabled,
            "creditsKnown": pool_accounts.iter().filter(|a| a.get("credits").is_some_and(|v| v.is_number())).count(),
        })
    } else {
        let eligible = pool_accounts.iter().filter(|a| wb_eligible(a)).count();
        let has_cn = catalog.iter().any(|m| m.get("region").and_then(Value::as_str) == Some("CN"));
        let has_global = catalog
            .iter()
            .any(|m| m.get("region").and_then(Value::as_str) == Some("Global"));
        json!({
            "total": pool_accounts.len(),
            "eligible": eligible,
            "hasCn": has_cn,
            "hasGlobal": has_global,
        })
    };

    let mut out = json!({
        "catalog": catalog,
        "health": health,
    });
    if !catalog_errors.is_empty()
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("warnings".into(), json!(catalog_errors));
    }
    ok_json(out)
}

pub(super) fn handle_capacity(state: &StandaloneState, provider: &str, model_id: &str, now: u64) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = settings
        .get(provider)
        .and_then(|p| p.get("accounts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = accounts.len();
    let available = if provider == "qwenwork" {
        accounts
            .iter()
            .filter(|a| {
                qwen_usable(a, now)
                    && (model_id.is_empty()
                        || a.get("formats")
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(model_id)))
            })
            .count()
    } else {
        accounts
            .iter()
            .filter(|a| {
                wb_eligible(a)
                    && a.get("credits").and_then(Value::as_f64) != Some(0.0)
                    && super::native_workbuddy_stream::wb_account_supports_model(a, model_id)
            })
            .count()
    };
    ok_json(json!({ "available": available, "total": total }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_non_chat_models() {
        let ok = json!({ "id": "deepseek-v4.1-flash", "maxOutputTokens": 8192 });
        assert!(!wb_non_chat("deepseek-v4.1-flash", &ok, &[]));
        assert!(wb_non_chat("nes-embed", &ok, &[]));
        assert!(wb_non_chat("completion-1", &ok, &[]));
        assert!(wb_non_chat("tiny", &json!({ "maxOutputTokens": 256 }), &[]));
        assert!(wb_non_chat("seedance-2.5", &ok, &[json!("text-to-video")]));
        assert!(wb_non_chat("hy-image", &ok, &[json!("text-to-image")]));
    }

    #[test]
    fn model_eligibility_matches_scheduler_rules() {
        use super::super::native_workbuddy_stream::wb_account_supports_model;
        let unsynced = json!({ "site": "cn" });
        assert!(wb_account_supports_model(&unsynced, "cn:glm-5"));
        assert!(!wb_account_supports_model(&unsynced, "global:glm-5"));

        let empty_models = json!({ "site": "intl", "models": [] });
        assert!(wb_account_supports_model(&empty_models, "global:glm-5"));

        let synced = json!({ "site": "cn", "models": ["cn:glm-5", "deepseek-v4.1-flash"] });
        assert!(wb_account_supports_model(&synced, "cn:glm-5"));
        assert!(wb_account_supports_model(&synced, "glm-5"));
        assert!(wb_account_supports_model(&synced, "cn:deepseek-v4.1-flash"));
        assert!(!wb_account_supports_model(&synced, "cn:other-model"));
        assert!(!wb_account_supports_model(&synced, "global:glm-5"));
    }
}