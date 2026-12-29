//! Native Bun-free live catalog discovery orchestrator populating `ModelRegistry`.
//! Supports OpenCode Free (BoringSSL), Kilo Gateway, Freebuff, and OpenAI-compatible `/models`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::kilo_service;
use super::model_registry::{ModelRecord, ModelRegistry, ModelState};
use super::provider_registry::ProviderRegistry;
use serde_json::Value;
use std::collections::HashSet;

const ZAI_CATALOG: &[(&str, u64, u64)] = &[
    ("GLM-5.4", 1_048_576, 131_072),
    ("GLM-5.3-Flash", 1_048_576, 128_000),
];

const QWENWORK_FALLBACK_MODELS: &[(&str, &str, u64, bool)] = &[
    ("qwen3.8-flash", "Qwen3.8-Flash", 1_000_000, true),
    ("glm-5.3", "GLM-5.3", 1_000_000, true),
    ("gpt-6.1-sol", "Flagship (GPT-6.1-Sol)", 1_000_000, true),
    ("qwen4-max", "Qwen4-Max", 1_000_000, true),
    ("qwen3.8-max", "Qwen3.8-Max", 1_000_000, true),
    ("deepseek-flash", "DeepSeek-V4.1-Flash", 1_000_000, true),
    ("glm-5.3-flash", "GLM-5.3-Flash", 1_000_000, true),
    ("kimi-k3.1-pro", "Kimi-K3.1-Pro", 1_000_000, true),
    ("minimax-m3.1-flash", "MiniMax-M3.1-Flash", 1_000_000, true),
    ("minimax-m4", "MiniMax-M4", 500_000, true),
];

fn extract_string_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("id").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn is_selected(provider_id: &str, raw_id: &str, selected: &[String]) -> bool {
    if selected.is_empty() {
        return true;
    }
    let full = format!("{provider_id}/{raw_id}");
    selected
        .iter()
        .any(|s| s == raw_id || s == &full)
}

fn has_enabled_account(settings: &Value, pointer: &str) -> bool {
    settings
        .pointer(pointer)
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        })
}

pub async fn sync_opencode_models(
    providers: &ProviderRegistry,
    models: &ModelRegistry,
    exit: Exit,
) -> usize {
    let (_rel, _) = providers.opencode.refresh(exit).await;
    let snap = providers.opencode.snapshot();
    let ids = providers.opencode.active_free_models();
    for id in &ids {
        let facts = snap.models.get(&id.to_ascii_lowercase());
        let name = facts
            .map(|f| f.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(id.as_str())
            .to_owned();
        models.refresh(ModelRecord {
            id: format!("opencode/{id}"),
            provider_id: "opencode".to_owned(),
            upstream_id: id.clone(),
            name,
            state: ModelState::Available,
            tools: facts.is_none_or(|f| f.tools),
            reasoning: facts.is_some_and(|f| f.reasoning),
            context: facts.and_then(|f| f.context_limit).unwrap_or(0),
            output: facts.and_then(|f| f.output_limit).unwrap_or(0),
            priority: 100,
            ..ModelRecord::default()
        });
    }
    ids.len()
}

pub(super) fn kilo_selection(settings: &Value) -> Vec<String> {
    let provider = settings["providers"].as_array().into_iter().flatten()
        .find(|p| p["id"] == "kilo");
    extract_string_list(provider.and_then(|p| p.get("selected")))
}

pub(super) async fn sync_kilo_models_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    models: &ModelRegistry,
    base_url: &str,
    api_key: Option<&str>,
    selected: &[String],
) -> Result<usize, String> {
    let pending = models.refreshes.begin("kilo");
    refresh_kilo(&pending, client, exit, models, base_url, api_key, selected).await
}

