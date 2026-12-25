//! Exact native port of original PolyGate `backend/providers/zai/pool.ts`
//! (`bucketModel`, `parseBalance`, `availabilityMatrix`) and `auth.ts`
//! (`publicAccount`, `publicAccounts`) so Z.ai account tokens and pool totals match v1 1:1.
use super::native_server::StandaloneState;
use super::pool_coordinator::PoolCoordinator;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ZAI_MODELS: &[&str] = &["GLM-5.4", "GLM-5.3-Flash"];

static LEGACY_MODEL_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(glm_5p4f|glm_5p3f|glm_5p4)(?:[^a-z0-9]|$)").expect("valid regex"));

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn is_retired_model(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "glm-5.3" || lower.contains("5.4-flash") || lower == "glm-5.4f"
}

fn known_model(raw: Option<&str>) -> Option<&'static str> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || is_retired_model(trimmed) {
        return None;
    }
    ZAI_MODELS
        .iter()
        .copied()
        .find(|m| m.eq_ignore_ascii_case(trimmed))
}

/// Port of `backend/providers/zai/pool.ts:bucketModel`.
pub fn bucket_model(record: &Value) -> Option<&'static str> {
    if let Some(caps) = record.get("capabilities").and_then(Value::as_array) {
        for cap in caps {
            if let Some(s) = cap.as_str()
                && let Some(name) = s.strip_prefix("model:")
            {
                if is_retired_model(name) {
                    return None;
                }
                if let Some(found) = known_model(Some(name)) {
                    return Some(found);
                }
            }
        }
    }
    if let Some(show) = record.get("show_name").and_then(Value::as_str) {
        if is_retired_model(show) {
            return None;
        }
        if let Some(found) = known_model(Some(show)) {
            return Some(found);
        }
    }
    let ident = record
        .get("entitlement_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let cap = LEGACY_MODEL_TOKEN.captures(&ident)?;
    let tok = cap.get(1)?.as_str().to_ascii_lowercase();
    let mapped = match tok.as_str() {
        "glm_5p4f" => "GLM-5.4-Flash",
        "glm_5p3f" => "GLM-5.3-Flash",
        "glm_5p4" => "GLM-5.4",
        _ => return None,
    };
    known_model(Some(mapped))
}

fn val_num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Normalizes Unix timestamps that might already be in ms vs seconds (handles both raw API and stored plans).
fn to_secs(raw: f64) -> f64 {
    if raw > 1_000_000_000_000.0 {
        raw / 1000.0
    } else {
        raw
    }
}

