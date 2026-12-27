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
    match mode.as_str() {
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
    let password = if args.iter().any(|a| a == "--stdin") {
        stdin()?.trim().to_owned()
    } else {
        uuid::Uuid::new_v4().simple().to_string()
    };
    if !(12..=512).contains(&password.chars().count()) {
        return Err("Expected a password of 12 to 512 characters".into());
    }
    let mut output = tempfile::NamedTempFile::new_in(profile)?;
    writeln!(output, "{password}")?;
    output.as_file().sync_all()?;
    match control::exclusive(profile) {
        Ok(_lock) => {
            let (salt, hash) = dashboard_auth::hash_password(&password, None)?;
            storage::update_settings(&profile.join("state"), |s| {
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
    output.persist(profile.join("admin-password.txt"))?;
    Ok(())
}

fn doctor_report(ready: Value, tls: &Value) -> Result<Value> {
    let https_ready = tls["mode"] == "off"
        || (tls["active"] == true
            && tls["boundAddr"].as_str().is_some_and(|addr| !addr.is_empty()));
    if ready["ready"] != true || !https_ready {
        return Err("Gateway or configured HTTPS listener is not ready".into());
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
            let tls = call(&client, "/admin/https", None).await?;
            let ready = call(&client, "/readyz", None).await?;
            doctor_report(ready, &tls)?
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
        let mut tls = json!({"mode":"custom","certSet":true,"active":true,"boundAddr":""});
        assert!(doctor_report(ready.clone(), &tls).is_err());
        tls["boundAddr"] = json!("127.0.0.1:8443");
        assert!(doctor_report(ready.clone(), &tls).is_ok());
        tls["active"] = json!(false);
        assert!(doctor_report(ready.clone(), &tls).is_err());
        assert!(doctor_report(ready, &json!({"mode":"off"})).is_ok());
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
    }
}
