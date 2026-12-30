//! Platform-specific relay deployment builders for Vercel, Netlify, Cloudflare Workers,
//! and Deno Deploy. Called by `native_relay_deploy::deploy_relay`.
use super::compatible_exit::Exit;
use super::native_relay_deploy::{
    DeployInput, Endpoints, api_json, extract_reason, hex_lower, is_valid_name, named, pct_encode,
    rand_bytes, redact, send_platform, slug, store_zip,
};
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, SHA256, digest};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const VERCEL_SRC: &str = include_str!("../../../../relays/vercel-bun/api/relay.js");
const NETLIFY_SRC: &str = include_str!("../../../../relays/netlify-relay.js");
const CLOUDFLARE_SRC: &str = include_str!("../../../../relays/cloudflare-worker.js");
const DENO_SRC: &str = include_str!("../../../../relays/deno-relay.js");

fn check_name_access(platform: &str, status: u16) -> Result<(), (u16, String)> {
    if matches!(status, 401 | 403) {
        return Err((400, format!("{platform} refused the request (HTTP {status}), check the token and its permissions.")));
    }
    Ok(())
}

fn valid_region(raw: Option<&str>) -> String {
    let r = raw.unwrap_or("");
    let b = r.as_bytes();
    if b.len() == 4 && b[..3].iter().all(u8::is_ascii_lowercase) && b[3].is_ascii_digit() {
        r.to_owned()
    } else {
        "fra1".to_owned()
    }
}