async fn refresh_kilo(
    pending: &super::catalog_generation::Pending<'_>,
    client: &reqwest::Client,
    exit: &Exit,
    models: &ModelRegistry,
    base_url: &str,
    api_key: Option<&str>,
    selected: &[String],
) -> Result<usize, String> {
    let found = kilo_service::fetch_catalog_via_exit(client, exit, base_url, api_key).await?;
    let records = found.iter()
        .filter(|m| is_selected("kilo", &m.id, selected))
        .map(|m| ModelRecord {
            id: format!("kilo/{}", m.id),
            provider_id: "kilo".to_owned(),
            upstream_id: m.id.clone(),
            name: m.name.clone(),
            state: ModelState::Available,
            tools: m.tool_call,
            reasoning: m.reasoning,
            context: m.context_length,
            output: m.max_output,
            priority: 100,
            ..ModelRecord::default()
        })
        .collect();
    pending.publish(|| Ok(models.replace_catalog("kilo", records)))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn sync_openai_compat_models_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    models: &ModelRegistry,
    provider_id: &str,
    base_url: &str,
    api_key: Option<&str>,
    selected: Option<&[String]>,
    manual_models: Option<&[String]>,
) -> Result<usize, String> {
    let pending = models.refreshes.begin(provider_id);
    refresh_openai_compat(&pending, client, exit, models, provider_id, base_url, api_key, selected, manual_models).await
}

#[allow(clippy::too_many_arguments)]
async fn refresh_openai_compat(
    pending: &super::catalog_generation::Pending<'_>,
    client: &reqwest::Client,
    exit: &Exit,
    models: &ModelRegistry,
    provider_id: &str,
    base_url: &str,
    api_key: Option<&str>,
    selected: Option<&[String]>,
    manual_models: Option<&[String]>,
) -> Result<usize, String> {
    let manual = manual_models.unwrap_or(&[]);
    let sel = selected.unwrap_or(&[]);
    let mut entries: Vec<(String, String,Value)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut upstream_err: Option<String> = None;

    if !base_url.trim().is_empty() {
        let url = format!("{}/models", base_url.trim_end_matches('/'));
        match super::native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)
        {
            Ok(mut req) => {
                if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                    req = req.bearer_auth(k);
                }
                match req.send().await {
                    Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                        Ok(doc) => {
                            if let Some(list) = doc
                                .get("data")
                                .or_else(|| doc.get("models"))
                                .and_then(Value::as_array)
                            {
                                for entry in list {
                                    if let Some(id) = entry.get("id").and_then(Value::as_str).or_else(||entry.as_str())
                                        && !id.trim().is_empty()
                                        && seen.insert(id.to_owned())
                                    {
                                        let name = entry
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or(id)
                                            .to_owned();
                                        entries.push((id.to_owned(), name,entry.clone()));
                                    }
                                }
                            } else {
                                upstream_err = Some("Missing model list".to_owned());
                            }
                        }
                        Err(e) => upstream_err = Some(e.to_string()),
                    },
                    Ok(resp) => upstream_err = Some(format!("Catalog HTTP {}", resp.status().as_u16())),
                    Err(e) => upstream_err = Some(e.to_string()),
                }
            }
            Err(e) => upstream_err = Some(e),
        }
    }

    let authoritative = !entries.is_empty();
    for mid in manual {
        if !mid.trim().is_empty() && seen.insert(mid.clone()) {
            entries.push((mid.clone(), mid.clone(),Value::Null));
        }
    }

    if entries.is_empty() {
        return Err(upstream_err.unwrap_or_else(|| "Provider returned an empty catalog. Existing models were kept.".to_owned()));
    }

    let mut records = Vec::new();
    for (id, name,facts) in entries {
        if !is_selected(provider_id, &id, sel) {
            continue;
        }
        let full = format!("{provider_id}/{id}");
        records.push(ModelRecord {
            id: full,
            provider_id: provider_id.to_owned(),
            upstream_id: id,
            name,
            tools:facts["tool_call"]!=false,
            context:facts["context_length"].as_u64().unwrap_or_default(),
            output:facts["maxOutput"].as_u64().unwrap_or_default(),
            reasoning:facts["reasoning"]==true,
            images:facts.get("input_modalities").or_else(||facts.pointer("/modalities/input")).or_else(||facts.pointer("/architecture/input_modalities")).and_then(Value::as_array).map(|a|a.iter().any(|v|v.as_str().is_some_and(|t|t=="image"||t.starts_with("image/")))),
            priority: 100,
            ..ModelRecord::default()
        });
    }
    pending.publish(|| models.publish_compatible(provider_id, records, !sel.is_empty(), authoritative, super::native_keys::now_ms()))
}

