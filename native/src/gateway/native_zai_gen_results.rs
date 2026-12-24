//! Disk result parsing, OAuth CLI exchange registration, blocked-domain persistence,
//! inbox invalidation, and Windows/Unix worker cleanup for the Z.ai generator.
use super::native_zai_client;
use super::pool_coordinator::PoolCoordinator;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub fn generator_output_dir(state_dir: &Path) -> PathBuf {
    let dir = state_dir.join("zai").join("generator");
    let _ = std::fs::create_dir_all(dir.join("results"));
    let _ = std::fs::create_dir_all(dir.join("logs").join("workers"));
    dir
}

/// Parses `email:password:[refreshCookie:]eyJ...` lines written by `resources/generator/main.py`.
pub fn parse_account_line(line: &str) -> Option<(String, String, Option<String>, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let jwt_idx = trimmed.find(":eyJ")?;
    let token = trimmed[jwt_idx + 1..].trim();
    if token.split('.').count() != 3 || !token.starts_with("eyJ") {
        return None;
    }
    let head = &trimmed[..jwt_idx];
    let mut parts = head.splitn(3, ':');
    let email = parts.next()?.trim().to_ascii_lowercase();
    if !email.contains('@') {
        return None;
    }
    let password = parts.next().unwrap_or("").trim().to_owned();
    let refresh_cookie = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some((email, password, refresh_cookie, token.to_owned()))
}

fn collect_result_files(gen_dir: &Path, worker_id: Option<&str>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(wid) = worker_id {
        for name in [
            format!("accounts{wid}.txt"),
            format!("startplan{wid}.txt"),
            format!("starter{wid}.txt"),
            format!("accounts500m{wid}.txt"),
        ] {
            let p = gen_dir.join("results").join(&name);
            if p.is_file() {
                files.push(p);
            }
        }
    } else {
        for base in [gen_dir.join("results"), gen_dir.to_path_buf()] {
            let Ok(entries) = std::fs::read_dir(&base) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let n = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if p.is_file()
                    && n.ends_with(".txt")
                    && (n.starts_with("accounts")
                        || n.starts_with("startplan")
                        || n.starts_with("starter"))
                {
                    files.push(p);
                }
            }
        }
    }
    files
}

pub type ImportSummary = (usize, Vec<String>, Option<(String, String)>, Option<Value>);

fn read_last_plan_rec(gen_dir: &Path, worker_id: Option<&str>) -> Option<Value> {
    let wid = worker_id?;
    let p = gen_dir.join("results").join(format!("plans{wid}.jsonl"));
    std::fs::read_to_string(&p)
        .ok()?
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .next_back()
}

/// Offline disk import (used for tests or failed/stopped workers where no OAuth exchange runs).
pub fn import_disk_results(
    state_dir: &Path,
    worker_id: Option<&str>,
    pool: Option<&PoolCoordinator>,
) -> ImportSummary {
    let gen_dir = generator_output_dir(state_dir);
    let files = collect_result_files(&gen_dir, worker_id);
    let mut last_cred: Option<(String, String)> = None;
    let mut emails: Vec<String> = Vec::new();
    let mut parsed: Vec<(String, String, Option<String>, String)> = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let Some((email, password, refresh_cookie, token)) = parse_account_line(line) else {
                continue;
            };
            last_cred = Some((email.clone(), password.clone()));
            parsed.push((email, password, refresh_cookie, token));
        }
    }
    let mut imported = 0usize;
    if !parsed.is_empty() {
        let mut updated_snap = None;
        let saved = crate::storage::update_settings(state_dir, |s| {
            for (email, password, refresh_cookie, token) in &parsed {
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(email));
                obj.insert("email".into(), json!(email));
                obj.insert("token".into(), json!(token));
                obj.insert("enabled".into(), json!(true));
                obj.insert("source".into(), json!("generator"));
                if !password.is_empty() {
                    obj.insert("password".into(), json!(password));
                }
                if let Some(rc) = refresh_cookie {
                    obj.insert("refreshCookie".into(), json!(rc));
                }
                if super::account_store::upsert_account(s, "zai", &obj).is_ok() {
                    imported += 1;
                    if !emails.contains(email) {
                        emails.push(email.clone());
                    }
                }
            }
            if imported > 0 {
                updated_snap = Some(s.clone());
            }
            Ok::<_, ()>(())
        });
        if let (Ok(Ok(())), Some(snap), Some(p)) = (saved, updated_snap, pool) {
            super::account_store::sync_into_pool(&snap, "zai", p);
        }
    }
    (
        imported,
        emails,
        last_cred,
        read_last_plan_rec(&gen_dir, worker_id),
    )
}