pub(super) async fn deploy_vercel(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    i: &DeployInput,
    access: &str,
) -> Result<
    (
        String,
        String,
        bool,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    (u16, String),
> {
    let region = valid_region(i.region.as_deref());
    let name = named(i, &format!("polygate-relay-{region}"))?;
    let secrets = [i.token.as_str(), access];
    let team_q = i
        .team_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|t| format!("&teamId={}", pct_encode(t)))
        .unwrap_or_default();
    let node = i.runtime.as_deref() == Some("node");
    if i.update.is_none() {
        let check_url = format!(
            "{}/v9/projects/{}{}",
            ep.vercel,
            pct_encode(&name),
            if team_q.is_empty() {
                String::new()
            } else {
                format!("?{}", &team_q[1..])
            }
        );
        let mut h = BTreeMap::new();
        h.insert("authorization".into(), format!("Bearer {}", i.token));
        let (st, _, _) =
            send_platform(client, exit.clone(), &check_url, "GET", h, None, None, None).await?;
        if (200..300).contains(&st) {
            return Err((
                409,
                format!("A Vercel project named \"{name}\" already exists in this account."),
            ));
        }
        check_name_access("Vercel", st)?;
        if st != 404 {
            return Err((
                502,
                format!("Vercel could not confirm that the project name is available (HTTP {st})."),
            ));
        }
    }
    let mut cfg = json!({
        "regions": [region],
        "rewrites": [{ "source": "/(.*)", "destination": "/api/relay" }],
        "functions": { "api/relay.js": { "maxDuration": 300 } },
    });
    if !node {
        cfg["bunVersion"] = json!("1.x");
    }
    let mut pkg = json!({ "name": name, "private": true });
    if node {
        pkg["type"] = json!("module");
    }
    let body = json!({
        "name": name,
        "target": "production",
        "regions": [region],
        "projectSettings": { "framework": null, "serverlessFunctionRegion": region },
        "env": { "POLYGATE_RELAY_TOKEN": access },
        "files": [
            { "file": "api/relay.js", "data": VERCEL_SRC, "encoding": "utf-8" },
            { "file": "vercel.json", "data": cfg.to_string(), "encoding": "utf-8" },
            { "file": "package.json", "data": pkg.to_string(), "encoding": "utf-8" },
        ],
    });
    let mut d = api_json(
        client,
        exit.clone(),
        "Vercel",
        &format!(
            "{}/v13/deployments?skipAutoDetectionConfirmation=1{team_q}",
            ep.vercel
        ),
        "POST",
        &i.token,
        Some(body),
        &[],
        &secrets,
    )
    .await?;
    let deploy_id = d.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let deadline = Instant::now() + Duration::from_secs(120);
    while d.get("readyState").and_then(Value::as_str) != Some("READY") && Instant::now() < deadline
    {
        let st = d.get("readyState").and_then(Value::as_str).unwrap_or("");
        if matches!(st, "ERROR" | "CANCELED") {
            let msg = d.get("errorMessage").and_then(Value::as_str).unwrap_or("");
            return Err((
                502,
                format!(
                    "Vercel could not build the relay ({st}: {}).",
                    redact(msg, &secrets)
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(ep.poll_ms)).await;
        let poll_q = if team_q.is_empty() {
            String::new()
        } else {
            format!("?{}", &team_q[1..])
        };
        d = api_json(
            client,
            exit.clone(),
            "Vercel",
            &format!(
                "{}/v13/deployments/{}{poll_q}",
                ep.vercel,
                pct_encode(&deploy_id)
            ),
            "GET",
            &i.token,
            None,
            &[],
            &secrets,
        )
        .await?;
    }
    if d.get("readyState").and_then(Value::as_str) != Some("READY") {
        return Err((
            502,
            "Vercel did not finish the deployment within two minutes.".into(),
        ));
    }
    let aliases = d.get("alias").and_then(Value::as_array);
    let production = format!("{name}.vercel.app");
    let alias = aliases
        .and_then(|arr| {
            let is_ephemeral = |a: &str| {
                a.split('-').any(|seg| {
                    seg.len() == 9
                        && seg
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                        && seg.bytes().any(|b| b.is_ascii_digit())
                        && seg.bytes().any(|b| b.is_ascii_lowercase())
                })
            };
            // Always prefer the project's clean production domain. Vercel also lists
            // `<project>-<team>-<id>.vercel.app`, which requires Vercel SSO auth and
            // breaks relay clients.
            arr.iter()
                .filter_map(Value::as_str)
                .find(|a| *a == production)
                .or_else(|| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .find(|a| a.ends_with(".vercel.app") && !is_ephemeral(a))
                })
                .or_else(|| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .find(|a| a.ends_with(".vercel.app"))
                })
                .or_else(|| arr.first().and_then(Value::as_str))
        })
        .or_else(|| d.get("url").and_then(Value::as_str))
        .unwrap_or(&production);
    let url = format!("https://{alias}");
    let runtime = if node { "node-bun-ciphers" } else { "bun" }.to_owned();
    Ok((name, url, false, runtime, Some(region), None, None))
}

pub(super) async fn deploy_netlify(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    i: &DeployInput,
    access: &str,
) -> Result<
    (
        String,
        String,
        bool,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    (u16, String),
> {
    let secrets = [i.token.as_str(), access];
    let mut name = named(i, "polygate-relay")?;
    let site = if let Some(upd) = &i.update {
        let target = upd
            .site_id
            .clone()
            .unwrap_or_else(|| format!("{name}.netlify.app"));
        api_json(
            client,
            exit.clone(),
            "Netlify",
            &format!("{}/sites/{}", ep.netlify, pct_encode(&target)),
            "GET",
            &i.token,
            None,
            &[],
            &secrets,
        )
        .await?
    } else {
        let mut created = Value::Null;
        for _ in 0..3 {
            let mut h = BTreeMap::new();
            h.insert("authorization".into(), format!("Bearer {}", i.token));
            h.insert("content-type".into(), "application/json".into());
            let (st, text, data) = send_platform(
                client,
                exit.clone(),
                &format!("{}/sites", ep.netlify),
                "POST",
                h,
                Some(json!({ "name": name })),
                None,
                None,
            )
            .await?;
            if (200..300).contains(&st) {
                created = data.unwrap_or_else(|| json!({}));
                break;
            }
            if st == 422 {
                let suf = rand_bytes::<2>().map_or_else(|_| "0000".into(), |b| hex_lower(&b));
                name = format!("{}-{suf}", slug(i.name.as_deref(), "polygate-relay"));
            } else {
                let out_st = if st == 401 { 400 } else { 502 };
                return Err((
                    out_st,
                    format!(
                        "Netlify refused the request (HTTP {st}): {}",
                        extract_reason(data.as_ref(), &text, &secrets)
                    ),
                ));
            }
        }
        created
    };
    let site_id = site
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| (502, "Netlify did not accept any site name.".to_owned()))?
        .to_owned();
    if let Some(s) = site.get("name").and_then(Value::as_str)
        && !s.is_empty()
    {
        name = s.to_owned();
    }
    let publish = publish_netlify(client, exit.clone(), ep, i, access, &site_id, &site).await;
    if let Err(error) = publish {
        if i.update.is_none() {
            let _ = api_json(
                client,
                exit,
                "Netlify",
                &format!("{}/sites/{}", ep.netlify, pct_encode(&site_id)),
                "DELETE",
                &i.token,
                None,
                &[],
                &secrets,
            )
            .await;
        }
        return Err(error);
    }
    let host = site
        .get("default_domain")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            site.get("ssl_url")
                .and_then(Value::as_str)
                .map(|s| s.trim_start_matches("https://").to_owned())
        })
        .unwrap_or_else(|| format!("{name}.netlify.app"));
    Ok((
        name,
        format!("https://{host}/.netlify/functions/relay"),
        true,
        "node-bun-ciphers".into(),
        None,
        Some(site_id),
        None,
    ))
}