/// Port of `backend/providers/zai/pool.ts:parseBalance`.
/// Returns `(normalized_plans, quotas_map)`.
pub fn parse_balance(data: &Value, now_ms: u64) -> (Vec<Value>, Map<String, Value>) {
    let now = now_ms as f64 / 1000.0;
    let raw_plans = data
        .get("plans")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    struct PlanRow<'a> {
        id: &'a str,
        plan_id: &'a str,
        name: String,
        status: String,
        starts: f64,
        ends: f64,
        entitlements: Option<&'a Vec<Value>>,
    }

    let plans: Vec<PlanRow<'_>> = raw_plans
        .iter()
        .map(|x| {
            let id = x
                .get("user_plan_id")
                .or_else(|| x.get("plan_id"))
                .or_else(|| x.get("planId"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let plan_id = x
                .get("plan_id")
                .or_else(|| x.get("planId"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let name = x
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(plan_id)
                .to_owned();
            let status = x
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let starts = to_secs(val_num(x.get("starts_at").or_else(|| x.get("startsAt"))));
            let ends = to_secs(val_num(x.get("ends_at").or_else(|| x.get("endsAt"))));
            let entitlements = x.get("entitlements").and_then(Value::as_array);
            PlanRow {
                id,
                plan_id,
                name,
                status,
                starts,
                ends,
                entitlements,
            }
        })
        .collect();

    let active: HashSet<&str> = plans
        .iter()
        .filter(|x| {
            x.status == "active"
                && (x.starts == 0.0 || x.starts <= now)
                && (x.ends == 0.0 || x.ends > now)
        })
        .map(|x| x.id)
        .collect();

    #[derive(Default)]
    struct QuotaAgg {
        remaining: f64,
        total: f64,
        used: f64,
        resets_at: f64,
        starts_at: Option<f64>,
        pending_remaining: f64,
        pending_total: f64,
        pending_starts_at: Option<f64>,
    }

    let mut quotas: std::collections::BTreeMap<String, QuotaAgg> = std::collections::BTreeMap::new();
    let mut seen: HashSet<String> = HashSet::new();

    let add = |quotas: &mut std::collections::BTreeMap<String, QuotaAgg>,
               model: &str,
               remaining: f64,
               total: f64,
               used: f64,
               starts: f64,
               end: f64| {
        let q = quotas.entry(model.to_owned()).or_default();
        if starts > now {
            q.pending_remaining += remaining;
            q.pending_total += total;
            let s_ms = starts * 1000.0;
            q.pending_starts_at = Some(match q.pending_starts_at {
                Some(prev) => prev.min(s_ms),
                None => s_ms,
            });
            return;
        }
        q.remaining += remaining;
        q.total += total;
        q.used += used;
        if end > now {
            let e_ms = end * 1000.0;
            q.resets_at = if q.resets_at > 0.0 {
                q.resets_at.min(e_ms)
            } else {
                e_ms
            };
        }
    };

    if let Some(balances) = data.get("balances").and_then(Value::as_array) {
        for b in balances {
            let upid = b.get("user_plan_id").and_then(Value::as_str).unwrap_or("");
            if !active.contains(upid) {
                continue;
            }
            if let Some(eid) = b
                .get("entitlement_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                seen.insert(eid.to_owned());
            }
            let expires = to_secs(val_num(b.get("expires_at")));
            let p_end = to_secs(val_num(b.get("period_end")));
            if (expires > 0.0 && expires <= now) || (p_end > 0.0 && p_end <= now) {
                continue;
            }
            let Some(model) = bucket_model(b) else {
                continue;
            };
            let rem = val_num(b.get("available_units").or_else(|| b.get("remaining_units"))).max(0.0);
            let tot = val_num(b.get("total_units"));
            let used = val_num(b.get("used_units"));
            let starts = to_secs(
                val_num(b.get("starts_at"))
                    .max(val_num(b.get("effective_at")))
                    .max(val_num(b.get("period_start"))),
            );
            add(&mut quotas, model, rem, tot, used, starts, p_end);
        }
    }

    for x in &plans {
        if !active.contains(x.id) {
            continue;
        }
        if let Some(ents) = x.entitlements {
            for ent in ents {
                if !ent.is_object() {
                    continue;
                }
                if let Some(eid) = ent
                    .get("entitlement_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    && seen.contains(eid)
                {
                    continue;
                }
                let grant = val_num(ent.get("grant_units"));
                let Some(model) = bucket_model(ent) else {
                    continue;
                };
                if grant <= 0.0 {
                    continue;
                }
                let eff = to_secs(val_num(ent.get("effective_at")));
                add(&mut quotas, model, grant, grant, 0.0, eff, 0.0);
            }
        }
    }

    let mut out_quotas = Map::new();
    for (model, mut q) in quotas {
        if q.total == 0.0 && q.remaining == 0.0 && q.used == 0.0 && q.pending_starts_at.is_some() {
            q.starts_at = q.pending_starts_at;
        }
        let mut obj = Map::new();
        obj.insert("remaining".into(), json!(q.remaining.round() as i64));
        obj.insert("total".into(), json!(q.total.round() as i64));
        obj.insert("used".into(), json!(q.used.round() as i64));
        obj.insert("resetsAt".into(), json!(q.resets_at.round() as u64));
        if let Some(sa) = q.starts_at {
            obj.insert("startsAt".into(), json!(sa.round() as u64));
        }
        if q.pending_total > 0.0 || q.pending_remaining > 0.0 {
            obj.insert(
                "pendingRemaining".into(),
                json!(q.pending_remaining.round() as i64),
            );
            obj.insert("pendingTotal".into(), json!(q.pending_total.round() as i64));
        }
        if let Some(psa) = q.pending_starts_at {
            obj.insert("pendingStartsAt".into(), json!(psa.round() as u64));
        }
        out_quotas.insert(model, Value::Object(obj));
    }

    let out_plans: Vec<Value> = plans
        .iter()
        .map(|x| {
            json!({
                "name": x.name,
                "planId": x.plan_id,
                "status": x.status,
                "startsAt": (x.starts * 1000.0).round() as u64,
                "endsAt": (x.ends * 1000.0).round() as u64,
            })
        })
        .collect();

    (out_plans, out_quotas)
}

/// Returns `acct.quotas` if non-empty, otherwise derives it on-the-fly from stored `plans`/`balances`.
pub fn ensure_account_quotas(acct: &Value, now_ms: u64) -> Value {
    if let Some(q) = acct.get("quotas").and_then(Value::as_object)
        && !q.is_empty()
    {
        return Value::Object(q.clone());
    }
    let has_raw = acct
        .get("balances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        || acct
            .get("plans")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|p| p.get("entitlements").is_some()));
    if has_raw {
        let synthetic = json!({
            "plans": acct.get("plans").cloned().unwrap_or_else(|| json!([])),
            "balances": acct.get("balances").cloned().unwrap_or_else(|| json!([])),
        });
        let (_, q) = parse_balance(&synthetic, now_ms);
        return Value::Object(q);
    }
    json!({})
}

fn is_plan_active(acct: &Value, now_ms: u64) -> bool {
    let Some(plans) = acct.get("plans").and_then(Value::as_array) else {
        return acct.get("hasPlan").and_then(Value::as_bool).unwrap_or(false);
    };
    if plans.is_empty() {
        return acct.get("hasPlan").and_then(Value::as_bool).unwrap_or(false);
    }
    plans.iter().any(|p| {
        let active = p.get("status").and_then(Value::as_str) == Some("active");
        let starts = to_secs(val_num(p.get("startsAt").or_else(|| p.get("starts_at")))) * 1000.0;
        let ends = to_secs(val_num(p.get("endsAt").or_else(|| p.get("ends_at")))) * 1000.0;
        active
            && (starts == 0.0 || starts <= now_ms as f64)
            && (ends == 0.0 || ends > now_ms as f64)
    })
}

fn account_pool_state(acct: &Value, now_ms: u64) -> &'static str {
    if !acct.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
        return "paused";
    }
    let prob = acct.get("problem").and_then(Value::as_str).unwrap_or("").trim();
    let prob_exhausted = prob.to_ascii_lowercase().starts_with("exhausted:");
    if acct.get("suspended").and_then(Value::as_bool).unwrap_or(false)
        || acct.get("deathReason").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        || (!prob.is_empty() && !prob_exhausted)
        || acct.get("expiresAt").and_then(Value::as_u64).is_some_and(|e| e > 0 && e <= now_ms)
    {
        return "dead";
    }
    if acct.get("cooldownUntil").and_then(Value::as_u64).unwrap_or(0) > now_ms
        || acct.get("suspendedUntil").and_then(Value::as_u64).unwrap_or(0) > now_ms
    {
        return "cooling";
    }
    if prob_exhausted || acct.get("exceeded").and_then(Value::as_bool).unwrap_or(false) {
        return "exhausted";
    }
    "ready"
}

fn acct_label(acct: &Value) -> String {
    for k in ["email", "name", "id"] {
        if let Some(s) = acct.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
    }
    "account".to_owned()
}

/// Port of `backend/providers/zai/pool.ts:availabilityMatrix`.
pub fn zai_availability(settings: &Value, _pool: &PoolCoordinator, now_ms: u64) -> Value {
    let accounts = settings
        .get("zai")
        .and_then(|z| z.get("accounts"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut ready = 0usize;
    let mut cooling = 0usize;
    let mut exhausted = 0usize;
    let mut dead = 0usize;
    let mut with_plan = 0usize;
    let mut quota_limited = 0usize;
    let mut blocked = 0usize;
    for a in accounts {
        match account_pool_state(a, now_ms) {
            "ready" => ready += 1,
            "cooling" => cooling += 1,
            "exhausted" => exhausted += 1,
            "dead" => dead += 1,
            _ => {}
        }
        if is_plan_active(a, now_ms) {
            with_plan += 1;
        }
        if a.get("blocked")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty())
        {
            blocked += 1;
        }
    }

    let mut models = Map::new();
    for &model in ZAI_MODELS {
        let mut known_accounts = 0usize;
        let mut available_on = 0usize;
        let mut m_cooling = 0usize;
        let mut capped = 0usize;
        let mut no_entitlement = 0usize;
        let mut no_credit = 0usize;
        let mut unavailable = 0usize;
        let mut known_remaining: i64 = 0;
        let mut known_total: i64 = 0;
        let mut quota_eligible_estimate: i64 = 0;
        let mut next_release_at: u64 = 0;
        let mut per_account = Vec::new();

        for a in accounts {
            let quotas = ensure_account_quotas(a, now_ms);
            let q = quotas.get(model).and_then(Value::as_object);
            let pool_st = account_pool_state(a, now_ms);
            let mut status = "available";
            let mut cap_reason = "";
            let mut release_at: u64 = 0;

            if pool_st == "paused" || pool_st == "dead" {
                status = "unavailable";
                unavailable += 1;
            } else if pool_st == "cooling" {
                status = "cooling";
                m_cooling += 1;
                release_at = a
                    .get("cooldownUntil")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .max(a.get("suspendedUntil").and_then(Value::as_u64).unwrap_or(0));
            } else if let Some(blk) = a.get("blocked").and_then(|m| m.get(model)).filter(|v| !v.is_null()) {
                status = "capped";
                capped += 1;
                cap_reason = blk.get("message").and_then(Value::as_str).unwrap_or("Blocked by Z.ai");
            } else if let Some(ex) = a.get("exhausted").and_then(|m| m.get(model)).and_then(Value::as_u64).filter(|&t| t > now_ms) {
                status = "no_credit";
                no_credit += 1;
                release_at = ex;
                cap_reason = "Daily quota exhausted";
            } else if let Some(cap) = a.get("modelCaps").and_then(|m| m.get(model)).filter(|c| c.get("releaseAt").and_then(Value::as_u64).unwrap_or(0) > now_ms) {
                let code = cap.get("code").and_then(Value::as_str).unwrap_or("");
                let msg = cap.get("message").and_then(Value::as_str).unwrap_or(code);
                let is_q = matches!(code, "11113" | "1005" | "MODEL_CAPPED") || msg.to_ascii_lowercase().contains("quota");
                if is_q { status = "no_credit"; no_credit += 1; } else { status = "capped"; capped += 1; }
                release_at = cap.get("releaseAt").and_then(Value::as_u64).unwrap_or(0);
                cap_reason = msg;
            } else if let Some(q_obj) = q {
                let rem = q_obj.get("remaining").and_then(Value::as_i64).unwrap_or(0);
                let resets = q_obj.get("resetsAt").and_then(Value::as_u64).unwrap_or(0);
                let starts = q_obj.get("startsAt").and_then(Value::as_u64).unwrap_or(0);
                if starts > now_ms + 5_000 {
                    status = "capped";
                    capped += 1;
                    release_at = starts;
                    cap_reason = "Grant window not open yet";
                } else if rem <= 0 {
                    status = "no_credit";
                    no_credit += 1;
                    release_at = resets;
                    cap_reason = "Daily quota exhausted";
                } else {
                    available_on += 1;
                }
            } else if a.get("checkedAt").and_then(Value::as_u64).unwrap_or(0) > 0 {
                status = "no_entitlement";
                no_entitlement += 1;
            } else {
                available_on += 1;
            }

            let mut row = json!({
                "id": a.get("id").and_then(Value::as_str).unwrap_or(""),
                "label": acct_label(a),
                "status": status,
            });
            if let Some(q_obj) = q {
                let rem = q_obj.get("remaining").and_then(Value::as_i64).unwrap_or(0).max(0);
                let tot = q_obj.get("total").and_then(Value::as_i64).unwrap_or(0).max(0);
                let resets = q_obj.get("resetsAt").and_then(Value::as_u64).unwrap_or(0);
                known_accounts += 1;
                known_remaining += rem;
                known_total += tot;
                if status == "available" && rem > 0 {
                    quota_eligible_estimate += rem;
                }
                if let Some(o) = row.as_object_mut() {
                    o.insert("remaining".into(), json!(rem));
                    o.insert("total".into(), json!(tot));
                    o.insert("resetsAt".into(), json!(resets));
                }
            }
            if status == "no_credit" || status == "capped" {
                quota_limited += 1;
            }
            if release_at > now_ms && (next_release_at == 0 || release_at < next_release_at) {
                next_release_at = release_at;
            }
            if !cap_reason.is_empty()
                && let Some(o) = row.as_object_mut()
            {
                o.insert("capReason".into(), json!(cap_reason));
            }
            if release_at > 0
                && let Some(o) = row.as_object_mut()
            {
                o.insert("releaseAt".into(), json!(release_at));
            }
            per_account.push(row);
        }

        models.insert(
            model.to_owned(),
            json!({
                "model": model,
                "totalAccounts": accounts.len(),
                "knownAccounts": known_accounts,
                "availableOn": available_on,
                "cooling": m_cooling,
                "capped": capped,
                "noEntitlement": no_entitlement,
                "noCredit": no_credit,
                "unavailable": unavailable,
                "knownRemaining": known_remaining,
                "knownTotal": known_total,
                "quotaEligibleEstimate": quota_eligible_estimate,
                "nextReleaseAt": next_release_at,
                "perAccount": per_account,
            }),
        );
    }

    json!({
        "total": accounts.len(),
        "ready": ready,
        "cooling": cooling,
        "exhausted": exhausted,
        "dead": dead,
        "withPlan": with_plan,
        "quotaLimited": quota_limited,
        "blocked": blocked,
        "inFlightTotal": 0,
        "models": models,
    })
}

/// Port of `backend/providers/zai/auth.ts:publicAccounts` combined with pool availability.
pub fn zai_summary(state: &StandaloneState) -> Value {
    let now = now_ms();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let z = settings.get("zai").and_then(Value::as_object);
    let active = z
        .and_then(|o| o.get("active"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let pool_mode = z
        .and_then(|o| o.get("poolMode"))
        .and_then(Value::as_str)
        .unwrap_or("pool");
    let strategy = z
        .and_then(|o| o.get("strategy"))
        .and_then(Value::as_str)
        .unwrap_or("round_robin");
    let cfg = z
        .and_then(|o| o.get("settings"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let raw_accounts = z
        .and_then(|o| o.get("accounts"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let public_accounts: Vec<Value> = raw_accounts
        .iter()
        .map(|a| {
            let id = a.get("id").and_then(Value::as_str).unwrap_or("");
            let checked_at = a.get("checkedAt").and_then(Value::as_u64).unwrap_or(0);
            let has_plan = if a
                .get("plans")
                .and_then(Value::as_array)
                .is_some_and(|p| !p.is_empty())
            {
                json!(is_plan_active(a, now))
            } else if checked_at > 0 {
                json!(false)
            } else {
                Value::Null
            };
            let plans_out: Vec<Value> = a
                .get("plans")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|p| {
                            json!({
                                "name": p.get("name").or_else(|| p.get("plan_id")).and_then(Value::as_str).unwrap_or(""),
                                "planId": p.get("planId").or_else(|| p.get("plan_id")).and_then(Value::as_str).unwrap_or(""),
                                "status": p.get("status").and_then(Value::as_str).unwrap_or(""),
                                "startsAt": (to_secs(val_num(p.get("startsAt").or_else(|| p.get("starts_at")))) * 1000.0).round() as u64,
                                "endsAt": (to_secs(val_num(p.get("endsAt").or_else(|| p.get("ends_at")))) * 1000.0).round() as u64,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": id,
                "email": a.get("email").and_then(Value::as_str).unwrap_or(""),
                "name": a.get("name").and_then(Value::as_str).unwrap_or(""),
                "enabled": a.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                "addedAt": a.get("addedAt").and_then(Value::as_u64).unwrap_or(0),
                "checkedAt": checked_at,
                "expiresAt": a.get("expiresAt").and_then(Value::as_u64).unwrap_or(0),
                "source": a.get("source").and_then(Value::as_str).unwrap_or("import"),
                "hasRefresh": a.get("refreshToken").and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
                "hasPassword": a.get("password").and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
                "lastUsed": a.get("lastUsed").and_then(Value::as_u64).unwrap_or(0),
                "errorCount": a.get("errorCount").and_then(Value::as_u64).unwrap_or(0),
                "inFlight": state.providers.zai.pool.in_flight_for(id),
                "state": account_pool_state(a, now),
                "suspended": a.get("suspended").and_then(Value::as_bool).unwrap_or(false),
                "deathReason": a.get("deathReason").and_then(Value::as_str).unwrap_or(""),
                "hasPlan": has_plan,
                "quotaCheckError": a.get("quotaCheckError").and_then(Value::as_str).unwrap_or(""),
                "cooldownUntil": a.get("cooldownUntil").and_then(Value::as_u64).filter(|&t| t > now).unwrap_or(0),
                "suspendedUntil": a.get("suspendedUntil").and_then(Value::as_u64).filter(|&t| t > now).unwrap_or(0),
                "errorHistory": a.get("errorHistory").and_then(Value::as_array).map(|arr| {
                    let start = arr.len().saturating_sub(10);
                    Value::Array(arr[start..].to_vec())
                }).unwrap_or_else(|| json!([])),
                "exhausted": a.get("exhausted").and_then(Value::as_object).map(|m| {
                    m.iter().filter(|(_, v)| v.as_u64().unwrap_or(0) > now).map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<String, Value>>()
                }).map(Value::Object).unwrap_or_else(|| json!({})),
                "blocked": a.get("blocked").cloned().unwrap_or_else(|| json!({})),
                "modelCaps": a.get("modelCaps").and_then(Value::as_object).map(|m| {
                    m.iter().filter(|(_, v)| v.get("releaseAt").and_then(Value::as_u64).unwrap_or(0) > now).map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<String, Value>>()
                }).map(Value::Object).unwrap_or_else(|| json!({})),
                "plans": plans_out,
                "quotas": ensure_account_quotas(a, now),
                "problem": a.get("problem").and_then(Value::as_str).unwrap_or(""),
                "active": !active.is_empty() && id == active,
            })
        })
        .collect();

    let mut avail = zai_availability(&settings, &state.providers.zai.pool, now);
    if let Some(o) = avail.as_object_mut() {
        o.insert("inFlightTotal".into(), json!(state.providers.zai.pool.in_flight_total()));
        o.insert("breaker".into(), state.providers.zai.breaker_snapshot(now));
    }
    let ready = avail.get("ready").and_then(Value::as_u64).unwrap_or(0) as usize;
    let total = public_accounts.len();

    json!({
        "provider": "zai",
        "active": active,
        "poolMode": pool_mode,
        "strategy": strategy,
        "accounts": public_accounts,
        "pool": avail,
        "settings": cfg,
        "ready": ready,
        "total": total,
    })
}

/// Persists a successful claim result (token refresh, claimed plan, timestamp, and balance),
/// clears stale plan-loss errors, sets `hasPlan`, and syncs into the live pool.
#[allow(clippy::too_many_arguments)]
pub fn persist_claim_result(
    state_dir: &std::path::Path,
    target_id: &str,
    active_tok: &str,
    orig_tok: &str,
    plan_id: &str,
    fresh_bal: Option<&Value>,
    now: u64,
    pool: Option<&PoolCoordinator>,
) {
    let mut updated_snap = None;
    let saved = crate::storage::update_settings(state_dir, |s| {
        if let Some(obj) = s
            .get_mut("zai")
            .and_then(|z| z.get_mut("accounts"))
            .and_then(Value::as_array_mut)
            .and_then(|arr| {
                arr.iter_mut()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(target_id))
            })
            .and_then(Value::as_object_mut)
        {
            if active_tok != orig_tok {
                obj.insert("token".into(), json!(active_tok));
            }
            obj.insert("startPlanClaimedAt".into(), json!(now));
            obj.insert("hasPlan".into(), json!(true));
            obj.insert("planCheckedAt".into(), json!(now));
            obj.remove("quotaCheckError");
            if obj.get("deathReason").and_then(Value::as_str) == Some("plan_lost") {
                obj.remove("deathReason");
            }
            if obj
                .get("problem")
                .and_then(Value::as_str)
                .is_some_and(|p| {
                    let low = p.to_ascii_lowercase();
                    low.contains("plan lost")
                        || low.contains("no active plan")
                        || low.starts_with("exhausted:")
                })
            {
                obj.remove("problem");
            }
            if !plan_id.is_empty() {
                let arr = obj.entry("claimedPlans").or_insert_with(|| json!([]));
                if let Some(list) = arr.as_array_mut()
                    && !list.iter().any(|x| x.as_str() == Some(plan_id))
                {
                    list.push(json!(plan_id));
                }
            }
            if let Some(b) = fresh_bal {
                let (plans, quotas) = parse_balance(b, now);
                if !plans.is_empty() {
                    obj.insert("plans".into(), Value::Array(plans));
                }
                if !quotas.is_empty() {
                    obj.insert("quotas".into(), Value::Object(quotas));
                }
                if let Some(raw_b) = b.get("balances") {
                    obj.insert("balances".into(), raw_b.clone());
                }
                obj.insert("checkedAt".into(), json!(now));
            }
        }
        updated_snap = Some(s.clone());
        Ok::<_, ()>(())
    });
    if let (Ok(Ok(())), Some(snap), Some(p)) = (saved, updated_snap, pool) {
        super::account_store::sync_into_pool(&snap, "zai", p);
    }
}

/// Handles `POST /admin/zai/account` updates (`enabled`, `name`, `active`, `clearProblem`, `clearBlock`).
pub fn update_zai_account(
    state: &StandaloneState,
    obj: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let id = obj
        .get("id")
        .or_else(|| obj.get("uid"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing_id")?;
    let mut found = false;
    let mut snap = Value::Null;
    crate::storage::update_settings(&state.backend.state_dir, |s| {
        let z = s
            .as_object_mut()
            .ok_or("corrupt_settings")?
            .entry("zai")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("corrupt_settings")?;
        let mut set_active: Option<String> = None;
        let mut clear_active = false;
        let arr = z
            .entry("accounts")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or("corrupt_settings")?;
        if let Some(acct) = arr
            .iter_mut()
            .find(|a| {
                a.get("id")
                    .or_else(|| a.get("uid"))
                    .and_then(Value::as_str)
                    == Some(id)
            })
            .and_then(Value::as_object_mut)
        {
            found = true;
            if let Some(name) = obj.get("name").and_then(Value::as_str) {
                acct.insert("name".into(), json!(name.trim()));
            }
            if let Some(en) = obj.get("enabled").and_then(Value::as_bool) {
                acct.insert("enabled".into(), json!(en));
                if !en {
                    clear_active = true;
                }
            }
            if obj.get("clearProblem").and_then(Value::as_bool) == Some(true) {
                for k in [
                    "problem",
                    "quotaCheckError",
                    "deathReason",
                    "errorCount",
                    "authStrikes",
                    "quotaStrikes",
                ] {
                    acct.remove(k);
                }
            }
            if obj.get("clearBlock").and_then(Value::as_bool) == Some(true) {
                for k in [
                    "blocked",
                    "suspended",
                    "suspendedUntil",
                    "cooldownUntil",
                    "exceeded",
                    "modelCaps",
                ] {
                    acct.remove(k);
                }
            }
            if obj.get("active").and_then(Value::as_bool) == Some(true) {
                acct.insert("enabled".into(), json!(true));
                set_active = Some(id.to_owned());
            }
        }
        if clear_active && z.get("active").and_then(Value::as_str) == Some(id) {
            z.insert("active".into(), json!(""));
        }
        if let Some(aid) = set_active {
            z.insert("active".into(), json!(aid));
        }
        snap = s.clone();
        Ok::<_, &'static str>(())
    })
    .map_err(|_| "save_failed")??;
    if !found {
        return Err("not_found");
    }
    super::account_store::sync_into_pool(&snap, "zai", &state.providers.zai.pool);
    let mut sum = zai_summary(state);
    if let Some(o) = sum.as_object_mut() {
        o.insert("ok".into(), json!(true));
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_balance_and_computes_availability_matching_v1() {
        let now_sec = 1_750_000_000i64;
        let now_ms = (now_sec as u64) * 1000;
        let raw = json!({
            "plans": [
                {
                    "user_plan_id": "up-1",
                    "plan_id": "start",
                    "name": "ZCode Start Plan",
                    "status": "active",
                    "starts_at": now_sec - 3600,
                    "ends_at": now_sec + 86400,
                    "entitlements": [
                        {
                            "entitlement_id": "ent_glm_5p4_daily",
                            "grant_units": 50_000,
                            "effective_at": now_sec - 100
                        }
                    ]
                }
            ],
            "balances": [
                {
                    "user_plan_id": "up-1",
                    "entitlement_id": "ent_flash",
                    "capabilities": ["model:GLM-5.3-Flash"],
                    "available_units": 120_000,
                    "total_units": 200_000,
                    "used_units": 80_000,
                    "period_start": now_sec - 600,
                    "period_end": now_sec + 3600
                }
            ]
        });

        let (plans, quotas) = parse_balance(&raw, now_ms);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0]["name"], "ZCode Start Plan");
        assert_eq!(quotas["GLM-5.3-Flash"]["remaining"], 120_000);
        assert_eq!(quotas["GLM-5.3-Flash"]["total"], 200_000);
        assert_eq!(quotas["GLM-5.4"]["remaining"], 50_000);

        let settings = json!({
            "zai": {
                "accounts": [{
                    "id": "a1",
                    "email": "demo@example.test",
                    "enabled": true,
                    "checkedAt": now_ms,
                    "plans": raw["plans"],
                    "balances": raw["balances"],
                }]
            }
        });
        let pool = PoolCoordinator::new(crate::gateway::pool_coordinator::PoolConfig::default());
        let avail = zai_availability(&settings, &pool, now_ms);
        assert_eq!(avail["models"]["GLM-5.3-Flash"]["knownAccounts"], 1);
        assert_eq!(avail["models"]["GLM-5.3-Flash"]["knownRemaining"], 120_000);
        assert_eq!(avail["models"]["GLM-5.3-Flash"]["knownTotal"], 200_000);
        assert_eq!(
            avail["models"]["GLM-5.3-Flash"]["quotaEligibleEstimate"],
            120_000
        );
        assert_eq!(avail["models"]["GLM-5.4"]["knownRemaining"], 50_000);
    }
}