/// Exact port of `backend/providers/zai/generator.ts:registerGeneratedAccount` + disk scan:
/// exchanges each `chat.z.ai` JWT via OAuth CLI into a ZCode coding JWT, fetches live billing
/// balance, saves vault BEFORE syncing pool, and records email in `registered.json`.
pub async fn register_disk_results_live(
    client: &reqwest::Client,
    state_dir: &Path,
    worker_id: Option<&str>,
    base: &str,
    ver: &str,
    pool: Option<&PoolCoordinator>,
) -> ImportSummary {
    let gen_dir = generator_output_dir(state_dir);
    let files = collect_result_files(&gen_dir, worker_id);
    let plan_rec = read_last_plan_rec(&gen_dir, worker_id);
    let hinted = plan_rec.as_ref().is_some_and(|r| {
        r.get("starter").and_then(Value::as_bool) == Some(true)
            || r.get("start_plan").and_then(Value::as_bool) == Some(true)
            || r.get("giveaway500").and_then(Value::as_bool) == Some(true)
    });
    let mut last_cred: Option<(String, String)> = None;
    let mut emails: Vec<String> = Vec::new();
    let mut imported = 0usize;
    let mut seen = HashSet::new();
    // Deduplicate against previously registered accounts when scanning all disk results.
    // Accept both `{ "emails": [...] }` (current writer) and legacy `[...]` array formats.
    if worker_id.is_none()
        && let Ok(txt) = std::fs::read_to_string(gen_dir.join("registered.json"))
        && let Ok(doc) = serde_json::from_str::<Value>(&txt)
    {
        let arr = doc
            .as_array()
            .or_else(|| doc.get("emails").and_then(Value::as_array));
        if let Some(items) = arr {
            for em in items.iter().filter_map(Value::as_str) {
                seen.insert(em.trim().to_ascii_lowercase());
            }
        }
    }
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let Some((email, password, refresh_cookie, chat_tok)) = parse_account_line(line) else {
                continue;
            };
            last_cred = Some((email.clone(), password.clone()));
            if !seen.insert(email.clone()) {
                continue;
            }
            let device_mid = uuid::Uuid::new_v4().to_string();
            let exit = super::compatible_exit::Exit::Direct {};
            let mut minted = None;
            for attempt in 0..3 {
                if let Ok(res) = native_zai_client::exchange_chat_for_zcode_jwt(
                    client,
                    &exit,
                    base,
                    ver,
                    &email,
                    &chat_tok,
                    refresh_cookie.as_deref(),
                    &device_mid,
                )
                .await
                {
                    minted = Some(res);
                    break;
                }
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
            }
            let (final_tok, cur_chat, cur_cookie) =
                minted.unwrap_or_else(|| (chat_tok.clone(), chat_tok.clone(), refresh_cookie.clone()));
            let raw_bal = native_zai_client::fetch_balance(
                client,
                &exit,
                base,
                ver,
                &final_tok,
                &device_mid,
            )
            .await
            .ok();
            if native_zai_client::adopt_generated_account(
                state_dir,
                &gen_dir,
                &email,
                &final_tok,
                &cur_chat,
                &password,
                cur_cookie.as_deref(),
                &device_mid,
                raw_bal.as_ref(),
                hinted,
                pool,
            )
            .is_ok()
            {
                imported += 1;
                emails.push(email);
            }
        }
    }
    (imported, emails, last_cred, plan_rec)
}

pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/pid", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = pid;
    }
}

pub fn remove_worker_profiles(out_dir: &Path, worker_id: &str) {
    let profiles = out_dir.join("profiles");
    let Ok(entries) = std::fs::read_dir(&profiles) else {
        return;
    };
    let prefix: String = worker_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if s == format!(".pw-profile{worker_id}")
            || s.starts_with(&format!(".pw-profile-{prefix}-"))
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub fn mark_domain_blocked(state_dir: &Path, domain: &str) {
    let clean = domain.trim().trim_start_matches('@').to_ascii_lowercase();
    if clean.is_empty() {
        return;
    }
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(m) = s
            .as_object_mut()
            .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            .and_then(|z| z.entry("mail").or_insert_with(|| json!({})).as_object_mut())
        {
            let arr = m.entry("blockedDomains").or_insert_with(|| json!([]));
            if let Some(list) = arr.as_array_mut()
                && !list
                    .iter()
                    .any(|x| x.as_str().is_some_and(|v| v.eq_ignore_ascii_case(&clean)))
            {
                list.push(json!(clean));
                return Ok(());
            }
        }
        Err(())
    });
}

pub fn invalidate_inbox(state_dir: &Path) {
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(m) = s
            .as_object_mut()
            .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            .and_then(|z| z.entry("mail").or_insert_with(|| json!({})).as_object_mut())
        {
            m.insert("inboxOk".into(), json!(false));
        }
        Ok::<_, ()>(())
    });
}

/// Resolves a worker exit strictly from connected Surfshark/Psiphon regions, pool, pin, or direct.
/// Returns `(ip_source, exit_label, proxy_url, use_pool, require_proxy)`.
pub fn resolve_worker_exit(
    ip_sources: &[String],
    pinned: &str,
    vpn_mode: &str,
    vpn_pick: &str,
    seq: u64,
) -> Result<(String, Option<String>, String, bool, bool), String> {
    let want_vpn = ip_sources
        .iter()
        .any(|s| matches!(s.as_str(), "surfshark" | "psiphon"));
    let mut vpn_choices: Vec<(&'static str, String, u16)> = Vec::new();
    for src in ip_sources {
        match src.as_str() {
            "surfshark" => {
                for (region, port, _) in super::native_surfshark::ready_regions_with_info() {
                    vpn_choices.push(("surfshark", region, port));
                }
            }
            "psiphon" => {
                for (region, port, _) in super::native_psiphon::ready_regions_with_info() {
                    vpn_choices.push(("psiphon", region, port));
                }
            }
            _ => {}
        }
    }
    if !vpn_choices.is_empty() {
        let pick = if vpn_mode == "single" && !vpn_pick.is_empty() {
            vpn_choices
                .iter()
                .find(|(src, region, _)| {
                    format!("{src}:{region}") == vpn_pick || region == vpn_pick
                })
                .unwrap_or(&vpn_choices[0])
        } else {
            &vpn_choices[(seq as usize) % vpn_choices.len()]
        };
        return Ok((
            pick.0.to_owned(),
            Some(format!("{} · {}", pick.0, pick.1)),
            format!("socks5://127.0.0.1:{}", pick.2),
            false,
            true,
        ));
    }
    for src in ip_sources {
        match src.as_str() {
            "pool" => return Ok(("pool".to_owned(), None, String::new(), true, false)),
            "pin" if !pinned.is_empty() => {
                return Ok(("pin".to_owned(), None, pinned.to_owned(), false, true));
            }
            "direct" => return Ok(("direct".to_owned(), None, String::new(), false, false)),
            _ => {}
        }
    }
    if want_vpn {
        return Err(
            "Selected VPN exit is not connected. Connect Surfshark or Psiphon first.".to_owned(),
        );
    }
    Ok(("direct".to_owned(), None, String::new(), false, false))
}

/// Normalizes wildcard bind addresses (`0.0.0.0`, `::`, `[::]`) to `127.0.0.1` for local workers.
pub fn normalize_hub_url(address: &str, fallback_url: &str) -> String {
    let raw = if !address.is_empty() && !address.ends_with(":0") {
        format!("http://{address}")
    } else {
        fallback_url.to_owned()
    };
    raw.replace("://0.0.0.0:", "://127.0.0.1:")
        .replace("://[::]:", "://127.0.0.1:")
        .replace("://:::", "://127.0.0.1:")
}

/// Strips ANSI CSI escape sequences from worker logs before Copy Log / UI display.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Resolves usable mail domains honoring `blockedDomains`, `rotateDomains`, and `activeDomain`.
pub fn usable_mail_domains(settings: &Value) -> (String, String, Vec<String>) {
    let mail = settings
        .get("zai")
        .and_then(|z| z.get("mail"))
        .cloned()
        .unwrap_or(json!({}));
    let inbox_url = mail
        .get("inboxUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let inbox_secret = mail
        .get("inboxSecret")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let blocked: Vec<String> = mail
        .get("blockedDomains")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let mut domains = Vec::new();
    if let Some(arr) = mail.get("domains").and_then(Value::as_array) {
        for item in arr {
            let (raw, enabled) = if let Some(s) = item.as_str() {
                (s, true)
            } else if let Some(obj) = item.as_object() {
                (
                    obj.get("domain").and_then(Value::as_str).unwrap_or(""),
                    obj.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                )
            } else {
                continue;
            };
            let clean = raw.trim().to_ascii_lowercase();
            if enabled
                && !clean.is_empty()
                && !blocked.contains(&clean)
                && !domains.contains(&clean)
            {
                domains.push(clean);
            }
        }
    } else if let Some(d) = mail
        .get("domain")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && !blocked.contains(s))
    {
        domains.push(d);
    }
    let rotate = mail
        .get("rotateDomains")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let active = mail
        .get("activeDomain")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !active.is_empty() && let Some(pos) = domains.iter().position(|d| d == &active) {
        let chosen = domains.remove(pos);
        if rotate {
            domains.insert(0, chosen);
        } else {
            domains = vec![chosen];
        }
    }
    (inbox_url, inbox_secret, domains)
}

/// Computes `ZAI_ROUTE_POLICY` for Auto Generate workers (`"proxy"` or `"direct"`),
/// matching `backend/providers/zai/generator.ts:769`.
pub fn auto_route_policy(use_pool: bool, proxy: &str) -> &'static str {
    if use_pool || !proxy.trim().is_empty() {
        "proxy"
    } else {
        "direct"
    }
}