pub(super) async fn deploy_cloudflare(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    i: &DeployInput,
    access: &str,
) -> Result<
    (
        String,
        String,
        bool,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    (u16, String),
> {
    let account = i
        .account_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if account.len() != 32 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err((
            400,
            "Enter the Cloudflare Account ID (32 hex chars).".into(),
        ));
    }
    let secrets = [i.token.as_str(), access];
    let base = format!("{}/accounts/{account}", ep.cloudflare);
    let name = named(i, "polygate-relay")?;
    if i.update.is_none() {
        let mut ch = BTreeMap::new();
        ch.insert("authorization".into(), format!("Bearer {}", i.token));
        let (st, _, _) = send_platform(
            client,
            exit.clone(),
            &format!("{base}/workers/scripts/{}", pct_encode(&name)),
            "GET",
            ch,
            None,
            None,
            None,
        )
        .await?;
        if (200..300).contains(&st) {
            return Err((
                409,
                format!("A Cloudflare Worker named {name} already exists. Pick another name."),
            ));
        }
        check_name_access("Cloudflare", st)?;
        if st != 404 {
            return Err((
                502,
                format!(
                    "Cloudflare could not confirm that the Worker name is available (HTTP {st})."
                ),
            ));
        }
    }
    let sub_doc = api_json(
        client,
        exit.clone(),
        "Cloudflare",
        &format!("{base}/workers/subdomain"),
        "GET",
        &i.token,
        None,
        &[],
        &secrets,
    )
    .await?;
    let sub = sub_doc
        .pointer("/result/subdomain")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                400,
                "This Cloudflare account has no workers.dev address yet.".into(),
            )
        })?
        .to_owned();
    let meta = json!({
        "main_module": "worker.js",
        "compatibility_date": "2025-01-01",
        "bindings": [{ "type": "secret_text", "name": "RELAY_TOKEN", "text": access }],
    });
    let mut h = BTreeMap::new();
    h.insert("authorization".into(), format!("Bearer {}", i.token));
    let (up_st, up_text, up_data) = send_platform(
        client,
        exit.clone(),
        &format!("{base}/workers/scripts/{}", pct_encode(&name)),
        "PUT",
        h,
        None,
        None,
        Some(json!([
            { "name": "metadata", "contentType": "application/json", "value": meta.to_string() },
            { "name": "worker.js", "filename": "worker.js", "contentType": "application/javascript+module", "value": CLOUDFLARE_SRC },
        ])),
    )
    .await?;
    if !(200..300).contains(&up_st)
        || up_data.as_ref().and_then(|d| d["success"].as_bool()) != Some(true)
    {
        return Err((
            502,
            format!(
                "Cloudflare refused the Worker upload (HTTP {up_st}): {}",
                extract_reason(up_data.as_ref(), &up_text, &secrets)
            ),
        ));
    }
    if let Err(err) = api_json(
        client,
        exit.clone(),
        "Cloudflare",
        &format!("{base}/workers/scripts/{}/subdomain", pct_encode(&name)),
        "POST",
        &i.token,
        Some(json!({ "enabled": true })),
        &[],
        &secrets,
    )
    .await
    {
        if i.update.is_none() {
            let mut dh = BTreeMap::new();
            dh.insert("authorization".into(), format!("Bearer {}", i.token));
            let _ = send_platform(
                client,
                exit,
                &format!("{base}/workers/scripts/{}", pct_encode(&name)),
                "DELETE",
                dh,
                None,
                None,
                None,
            )
            .await;
        }
        return Err(err);
    }
    Ok((
        name.clone(),
        format!("https://{name}.{sub}.workers.dev"),
        false,
        "cloudflare-worker".into(),
        None,
        None,
        Some(account),
    ))
}

