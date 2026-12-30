use super::{Result, control};
use crate::{
    gateway::{admin_read, dashboard_auth},
    storage,
};
use serde_json::{Value, json};
use std::{fs, io::Read, path::Path, time::Duration};

fn stdin() -> Result<String> {
    let mut text = String::new();
    std::io::stdin().take(4_194_305).read_to_string(&mut text)?;
    if text.len() > 4_194_304 {
        return Err("Input exceeds 4 MiB".into());
    }
    Ok(text)
}

async fn call(client: &reqwest::Client, path: &str, body: Option<Value>) -> Result<Value> {
    if !control::allowed(path) {
        return Err("Expected local management endpoint".into());
    }
    let url = format!("http://localhost{path}");
    let request = match body {
        Some(doc) => client
            .post(url)
            .header("content-type", "application/json")
            .body(doc.to_string()),
        None => client.get(url),
    };
    let res = request.send().await?;
    let status = res.status();
    let text = res.text().await?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    if !status.is_success() {
        let message = value
            .pointer("/error/message")
            .or_else(|| value.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("management request failed");
        return Err(format!("{status}: {message}").into());
    }
    Ok(value)
}

fn tls_request(args: &[String]) -> Result<Value> {
    let mode = args.first().ok_or("Expected domain, ip or custom")?;
    let value = args.get(1).map(String::as_str).unwrap_or("");
    let port = |key, default| std::env::var(key).map_or(Ok(default), |v| v.parse::<u16>());
    let mut body = json!({"mode":mode,"port":port("POLYGATE_HTTPS_PORT",443)?,
        "httpPort":port("POLYGATE_HTTP_PORT",80)?,"staging":std::env::var("POLYGATE_HTTPS_STAGING").as_deref()==Ok("1")});
    if body["port"] == 0 || body["httpPort"] == 0 || body["port"] == body["httpPort"] {
        return Err("Use distinct nonzero HTTP and HTTPS ports".into());
    }
    match mode.as_str() {
        "domain" if value.trim().is_empty() => return Err("Expected a domain".into()),
        "domain" | "ip" => {
            if !value.is_empty() {
                body[mode.as_str()] = json!(value);
            }
            if let Some(email) = args.get(2) {
                body["email"] = json!(email);
            }
        }
        "custom" => {
            let pem = if value == "-" {
                stdin()?
            } else {
                format!(
                    "{}\n{}",
                    fs::read_to_string(value)?,
                    fs::read_to_string(args.get(2).ok_or("Expected key file")?)?
                )
            };
            let re = regex::Regex::new(
                "(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
            )?;
            let key = re.find(&pem).ok_or("Missing PEM private key")?;
            if !pem.contains("-----BEGIN CERTIFICATE-----")
                || !pem.contains("-----END CERTIFICATE-----")
            {
                return Err("Missing PEM certificate".into());
            }
            body["keyPem"] = json!(key.as_str());
            body["certPem"] = json!(re.replace(&pem, "").trim());
        }
        _ => return Err("Expected domain, ip or custom".into()),
    }
    Ok(body)
}

fn local_server(args: &[String]) -> Result<Value> {
    let name = args
        .first()
        .filter(|n| !n.trim().is_empty())
        .ok_or("Expected MCP server name")?;
    let mut rest = &args[1..];
    let mut env = json!({});
    while rest.first().is_some_and(|s| s == "--env") {
        let (key, value) = rest
            .get(1)
            .and_then(|v| v.split_once('='))
            .filter(|(k, _)| !k.is_empty())
            .ok_or("Expected --env KEY=VALUE")?;
        env[key] = json!(value);
        rest = &rest[2..];
    }
    if rest.first().is_some_and(|s| s == "--") {
        rest = &rest[1..];
    }
    let (cmd, args) = rest.split_first().ok_or("Expected local command")?;
    Ok(json!({"name":name,"transport":"stdio","command":cmd,"args":args,"env":env}))
}

async fn mcp(c: &reqwest::Client, args: &[String]) -> Result<Value> {
    let action = args.first().map_or("list", String::as_str);
    if action == "add-local" {
        let entry = local_server(&args[1..])?;
        call(c, "/admin/mcp/servers", Some(entry)).await?;
        return Ok(json!({"ok":true}));
    }
    let snapshot = call(c, "/admin/mcp", None).await?;
    let rows = snapshot["servers"]
        .as_array()
        .ok_or("Invalid MCP response")?;
    if action == "list" {
        let servers:Vec<_>=rows.iter().map(|s|json!({"name":s["name"],"transport":s["transport"],"enabled":s["enabled"],"state":s["status"]["state"]})).collect();
        return Ok(
            json!({"enabled":snapshot["enabled"],"builtin":snapshot["builtin"],"servers":servers}),
        );
    }
    let name = args.get(1).ok_or("Expected MCP server name")?;
    let id = rows
        .iter()
        .find(|r| r["name"].as_str() == Some(name))
        .and_then(|s| s["id"].as_str())
        .ok_or("Unknown MCP server")?;
    let (endpoint, body) = match action {
        "remove" => ("/admin/mcp/servers/delete", json!({"id":id})),
        "on" | "off" => (
            "/admin/mcp/servers/toggle",
            json!({"id":id,"enabled":action=="on"}),
        ),
        _ => return Err("Expected list, add-local, remove, on or off".into()),
    };
    call(c, endpoint, Some(body)).await?;
    Ok(json!({"ok":true}))
}

async fn reset(profile: &Path, client: &reqwest::Client, args: &[String]) -> Result<()> {
    use std::io::Write;
    let password = match args {
        [] => uuid::Uuid::new_v4().simple().to_string(),
        [flag] if flag == "--stdin" => stdin()?.trim_end_matches(['\r', '\n']).to_owned(),
        _ => return Err("Usage: password [--stdin]".into()),
    };
    if !(12..=512).contains(&password.chars().count()) {
        return Err("Expected a password of 12 to 512 characters".into());
    }
    if password.trim().is_empty() || password.contains(['\r', '\n']) {
        return Err("Expected one non-empty password line".into());
    }
    let destination = profile.join("admin-password.txt");
    match destination.symlink_metadata() {
        Ok(meta) if !meta.is_file() => return Err("Unexpected password output path".into()),
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
        _ => {}
    }
    let mut output = tempfile::NamedTempFile::new_in(profile)?;
    writeln!(output, "{password}")?;
    output.as_file().sync_all()?;
    let lock = control::exclusive(profile);
    match &lock {
        Ok(_) => {
            let (salt, hash) = dashboard_auth::hash_password(&password, None)?;
            storage::update_settings(&profile.join("state"), |s| {
                if !s.is_object()
                    || s.get("admin")
                        .is_some_and(|v| !v.is_object() && !v.is_null())
                {
                    return Err("Invalid administrative settings");
                }
                dashboard_auth::bump_epoch(s);
                s["admin"]["password"] = json!({"salt":salt,"hash":hash});
                Ok::<_, &str>(())
            })??;
        }
        Err(_) => {
            call(
                client,
                "/admin/reset-password",
                Some(json!({"password":password})),
            )
            .await?;
        }
    }
    output.persist(destination)?;
    Ok(())
}

fn doctor_report(ready: Value, tls: &Value) -> Result<Value> {
    let https_ready = tls["mode"] == "off"
        || (tls["active"] == true
            && tls["boundAddr"]
                .as_str()
                .is_some_and(|addr| !addr.is_empty()));
    if ready["ready"] != true || !https_ready {
        return Err("Gateway or configured HTTPS listener is not ready".into());
    }
    if tls["mode"] != "off" {
        // The dashboard rounds days down. Check the actual validity boundary.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;
        let expiring = match tls.get("expiresAt") {
            Some(expiry) => expiry.as_u64().is_none_or(|ms| ms <= now + 5 * 86_400_000),
            None => tls["daysLeft"].as_u64().is_none_or(|days| days <= 5),
        };
        if expiring {
            return Err(
                "Check the HTTPS certificate. Its expiry is unknown or within five days.".into(),
            );
        }
        if tls["redirect"] == true && tls["challengeServer"] != true {
            return Err("The configured HTTP redirect listener is unavailable".into());
        }
    }
    Ok(json!({"readiness":ready,"httpsMode":tls["mode"],"daysLeft":tls["daysLeft"]}))
}

pub async fn run(profile: &Path, args: &[String]) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .unix_socket(profile.join("control.sock"))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .build()?;
    let state = profile.join("state");
    let (cmd,rest)=args.split_first().ok_or("Expected serve, doctor, settings, password, request, https-apply, https-disable-offline or mcp")?;
    let result = match cmd.as_str() {
        "settings" => {
            let raw = storage::load_settings(&state).ok_or("Settings unavailable")?;
            let mut view = admin_read::public_settings(&raw);
            if let Some(keys) = view["keys"].as_array_mut() {
                for key in keys {
                    if key.is_object() {
                        key["value"] = json!("[redacted]")
                    }
                }
            }
            view
        }
        "request" => {
            let raw = stdin()?;
            let body = if raw.trim().is_empty() {
                None
            } else {
                Some(serde_json::from_str(&raw)?)
            };
            call(
                &client,
                rest.first().map_or("/healthz", String::as_str),
                body,
            )
            .await?
        }
        "doctor" => {
            let health = call(&client, "/healthz", None).await?;
            if health["ok"] != true {
                return Err("Gateway health check failed".into());
            }
            let tls = call(&client, "/admin/https", None).await?;
            let ready = call(&client, "/readyz", None).await?;
            let mut report = doctor_report(ready, &tls)?;
            report["version"] = health["version"].clone();
            report["uptime"] = health["uptime"].clone();
            report
        }
        "password" => {
            reset(profile, &client, rest).await?;
            json!({"saved":"admin-password.txt"})
        }
        "https-disable-offline" if rest.iter().any(|s| s == "--service-stopped") => {
            let _guard = control::exclusive(profile)?;
            storage::update_settings(&state, |s| {
                s["https"]["mode"] = json!("off");
                s["https"]["lastError"] = json!("");
                Ok::<_, &str>(())
            })??;
            json!({"mode":"off"})
        }
        "https-apply" => call(&client, "/admin/https/apply", Some(tls_request(rest)?)).await?,
        "mcp" => mcp(&client, rest).await?,
        _ => return Err("Unknown command or missing --service-stopped".into()),
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn doctor_requires_a_bound_listener_when_https_is_configured() {
        let ready = json!({"ready":true});
        let mut tls =
            json!({"mode":"custom","daysLeft":30,"certSet":true,"active":true,"boundAddr":""});
        assert!(doctor_report(ready.clone(), &tls).is_err());
        tls["boundAddr"] = json!("127.0.0.1:8443");
        assert!(doctor_report(ready.clone(), &tls).is_ok());
        tls["daysLeft"] = json!(5);
        assert!(doctor_report(ready.clone(), &tls).is_err());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        tls["expiresAt"] = json!(now + 5 * 86_400_000);
        assert!(doctor_report(ready.clone(), &tls).is_err());
        tls["expiresAt"] = json!(now + 5 * 86_400_000 + 3_600_000);
        assert!(doctor_report(ready.clone(), &tls).is_ok());
        tls["daysLeft"] = json!(6);
        tls["redirect"] = json!(true);
        assert!(doctor_report(ready.clone(), &tls).is_err());
        tls["challengeServer"] = json!(true);
        assert!(doctor_report(ready.clone(), &tls).is_ok());
        tls["active"] = json!(false);
        assert!(doctor_report(ready.clone(), &tls).is_err());
        assert!(doctor_report(ready, &json!({"mode":"off"})).is_ok());
    }

    #[tokio::test]
    async fn disabling_https_offline_keeps_certificates_and_requires_stopped_service() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        control::private_profile(&profile).unwrap();
        let state = profile.join("state");
        fs::create_dir(&state).unwrap();
        storage::prepare(&state).await.unwrap();
        let settings = json!({"providers":[],"routeId":"test",
            "https":{"mode":"custom","cert":"fixture","key":"synthetic","lastError":"failed"}});
        storage::save_settings(&state, settings.clone()).unwrap();
        let mut args = vec!["https-disable-offline".to_owned()];
        assert!(run(&profile, &args).await.is_err());
        assert_eq!(storage::load_settings(&state).unwrap()["https"], settings["https"]);
        args.push("--service-stopped".into());
        run(&profile, &args).await.unwrap();
        let saved = storage::load_settings(&state).unwrap();
        assert_eq!(saved["https"], json!({"mode":"off","cert":"fixture","key":"synthetic","lastError":""}));
        assert_eq!(saved["routeId"], "test");
    }

    #[tokio::test]
    async fn offline_password_reset_uses_private_file_and_keeps_unrelated_settings() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        control::private_profile(&profile).unwrap();
        let state = profile.join("state");
        fs::create_dir(&state).unwrap();
        storage::prepare(&state).await.unwrap();
        storage::save_settings(
            &state,
            json!({"providers":[],"admin":{"epoch":3},"routeId":"test"}),
        )
        .unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .unix_socket(profile.join("control.sock"))
            .build()
            .unwrap();
        let output = profile.join("admin-password.txt");
        assert!(reset(&profile, &client, &["--typo".into()]).await.is_err());
        fs::create_dir(&output).unwrap();
        assert!(reset(&profile, &client, &[]).await.is_err());
        fs::remove_dir(&output).unwrap();
        reset(&profile, &client, &[]).await.unwrap();
        assert_eq!(
            fs::metadata(&output).unwrap().permissions().mode() & 0o077,
            0
        );
        let saved = storage::load_settings(&state).unwrap();
        assert_eq!(saved["admin"]["epoch"], 4);
        assert_eq!(saved["routeId"], "test");
        let cred = &saved["admin"]["password"];
        assert!(dashboard_auth::verify_password(
            fs::read_to_string(output).unwrap().trim_end(),
            cred["salt"].as_str().unwrap(),
            cred["hash"].as_str().unwrap()
        ));
    }

    #[tokio::test]
    async fn refused_online_password_reset_never_publishes_offline_files() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for existing in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let _guard = control::exclusive(root).unwrap();
            let socket = tokio::net::UnixListener::bind(root.join("control.sock")).unwrap();
            let output = root.join("admin-password.txt");
            if existing {
                fs::write(&output, "existing fixture").unwrap();
            }
            let refuse = async {
                let (mut stream, _) = socket.accept().await.unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    assert!(header.len() < 8192);
                    header.push(stream.read_u8().await.unwrap());
                }
                let header = String::from_utf8(header).unwrap().to_ascii_lowercase();
                assert!(header.starts_with("post /admin/reset-password "));
                let len: usize = header
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                stream.read_exact(&mut vec![0; len]).await.unwrap();
                stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            };
            let args = ["password".to_owned()];
            let (response, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(run(root, &args), refuse)
            })
            .await
            .unwrap();
            assert!(response.unwrap_err().to_string().contains("401"));
            assert!(!root.join("state").exists());
            if existing {
                assert_eq!(fs::read_to_string(output).unwrap(), "existing fixture");
            } else {
                assert!(!output.exists());
            }
            assert_eq!(
                fs::read_dir(root).unwrap().count(),
                2 + usize::from(existing)
            );
        }
    }

    #[test]
    fn management_payloads() {
        let args = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let row = local_server(&args("demo --env VALUE=x=y -- example --flag")).unwrap();
        assert_eq!(row["env"]["VALUE"], "x=y");
        assert_eq!(row["args"][0], "--flag");
        assert!(local_server(&args("demo --env missing")).is_err());
        assert_eq!(
            tls_request(&args("domain example.org")).unwrap()["domain"],
            "example.org"
        );
        assert!(tls_request(&args("other")).is_err());
        assert!(tls_request(&args("domain")).is_err());
    }
}