/// Creates `<out_dir>/auto-private` and returns the absolute per-worker JSON route handoff path
/// expected by `resources/generator/main.py:_save_auto_route_metadata`.
/// Uses `std::path::absolute` rather than `canonicalize` to avoid `\\?\` verbatim prefixes on Windows.
pub fn prepare_auto_route_file(out_dir: &Path, worker_id: &str) -> Option<PathBuf> {
    let private_dir = out_dir.join("auto-private");
    std::fs::create_dir_all(&private_dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&private_dir, std::fs::Permissions::from_mode(0o700));
    }
    let abs_dir = std::path::absolute(&private_dir).unwrap_or(private_dir);
    Some(abs_dir.join(format!("{worker_id}.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_auto_route_policy_and_prepares_auto_private_file() {
        assert_eq!(auto_route_policy(false, ""), "direct");
        assert_eq!(auto_route_policy(false, "   "), "direct");
        assert_eq!(auto_route_policy(true, ""), "proxy");
        assert_eq!(auto_route_policy(false, "http://127.0.0.1:12345"), "proxy");

        let tmp = tempfile::tempdir().unwrap();
        let route_file = prepare_auto_route_file(tmp.path(), "w-1-abc").unwrap();
        assert!(route_file.is_absolute());
        assert_eq!(
            route_file.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()),
            Some("auto-private")
        );
        assert!(route_file.parent().unwrap().is_dir());
        assert_eq!(
            route_file.file_name().and_then(|s| s.to_str()),
            Some("w-1-abc.json")
        );
    }
}