pub(super) async fn deploy_deno(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    i: &DeployInput,
    access: &str,
) -> Result<
    (
        String,
        String,
        bool,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    (u16, String),
> {
    let raw_org = i
        .account_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let org = raw_org
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("")
        .to_owned();
    if !is_valid_name(&org) {
        return Err((400, "Enter your Deno Deploy organization slug.".into()));
    }
    let secrets = [i.token.as_str(), access];
    let name = named(i, "polygate-relay")?;
    let mut app_id = i
        .update
        .as_ref()
        .and_then(|u| u.site_id.clone())
        .unwrap_or_default();
    if i.update.is_none() {
        let mut ch = BTreeMap::new();
        ch.insert("authorization".into(), format!("Bearer {}", i.token));
        let (st, _, _) = send_platform(
            client,
            exit.clone(),
            &format!("{}/apps/{}", ep.deno, pct_encode(&name)),
            "GET",
            ch,
            None,
            None,
            None,
        )
        .await?;
        if (200..300).contains(&st) {
            return Err((
                409,
                format!("A Deno Deploy app named {name} already exists. Pick another name."),
            ));
        }
        check_name_access("Deno Deploy", st)?;
        if st != 404 {
            return Err((
                502,
                format!(
                    "Deno Deploy could not confirm that the app name is available (HTTP {st})."
                ),
            ));
        }
        let created = api_json(
            client,
            exit.clone(),
            "Deno Deploy",
            &format!("{}/apps", ep.deno),
            "POST",
            &i.token,
            Some(json!({
                "slug": name,
                "labels": { "custom.kind": "polygate-relay" },
                "config": { "install": "deno install", "runtime": { "type": "dynamic", "entrypoint": "main.ts" } },
            })),
            &[],
            &secrets,
        )
        .await?;
        app_id = created
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| (502, "Deno Deploy did not return an app ID.".to_owned()))?
            .to_owned();
    } else if app_id.is_empty() {
        let info = api_json(
            client,
            exit.clone(),
            "Deno Deploy",
            &format!("{}/apps/{}", ep.deno, pct_encode(&name)),
            "GET",
            &i.token,
            None,
            &[],
            &secrets,
        )
        .await?;
        app_id = info
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(&name)
            .to_owned();
    }
    let publish = publish_deno(client, exit.clone(), ep, i, access, &app_id).await;
    if let Err(error) = publish {
        if i.update.is_none() {
            let _ = api_json(
                client,
                exit,
                "Deno Deploy",
                &format!("{}/apps/{}", ep.deno, pct_encode(&app_id)),
                "DELETE",
                &i.token,
                None,
                &[],
                &secrets,
            )
            .await;
        }
        return Err(error);
    }
    Ok((
        name.clone(),
        format!("https://{name}.{org}.deno.net"),
        false,
        "deno-deploy".into(),
        None,
        Some(app_id),
        Some(org),
    ))
}