/// Discovers models for all enabled providers (or a single `provider_filter`) from `settings`.
pub async fn sync_from_settings(
    client: &reqwest::Client,
    providers: &ProviderRegistry,
    models: &ModelRegistry,
    proxies: &super::proxy_pool::ProxyPool,
    settings: &Value,
    provider_filter: Option<&str>,
    now_ms: u64,
) -> (usize, Vec<String>) {
    let entries = settings
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let targets: Vec<Value> = entries
        .into_iter()
        .filter(|p| {
            let id = p.get("id").and_then(Value::as_str).unwrap_or("");
            let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            match provider_filter {
                Some(filter) => id == filter,
                None => enabled,
            }
        })
        .collect();
    let mut total = 0usize;
    let mut errors = Vec::new();
    // Reserve all compatible catalog updates before the first network wait.
    // An edit to a queued provider then invalidates its old configuration too.
    let tickets: Vec<_> = targets.iter().map(|p|{
        let id=p["id"].as_str()?;
        match p["kind"].as_str(){
            Some("kilo" | "openai")=>Some(models.refreshes.begin(id)),
            _ if id=="kilo"=>Some(models.refreshes.begin(id)),
            _=>None,
        }
    }).collect();
    for (p,ticket) in targets.iter().zip(&tickets) {
        if ticket.as_ref().is_some_and(|t|!t.current()) {continue;}
        let id = p.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = p.get("kind").and_then(Value::as_str).unwrap_or("");
        let base_url = p.get("baseUrl").and_then(Value::as_str).unwrap_or("");
        let api_key = p.get("apiKey").and_then(Value::as_str);
        let selected = extract_string_list(p.get("selected"));
        let manual_models = extract_string_list(p.get("models"));
        match (kind, id) {
            ("free", _) | (_, "opencode") => {
                let exit = match super::native_route_plan::provider_exit(
                    settings, p, kind, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                let n = sync_opencode_models(providers, models, exit).await;
                if n == 0 {
                    errors.push(format!("{id}: no active free models found"));
                } else {
                    let keep: HashSet<String> = providers
                        .opencode
                        .active_free_models()
                        .into_iter()
                        .filter(|mid| is_selected("opencode", mid, &selected))
                        .map(|mid| format!("opencode/{mid}"))
                        .collect();
                    models.retain_provider_models("opencode", &keep);
                }
                total += n;
            }
            ("kilo", _) | (_, "kilo") => {
                let exit = match super::native_route_plan::provider_exit(
                    settings, p, kind, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                let url = if base_url.is_empty() {
                    kilo_service::KILO_BASE
                } else {
                    base_url
                };
                let Some(ticket)=ticket else{continue};
                match refresh_kilo(ticket,client, &exit, models, url, api_key, &selected).await {
                    Ok(n) => total += n,
                    Err(e) => errors.push(format!("{id}: {e}")),
                }
            }
            ("opencode",_)=>{
                let mut keep=HashSet::new();
                for mid in manual_models.iter().filter(|v|v.contains('/')){
                    let full=format!("{id}/{mid}");
                    models.refresh(ModelRecord{id:full.clone(),provider_id:id.into(),upstream_id:mid.clone(),name:mid.clone(),priority:100,..Default::default()});
                    keep.insert(full);
                }
                if keep.is_empty(){errors.push(format!("{id}: List provider/model IDs for this OpenCode server"));}else{
                    total+=keep.len(); models.retain_provider_models(id,&keep);
                }
            }
            ("openai", _) if !base_url.is_empty() || !manual_models.is_empty() => {
                let exit = match super::native_route_plan::provider_exit(
                    settings, p, kind, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                let Some(ticket)=ticket else{continue};
                match refresh_openai_compat(
                    ticket, client,
                    &exit,
                    models,
                    id,
                    base_url,
                    api_key,
                    Some(&selected),
                    Some(&manual_models),
                )
                .await
                {
                    Ok(n) => total += n,
                    Err(e) => errors.push(format!("{id}: {e}")),
                }
            }
            ("zai", _) | (_, "zai") => {
                if !has_enabled_account(settings, "/zai/accounts") {
                    models.remove_provider("zai");
                    continue;
                }
                let mut keep = HashSet::new();
                for &(mid, ctx, out) in ZAI_CATALOG {
                    if !is_selected("zai", mid, &selected) {
                        continue;
                    }
                    let full = format!("zai/{mid}");
                    models.refresh(ModelRecord {
                        id: full.clone(),
                        provider_id: "zai".to_owned(),
                        upstream_id: mid.to_owned(),
                        name: mid.to_owned(),
                        state: ModelState::Available,
                        tools: true,
                        reasoning: true,
                        context: ctx,
                        output: out,
                        priority: 100,
                        ..ModelRecord::default()
                    });
                    keep.insert(full);
                    total += 1;
                }
                models.retain_provider_models("zai", &keep);
            }
            ("qwenwork", _) | (_, "qwenwork") => {
                if !has_enabled_account(settings, "/qwenwork/accounts") {
                    models.remove_provider("qwenwork");
                    continue;
                }
                let mut saved_ids: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                if let Some(arr) = settings.pointer("/qwenwork/accounts").and_then(Value::as_array) {
                    for acct in arr {
                        if !acct.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                            continue;
                        }
                        if let Some(fmts) = acct.get("formats").and_then(Value::as_object) {
                            for k in fmts.keys() {
                                if seen.insert(k.clone()) {
                                    saved_ids.push(k.clone());
                                }
                            }
                        }
                        for mid in extract_string_list(acct.get("models")) {
                            if seen.insert(mid.clone()) {
                                saved_ids.push(mid);
                            }
                        }
                        for mid in extract_string_list(acct.get("chatModes")) {
                            if seen.insert(mid.clone()) {
                                saved_ids.push(mid);
                            }
                        }
                    }
                }
                let mut keep = HashSet::new();
                if saved_ids.is_empty() {
                    for &(mid, name, ctx, reasoning) in QWENWORK_FALLBACK_MODELS {
                        if !is_selected("qwenwork", mid, &selected) {
                            continue;
                        }
                        let full = format!("qwenwork/{mid}");
                        models.refresh(ModelRecord {
                            id: full.clone(),
                            provider_id: "qwenwork".to_owned(),
                            upstream_id: mid.to_owned(),
                            name: name.to_owned(),
                            state: ModelState::Available,
                            tools: true,
                            reasoning,
                            context: ctx,
                            priority: 100,
                            ..ModelRecord::default()
                        });
                        keep.insert(full);
                        total += 1;
                    }
                } else {
                    for mid in saved_ids {
                        if !is_selected("qwenwork", &mid, &selected) {
                            continue;
                        }
                        let full = format!("qwenwork/{mid}");
                        models.refresh(ModelRecord {
                            id: full.clone(),
                            provider_id: "qwenwork".to_owned(),
                            upstream_id: mid.clone(),
                            name: mid,
                            state: ModelState::Available,
                            tools: true,
                            reasoning: true,
                            priority: 100,
                            ..ModelRecord::default()
                        });
                        keep.insert(full);
                        total += 1;
                    }
                }
                models.retain_provider_models("qwenwork", &keep);
            }
            ("workbuddy", _) | (_, "workbuddy") => {
                if !has_enabled_account(settings, "/workbuddy/accounts") {
                    models.remove_provider("workbuddy");
                    continue;
                }
                let mut saved_ids: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                let mut paid = HashSet::new();
                if let Some(arr) = settings.pointer("/workbuddy/accounts").and_then(Value::as_array) {
                    for acct in arr {
                        if !acct.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                            continue;
                        }
                        paid.extend(extract_string_list(acct.get("paidModelIds")));
                        for mid in extract_string_list(acct.get("models")) {
                            if seen.insert(mid.clone()) {
                                saved_ids.push(mid);
                            }
                        }
                    }
                }
                let mut keep = HashSet::new();
                for mid in saved_ids {
                    if (selected.is_empty() && paid.contains(&mid)) || !is_selected("workbuddy", &mid, &selected) {
                        continue;
                    }
                    let full = format!("workbuddy/{mid}");
                    models.refresh(ModelRecord {
                        id: full.clone(),
                        provider_id: "workbuddy".to_owned(),
                        upstream_id: mid.clone(),
                        name: mid,
                        state: ModelState::Available,
                        tools: true,
                        reasoning: true,
                        priority: 100,
                        ..ModelRecord::default()
                    });
                    keep.insert(full);
                    total += 1;
                }
                if !seen.is_empty() {
                    models.retain_provider_models("workbuddy", &keep);
                }
            }
            ("deepai", _) | (_, "deepai") => {
                let exit = match super::native_route_plan::provider_exit(
                    settings, p, kind, proxies, now_ms,
                ) {
                    Ok((_, e)) => e,
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        continue;
                    }
                };
                let url_base = settings
                    .pointer("/deepai/origin")
                    .or_else(|| settings.pointer("/deepai/settings/origin"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                    .or_else(|| (!base_url.trim().is_empty()).then_some(base_url.trim()))
                    .unwrap_or(providers.deepai.base_url.as_str());
                let key = settings
                    .pointer("/deepai/accounts")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .find(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                    })
                    .and_then(|a| {
                        a.get("apiKey")
                            .or_else(|| a.get("accessToken"))
                            .and_then(Value::as_str)
                    });
                let Some(key) = key.filter(|s| !s.is_empty()) else {
                    continue;
                };
                let mut lane = super::native_deepai_app::effective_deepai_lane(settings);
                let models_url = super::native_deepai_stream::deepai_model_url(url_base, "/models");
                let fetch = |l: &str| {
                    let hdrs = super::native_deepai_stream::build_deepai_headers(
                        key, l, None, None, None, None, false,
                    );
                    super::native_exit_resolver::request_for_exit(
                        client,
                        &exit,
                        reqwest::Method::GET,
                        &models_url,
                    )
                    .map(|r| r.headers(hdrs))
                };
                let seed_fallback = |models: &ModelRegistry, total: &mut usize| {
                    if is_selected("deepai", "glm-5.3-flash", &selected) {
                        models.refresh(ModelRecord {
                            id: "deepai/glm-5.3-flash".to_owned(),
                            provider_id: "deepai".to_owned(),
                            upstream_id: "glm-5.3-flash".to_owned(),
                            name: "GLM 5.3 Flash".to_owned(),
                            api: "openai-completions".to_owned(),
                            state: ModelState::Available,
                            tools: true,
                            reasoning: true,
                            context: 320_000,
                            output: 131_072,
                            priority: 100,
                            ..ModelRecord::default()
                        });
                        *total += 1;
                    }
                };
                let mut resp = match fetch(&lane) {
                    Ok(r) => match r.send().await {
                        Ok(res) => res,
                        Err(e) => {
                            errors.push(format!("{id}: {e}"));
                            seed_fallback(models, &mut total);
                            continue;
                        }
                    },
                    Err(e) => {
                        errors.push(format!("{id}: {e}"));
                        seed_fallback(models, &mut total);
                        continue;
                    }
                };
                if resp.status().as_u16() == 426
                    && let Ok(next_lane) = providers
                        .deepai
                        .detect_lane_via_exit(&exit, key, &lane, Some(url_base))
                        .await
                    && next_lane != lane
                {
                    lane = next_lane;
                    if let Ok(r) = fetch(&lane)
                        && let Ok(res) = r.send().await
                    {
                        resp = res;
                    }
                }
                if !resp.status().is_success() {
                    errors.push(format!("{id}: HTTP {}", resp.status().as_u16()));
                    seed_fallback(models, &mut total);
                    continue;
                }
                let Ok(doc) = resp.json::<Value>().await else {
                    errors.push(format!("{id}: invalid catalog JSON"));
                    seed_fallback(models, &mut total);
                    continue;
                };
                let list = doc
                    .get("models")
                    .or_else(|| doc.get("data"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut keep = HashSet::new();
                for entry in list {
                    let Some(mid) = entry.get("id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                        continue;
                    };
                    if entry.get("available").and_then(Value::as_bool) == Some(false) {
                        continue;
                    }
                    if !is_selected("deepai", mid, &selected) {
                        continue;
                    }
                    let name = entry
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(mid)
                        .to_owned();
                    let api = entry
                        .get("api")
                        .and_then(Value::as_str)
                        .unwrap_or("openai-completions")
                        .to_owned();
                    let context = entry
                        .get("contextWindow")
                        .or_else(|| entry.get("context_length"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let output = entry
                        .get("maxTokens")
                        .or_else(|| entry.get("max_output_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(131_072);
                    let full = format!("deepai/{mid}");
                    models.refresh(ModelRecord {
                        id: full.clone(),
                        provider_id: "deepai".to_owned(),
                        upstream_id: mid.to_owned(),
                        name,
                        api,
                        state: ModelState::Available,
                        tools: true,
                        reasoning: entry.get("reasoning").and_then(Value::as_bool).unwrap_or(true),
                        context,
                        output,
                        priority: 100,
                        ..ModelRecord::default()
                    });
                    keep.insert(full);
                    total += 1;
                }
                if !keep.is_empty() {
                    models.retain_provider_models("deepai", &keep);
                } else {
                    seed_fallback(models, &mut total);
                }
            }
            ("freebuff", _) | (_, "freebuff") => {
                let cached = providers.freebuff.cached_models();
                let mut keep = HashSet::new();
                if super::native_workspace::active(settings) {
                    if let Some(mid)=settings["freebuff"]["workspace"]["model"].as_str().filter(|v|!v.is_empty()) {
                        let id=format!("freebuff/{mid}");
                        models.refresh(ModelRecord{id:id.clone(),provider_id:"freebuff".into(),upstream_id:mid.into(),name:mid.into(),priority:100,..Default::default()});
                        keep.insert(id);
                        total+=1;
                    }
                    models.retain_provider_models("freebuff",&keep);
                    continue;
                }
                if cached.is_empty() {
                    for m in super::native_freebuff_catalog::compiled_default_models(now_ms) {
                        let mid = m.get("id").and_then(Value::as_str).unwrap_or("");
                        if mid.is_empty()
                            || !m.get("availableNow").and_then(Value::as_bool).unwrap_or(true)
                            || !is_selected("freebuff", mid, &selected)
                        {
                            continue;
                        }
                        let full = format!("freebuff/{mid}");
                        models.refresh(ModelRecord {
                            id: full.clone(),
                            provider_id: "freebuff".to_owned(),
                            upstream_id: mid.to_owned(),
                            name: m.get("displayName").and_then(Value::as_str).unwrap_or(mid).to_owned(),
                            state: ModelState::Available,
                            reasoning: m.get("efforts").is_some_and(Value::is_array),
                            context: m.get("contextWindow").and_then(Value::as_u64).unwrap_or(128_000),
                            priority: 100,
                            ..ModelRecord::default()
                        });
                        keep.insert(full);
                        total += 1;
                    }
                } else {
                    for mid in &cached {
                        if !is_selected("freebuff", mid, &selected) {
                            continue;
                        }
                        let full = format!("freebuff/{mid}");
                        models.refresh(ModelRecord {
                            id: full.clone(),
                            provider_id: "freebuff".to_owned(),
                            upstream_id: mid.clone(),
                            name: mid.clone(),
                            state: ModelState::Available,
                            priority: 100,
                            ..ModelRecord::default()
                        });
                        keep.insert(full);
                        total += 1;
                    }
                }
                if !keep.is_empty() {
                    models.retain_provider_models("freebuff", &keep);
                }
            }
            _ => {}
        }
    }
    for (p,ticket) in targets.iter().zip(&tickets) {
        let record = ||{models.record_catalog(std::slice::from_ref(p),&errors);Ok(0)};
        if let Some(ticket)=ticket {let _=ticket.publish(record);} else {let _=record();}
    }
    models.apply_preferences(settings);
    (total, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn workbuddy_sync_requires_explicit_paid_models_and_drops_stale_choices() {
        let reg = ModelRegistry::default();
        let providers = ProviderRegistry::default();
        let proxies = super::super::proxy_pool::ProxyPool::default();
        let client = reqwest::Client::new();
        for (selected, expected) in [(json!(["workbuddy/global:p"]),1),(json!([]),0),
            (json!(["global:p"]),1),(json!(["unknown"]),0)] {
            let settings=json!({"providers":[{"id":"workbuddy","enabled":true,"selected":selected}],
                "workbuddy":{"accounts":[{"models":["global:p"],"paidModelIds":["global:p"]},
                    {"enabled":false,"models":["global:off"]}]}});
            let (n,errors)=sync_from_settings(&client,&providers,&reg,&proxies,&settings,None,1).await;
            assert!(errors.is_empty());
            assert_eq!(n,expected);
            assert_eq!(reg.get("workbuddy/global:p").is_some(),expected==1);
            assert!(reg.get("workbuddy/global:off").is_none());
        }
    }

    #[tokio::test]
    async fn discovers_kilo_and_openai_models_into_registry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/kilo/models",
                get(|| async {
                    axum::Json(json!({
                        "data": [
                            { "id": "free-1", "isFree": true },
                            { "id": "paid-1", "isFree": false }
                        ]
                    }))
                }),
            )
            .route(
                "/openai/models",
                get(|| async { axum::Json(json!({ "data": [{ "id": "gpt-test" }] })) }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let reg = ModelRegistry::default();
        assert_eq!(
            sync_kilo_models_via_exit(
                &client,
                &Exit::Direct {},
                &reg,
                &format!("http://{addr}/kilo"),
                None,
                &[],
            )
            .await
            .unwrap(),
            1
        );
        assert_eq!(
            sync_openai_compat_models_via_exit(
                &client,
                &Exit::Direct {},
                &reg,
                "custom",
                &format!("http://{addr}/openai"),
                None,
                None,
                None,
            )
            .await
            .unwrap(),
            1
        );
        assert!(reg.get("kilo/free-1").is_some());
        assert!(reg.get("kilo/paid-1").is_none());
        assert!(reg.get("custom/gpt-test").is_some());

        let selected = vec!["manual-1".to_owned()];
        let manual = vec!["manual-1".to_owned(), "manual-2".to_owned()];
        assert_eq!(
            sync_openai_compat_models_via_exit(
                &client,
                &Exit::Direct {},
                &reg,
                "custom",
                &format!("http://{addr}/openai"),
                None,
                Some(&selected),
                Some(&manual),
            )
            .await
            .unwrap(),
            1
        );
        assert!(reg.get("custom/manual-1").is_some());
        assert!(reg.get("custom/gpt-test").is_none());
        assert!(reg.get("custom/manual-2").is_none());

        let providers = ProviderRegistry::default();
        let proxies = super::super::proxy_pool::ProxyPool::default();
        let settings_on = json!({
            "providers": [{ "id": "zai", "kind": "zai", "enabled": true }],
            "zai": { "accounts": [{ "id": "a1", "enabled": true }] }
        });
        let (n, errs) = sync_from_settings(&client, &providers, &reg, &proxies, &settings_on, None, 1).await;
        assert!(errs.is_empty());
        assert_eq!(n, 2);
        assert!(reg.get("zai/GLM-5.4").is_some());
        assert!(reg.get("zai/GLM-5.3-Flash").is_some());

        let settings_off = json!({
            "providers": [{ "id": "zai", "kind": "zai", "enabled": true }],
            "zai": { "accounts": [] }
        });
        let (n2, _) = sync_from_settings(&client, &providers, &reg, &proxies, &settings_off, None, 1).await;
        assert_eq!(n2, 0);
        assert!(reg.get("zai/GLM-5.4").is_none());
    }
}

#[cfg(test)]
#[path = "catalog_refresh_tests.rs"]
mod catalog_refresh_tests;
