//! Cloudflare Mail Worker `/inbox` probe with retries, strict array validation,
//! `workers.dev` block detection, delivery fingerprint/verification, secret scrubbing,
//! paginated CF listing, and catch-all routing conflict confirmation
//! (ported from `backend/providers/zai/mail.ts`).
use super::compatible_exit::Exit;
use super::native_mail_worker::{MailEndpoints, cf_headers, cf_request, resolve_account_id};
use super::zai_mail_http::{self, Transport};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// Exact SHA-256 delivery fingerprint matching `backend/providers/zai/mail.ts:89-94`.
pub fn delivery_fingerprint(mail: &Value, domain: &Value) -> String {
    let s = |obj: &Value, k: &str| {
        obj.get(k)
            .and_then(Value::as_str)
            .map(|v| json!(v))
            .unwrap_or(Value::Null)
    };
    let enabled = domain
        .get("enabled")
        .and_then(Value::as_bool)
        .map(|b| json!(b))
        .unwrap_or(Value::Null);
    let tuple = json!([
        s(domain, "domain"),
        enabled,
        s(domain, "zoneId"),
        s(domain, "catchAllTag"),
        s(domain, "routingStatus"),
        s(mail, "workerName"),
        s(mail, "cfAccountId"),
        s(mail, "cfAuthMode"),
        s(mail, "cfEmail"),
        s(mail, "cfApiToken"),
        s(mail, "cfGlobalKey"),
        s(mail, "inboxUrl"),
        s(mail, "inboxSecret"),
    ]);
    let bytes = serde_json::to_vec(&tuple).unwrap_or_default();
    let d = digest(&SHA256, &bytes);
    let mut out = String::with_capacity(d.as_ref().len() * 2);
    for b in d.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn delivery_verified(mail: &Value, domain: &Value) -> bool {
    let ok = domain
        .get("delivery")
        .and_then(|d| d.get("ok"))
        .and_then(Value::as_bool)
        == Some(true);
    let stored = domain
        .get("deliveryFingerprint")
        .and_then(Value::as_str)
        .unwrap_or("");
    ok && !stored.is_empty() && stored == delivery_fingerprint(mail, domain)
}

/// Returns lowercased blocked domains merged with Z.ai's `blocked_domains.txt` ledger.
pub fn blocked_domains_set(state_dir: Option<&Path>, scope: &str, mail: &Value) -> BTreeSet<String> {
    let mut blocked = BTreeSet::new();
    if let Some(arr) = mail.get("blockedDomains").and_then(Value::as_array) {
        for x in arr.iter().filter_map(Value::as_str) {
            let clean = x.trim().to_ascii_lowercase();
            if !clean.is_empty() {
                blocked.insert(clean);
            }
        }
    }
    if scope == "zai"
        && let Some(dir) = state_dir
        && let Ok(txt) = std::fs::read_to_string(
            super::native_zai_generator::generator_output_dir(dir).join("blocked_domains.txt"),
        )
    {
        for line in txt.lines() {
            if let Some(first) = line.split('\t').next() {
                let clean = first.trim().to_ascii_lowercase();
                if !clean.is_empty() {
                    blocked.insert(clean);
                }
            }
        }
    }
    blocked
}

fn rule_semantics(rule: &Value) -> Value {
    let enabled = rule.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let actions: Vec<Value> = rule
        .get("actions")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|a| {
                    json!({
                        "type": a.get("type").and_then(Value::as_str).unwrap_or(""),
                        "value": a.get("value").and_then(Value::as_array).cloned().unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let matchers: Vec<Value> = rule
        .get("matchers")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|m| {
                    json!({
                        "type": m.get("type").and_then(Value::as_str).unwrap_or(""),
                        "field": m.get("field").and_then(Value::as_str).unwrap_or(""),
                        "value": m.get("value").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "enabled": enabled, "actions": actions, "matchers": matchers })
}

fn is_disposable_rule(rule: &Value, expected: &Value) -> bool {
    if rule.is_null() || rule.as_object().is_some_and(|o| o.is_empty()) {
        return true;
    }
    let sem = rule_semantics(rule);
    if serde_json::to_string(&sem).ok() == serde_json::to_string(expected).ok() {
        return true;
    }
    sem["enabled"] == false
        && sem["actions"].as_array().is_some_and(|a| {
            a.len() == 1
                && a[0]["type"] == "drop"
                && a[0]["value"].as_array().is_some_and(Vec::is_empty)
        })
}

fn rule_fingerprint(zone_id: &str, domain: &str, worker: &str, rule: &Value) -> String {
    let payload_rule = if rule.is_null() {
        json!({})
    } else {
        rule.clone()
    };
    let bytes = serde_json::to_vec(&json!([zone_id, domain, worker, payload_rule])).unwrap_or_default();
    let hash = digest(&SHA256, &bytes);
    let mut hex = String::with_capacity(64);
    for b in hash.as_ref() {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Paginated Cloudflare list helper mirroring `cfList` in `backend/providers/zai/mail.ts`.
#[allow(clippy::too_many_arguments)]
pub async fn cf_list(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    path_prefix: &str,
    token: &str,
    email: Option<&str>,
) -> Result<Vec<Value>, (u16, String)> {
    let mut out = Vec::new();
    let sep = if path_prefix.contains('?') { '&' } else { '?' };
    for page in 1..=20 {
        let url = format!("{}{path_prefix}{sep}per_page=50&page={page}", ep.cf_api);
        let doc = cf_request(
            client,
            exit.clone(),
            &url,
            "GET",
            cf_headers(token, email, false),
            None,
            None,
            token,
        )
        .await?;
        let batch = doc
            .get("result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let len = batch.len();
        out.extend(batch);
        let total_pages = doc
            .pointer("/result_info/total_pages")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        if page >= total_pages || len == 0 {
            break;
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub async fn configure_routing_with_confirm(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    domain: &str,
    account_id: &str,
    token: &str,
    email: Option<&str>,
    worker_name: &str,
    replace_existing: bool,
    confirmation_fp: Option<&str>,
) -> Result<Value, (u16, String)> {
    let dom = domain.trim().trim_start_matches('@').to_ascii_lowercase();
    if dom.is_empty() || !dom.contains('.') {
        return Err((400, "Enter a valid domain name.".into()));
    }
    if token.trim().is_empty() {
        return Err((
            400,
            "Enter your Cloudflare API token or Global API key.".into(),
        ));
    }
    let (acct, _) = resolve_account_id(client, exit.clone(), ep, account_id, token, email).await?;
    let zones = cf_list(
        client,
        exit.clone(),
        ep,
        &format!("/zones?name={}", super::native_relay_deploy::pct_encode(&dom)),
        token,
        email,
    )
    .await?;
    let zone = zones
        .iter()
        .find(|z| {
            z.get("name")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .as_deref()
                == Some(dom.as_str())
        })
        .ok_or_else(|| (404, format!("No Cloudflare zone found for {dom}.")))?;
    let zone_id = zone.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let status = zone.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "active" {
        return Err((
            400,
            format!("Cloudflare zone for {dom} is \"{status}\". Complete nameserver delegation first."),
        ));
    }
    let zone_acct = zone
        .pointer("/account/id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if !acct.is_empty() && !zone_acct.is_empty() && zone_acct != acct {
        return Err((
            400,
            "This zone does not belong to the selected Cloudflare account.".into(),
        ));
    }
    let catch_all_path = format!("{}/zones/{zone_id}/email/routing/rules/catch_all", ep.cf_api);
    let existing = cf_request(
        client,
        exit.clone(),
        &catch_all_path,
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await
    .ok()
    .and_then(|d| d.get("result").cloned())
    .unwrap_or_else(|| json!({}));
    let desired = json!({
        "name": format!("{worker_name} catch-all"),
        "enabled": true,
        "matchers": [{ "type": "all" }],
        "actions": [{ "type": "worker", "value": [worker_name] }],
    });
    let expected = rule_semantics(&desired);
    if !is_disposable_rule(&existing, &expected) {
        let fp = rule_fingerprint(&zone_id, &dom, worker_name, &existing);
        if !replace_existing || confirmation_fp != Some(fp.as_str()) {
            return Ok(json!({
                "ok": false,
                "domain": dom,
                "zone": dom,
                "worker": worker_name,
                "needsConfirmation": true,
                "confirmationFingerprint": fp,
                "existingRule": rule_semantics(&existing),
                "expectedRule": expected,
                "error": if confirmation_fp.is_some_and(|s| !s.is_empty()) {
                    "Existing catch-all rule changed on Cloudflare; review it again before replacing."
                } else {
                    "An existing catch-all rule is active on this domain; confirm replacement to point it at the mail worker."
                },
            }));
        }
    }
    let _ = cf_request(
        client,
        exit.clone(),
        &format!("{}/zones/{zone_id}/email/routing/dns", ep.cf_api),
        "POST",
        cf_headers(token, email, true),
        Some(json!({ "name": dom }).to_string()),
        None,
        token,
    )
    .await;
    let _ = cf_request(
        client,
        exit.clone(),
        &format!("{}/zones/{zone_id}/email/routing/enable", ep.cf_api),
        "POST",
        cf_headers(token, email, true),
        Some("{}".into()),
        None,
        token,
    )
    .await;
    let _ = cf_request(
        client,
        exit.clone(),
        &catch_all_path,
        "PUT",
        cf_headers(token, email, true),
        Some(desired.to_string()),
        None,
        token,
    )
    .await?;
    let readback = cf_request(
        client,
        exit,
        &catch_all_path,
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await?;
    let rb = readback.get("result").unwrap_or(&readback);
    if serde_json::to_string(&rule_semantics(rb)).ok() != serde_json::to_string(&expected).ok() {
        return Err((
            502,
            format!("Cloudflare catch-all rule did not verify routing to worker {worker_name}."),
        ));
    }
    Ok(json!({
        "ok": true,
        "domain": dom,
        "zone": dom,
        "zoneId": zone_id,
        "accountId": acct,
        "worker": worker_name,
        "routingStatus": "routed",
        "catchAllTag": rb.get("tag").or_else(|| rb.get("id")).and_then(Value::as_str).unwrap_or(""),
    }))
}

pub async fn test_inbox(
    client: &reqwest::Client,
    exit: Exit,
    inbox_url: &str,
    inbox_secret: &str,
) -> Result<Value, (u16, String)> {
    let base = super::native_mail_worker::normalize_inbox_url(inbox_url);
    if base.is_empty() || inbox_secret.trim().is_empty() || inbox_secret.trim() == "••••••••" {
        return Err((400, "Inbox URL and secret are required.".into()));
    }
    let is_workers_dev = url::Url::parse(&base)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.to_ascii_lowercase().ends_with(".workers.dev"))
        })
        .unwrap_or(false);
    let sep = if base.contains('?') { '&' } else { '?' };
    let target = format!(
        "{base}{sep}k={}",
        super::native_relay_deploy::pct_encode(inbox_secret.trim())
    );
    let mut last_err = String::new();
    for attempt in 0..4 {
        let transport: Transport = serde_json::from_value(json!({
            "operation": "inboxProbe",
            "method": "GET",
        }))
        .map_err(|e| (400, e.to_string()))?;
        let resp = match zai_mail_http::send(client, exit.clone(), target.clone(), transport).await
        {
            Ok(r) => r,
            Err(st) => {
                last_err = format!("Inbox probe failed (HTTP {})", st.as_u16());
                if is_workers_dev && attempt == 3 {
                    return Ok(json!({
                        "ok": false,
                        "status": st.as_u16(),
                        "count": 0,
                        "inboxUrl": base,
                        "workersDevBlocked": true,
                        "error": format!("Could not reach {base} — workers.dev may be blocked on this network. Bind a custom domain."),
                    }));
                }
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                }
                continue;
            }
        };
        let status = resp.status().as_u16();
        let body_text = resp.text().await.unwrap_or_default();
        let body_json: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
        let is_ok_array = status == 200
            && (body_json.is_array()
                || body_json
                    .get("messages")
                    .or_else(|| body_json.get("items"))
                    .is_some_and(Value::is_array));
        if is_ok_array {
            let count = body_json
                .as_array()
                .map(Vec::len)
                .or_else(|| {
                    body_json
                        .get("messages")
                        .or_else(|| body_json.get("items"))
                        .and_then(Value::as_array)
                        .map(Vec::len)
                })
                .unwrap_or(0);
            return Ok(json!({
                "ok": true,
                "status": status,
                "count": count,
                "inboxUrl": base,
            }));
        }
        let hint = body_json
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(body_text.trim())
            .replace(inbox_secret.trim(), "[redacted]");
        let short: String = hint.chars().take(160).collect();
        last_err = if short.is_empty() {
            format!("Inbox answered HTTP {status} (expected 200 JSON array from /inbox).")
        } else {
            format!("Inbox answered HTTP {status}: {short}")
        };
        if status == 404 || attempt == 3 {
            return Ok(json!({
                "ok": false,
                "status": status,
                "count": 0,
                "inboxUrl": base,
                "error": last_err,
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    }
    Ok(json!({
        "ok": false,
        "status": 0,
        "count": 0,
        "inboxUrl": base,
        "error": last_err,
    }))
}