async fn publish_netlify(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    i: &DeployInput,
    access: &str,
    site_id: &str,
    site: &Value,
) -> Result<(), (u16, String)> {
    let secrets = [i.token.as_str(), access];
    if i.update.is_none() {
        api_json(
            client,
            exit.clone(),
            "Netlify",
            &format!("{}/sites/{site_id}", ep.netlify),
            "PATCH",
            &i.token,
            Some(json!({ "sso_login": false })),
            &[],
            &secrets,
        )
        .await?;
        let acct = site
            .get("account_id")
            .or_else(|| site.get("account_slug"))
            .and_then(Value::as_str)
            .unwrap_or("");
        api_json(
            client,
            exit.clone(),
            "Netlify",
            &format!("{}/accounts/{acct}/env?site_id={site_id}", ep.netlify),
            "POST",
            &i.token,
            Some(json!([{ "key": "POLYGATE_RELAY_TOKEN", "values": [{ "value": access, "context": "all" }] }])),
            &[],
            &secrets,
        )
        .await?;
    }
    let html = "<!doctype html><title>Polygate relay</title>";
    let fn_zip = store_zip(&[("relay.js", NETLIFY_SRC)]);
    let html_sha1 = hex_lower(digest(&SHA1_FOR_LEGACY_USE_ONLY, html.as_bytes()).as_ref());
    let fn_sha256 = hex_lower(digest(&SHA256, &fn_zip).as_ref());
    let mut deploy = api_json(
        client,
        exit.clone(),
        "Netlify",
        &format!("{}/sites/{site_id}/deploys", ep.netlify),
        "POST",
        &i.token,
        Some(json!({
            "files": { "/index.html": html_sha1 },
            "functions": { "relay": fn_sha256 },
        })),
        &[],
        &secrets,
    )
    .await?;
    let deploy_id = deploy
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut octet = BTreeMap::new();
    octet.insert("authorization".into(), format!("Bearer {}", i.token));
    octet.insert("content-type".into(), "application/octet-stream".into());
    if deploy
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        let (status, text, data) = send_platform(
            client,
            exit.clone(),
            &format!("{}/deploys/{deploy_id}/files/index.html", ep.netlify),
            "PUT",
            octet.clone(),
            None,
            Some(html.as_bytes()),
            None,
        )
        .await?;
        if !(200..300).contains(&status) {
            return Err((
                502,
                format!(
                    "Netlify page upload failed (HTTP {status}): {}",
                    extract_reason(data.as_ref(), &text, &secrets)
                ),
            ));
        }
    }
    let (fn_st, fn_text, fn_data) = send_platform(
        client,
        exit.clone(),
        &format!(
            "{}/deploys/{deploy_id}/functions/relay?runtime=js",
            ep.netlify
        ),
        "PUT",
        octet,
        None,
        Some(&fn_zip),
        None,
    )
    .await?;
    if !(200..300).contains(&fn_st) {
        return Err((
            502,
            format!(
                "Netlify function upload failed (HTTP {fn_st}): {}",
                extract_reason(fn_data.as_ref(), &fn_text, &secrets)
            ),
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while deploy.get("state").and_then(Value::as_str) != Some("ready") && Instant::now() < deadline
    {
        if deploy.get("state").and_then(Value::as_str) == Some("error") {
            let msg = deploy
                .get("error_message")
                .and_then(Value::as_str)
                .unwrap_or("deploy error");
            return Err((
                502,
                format!(
                    "Netlify could not publish the relay: {}",
                    redact(msg, &secrets)
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(ep.poll_ms)).await;
        deploy = api_json(
            client,
            exit.clone(),
            "Netlify",
            &format!("{}/deploys/{deploy_id}", ep.netlify),
            "GET",
            &i.token,
            None,
            &[],
            &secrets,
        )
        .await?;
    }
    if deploy.get("state").and_then(Value::as_str) != Some("ready") {
        return Err((
            502,
            "Netlify did not finish publishing the relay within two minutes.".into(),
        ));
    }
    Ok(())
}

async fn publish_deno(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    i: &DeployInput,
    access: &str,
    app_id: &str,
) -> Result<(), (u16, String)> {
    let secrets = [i.token.as_str(), access];
    let baked = DENO_SRC.replace("\"__POLYGATE_RELAY_TOKEN__\"", &json!(access).to_string());
    let rev = api_json(
        client,
        exit.clone(),
        "Deno Deploy",
        &format!("{}/apps/{}/deploy", ep.deno, pct_encode(app_id)),
        "POST",
        &i.token,
        Some(json!({ "assets": { "main.ts": { "kind": "file", "content": baked, "encoding": "utf-8" } } })),
        &[],
        &secrets,
    )
    .await?;
    let rev_id = rev
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| (502, "Deno Deploy did not return a revision ID.".to_owned()))?
        .to_owned();
    let mut st = rev
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("queued")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(90);
    while matches!(st.as_str(), "queued" | "building") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(ep.poll_ms)).await;
        let next = api_json(
            client,
            exit.clone(),
            "Deno Deploy",
            &format!("{}/revisions/{}", ep.deno, pct_encode(&rev_id)),
            "GET",
            &i.token,
            None,
            &[],
            &secrets,
        )
        .await?;
        st = next
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
    }
    if st != "succeeded" {
        return Err((
            502,
            format!("Deno Deploy revision finished with status \"{st}\"."),
        ));
    }
    Ok(())
}
