use super::mcp_hub::{McpHub, McpServerEntry};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[path = "../../mcp/slug.rs"]
mod naming;

const MASK: &str = "••••••••";

fn sensitive_parameter(name: &str) -> bool {
    let key = name.to_ascii_lowercase();
    [
        "key",
        "token",
        "secret",
        "password",
        "auth",
        "signature",
        "sig",
        "credential",
    ]
    .iter()
    .any(|tag| {
        key == *tag || key.ends_with(&format!("_{tag}")) || key.ends_with(&format!("-{tag}"))
    }) || matches!(key.as_str(), "apikey" | "accesstoken" | "accesskey")
}

fn query_values(url: &url::Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

pub(super) fn redact(view: &mut Value) {
    if let Some(mut url) = view["url"].as_str().and_then(|v| url::Url::parse(v).ok()) {
        let mut pairs = query_values(&url);
        if !url.username().is_empty() || url.password().is_some() {
            let _ = url.set_username("redacted");
            let _ = url.set_password(Some("redacted"));
            view["url"] = json!(url.as_str());
        }
        let mut changed = false;
        for (k, v) in &mut pairs {
            if sensitive_parameter(k) && !v.is_empty() {
                *v = MASK.into();
                changed = true;
            }
        }
        if changed {
            url.query_pairs_mut().clear().extend_pairs(pairs);
            view["url"] = json!(url.as_str());
        }
    }
    for key in ["headers", "env"] {
        if let Some(fields) = view.get_mut(key).and_then(Value::as_object_mut) {
            for value in fields
                .values_mut()
                .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            {
                *value = json!(MASK);
            }
        }
    }
}

fn restore(
    fields: &mut BTreeMap<String, String>,
    saved: Option<&BTreeMap<String, String>>,
) -> Result<(), String> {
    for (name, value) in fields {
        if value == MASK {
            *value = saved
                .and_then(|m| m.get(name))
                .filter(|s| s.as_str() != MASK)
                .ok_or_else(|| {
                    if name.len() <= 128 && axum::http::HeaderName::try_from(name.as_str()).is_ok() {
                        format!("Enter the value of {name:?} again.")
                    } else {
                        "Enter the masked value again.".to_owned()
                    }
                })?
                .clone();
        }
    }
    Ok(())
}

pub(super) fn prepare(hub: &McpHub, patch: Value) -> Result<McpServerEntry, String> {
    let saved = patch["id"].as_str().and_then(|id| hub.server_entry(id));
    merge(
        patch,
        saved.as_ref(),
        super::client_address::may_edit_programs()
            && std::env::var("POLYGATE_ALLOW_LOCAL_MCP").as_deref() != Ok("0"),
    )
}

fn merge(
    patch: Value,
    saved: Option<&McpServerEntry>,
    local: bool,
) -> Result<McpServerEntry, String> {
    let mut doc = saved.map(|s| json!(s)).unwrap_or_else(|| json!({"id":""}));
    doc.as_object_mut()
        .unwrap()
        .extend(patch.as_object().ok_or("invalid_server")?.clone());
    let mut entry: McpServerEntry = serde_json::from_value(doc).map_err(|_| "invalid_server")?;
    let url = entry.url.as_deref().unwrap_or("").trim();
    let command = entry.command.as_deref().unwrap_or("").trim();
    if entry.transport.is_empty() && patch.get("transport").is_none() {
        entry.transport = if url.is_empty() { "stdio" } else { "http" }.into();
    }
    let program = entry.transport == "stdio";
    if let Some(old) = saved
        && program != old.url.as_deref().is_none_or(|v| v.trim().is_empty())
    {
        return Err("Create a new server to switch between local and remote".into());
    }
    if program {
        if !url.is_empty() || command.is_empty() || entry.args.len() > 100 {
            return Err("Invalid local program".into());
        }
        restore(&mut entry.env, saved.map(|s| &s.env))?;
        if !local
            && saved.is_none_or(|s| {
                s.command != entry.command
                    || s.args != entry.args
                    || s.cwd != entry.cwd
                    || s.env != entry.env
            })
        {
            return Err("Local MCP program editing is disabled".into());
        }
    } else {
        if !matches!(entry.transport.as_str(), "http" | "sse") || !command.is_empty() {
            return Err("Choose how to connect".into());
        }
        let mut dest = url::Url::parse(url).map_err(|_| "Invalid MCP address")?;
        if !matches!(dest.scheme(), "http" | "https") || !dest.has_host() {
            return Err("Invalid MCP address".into());
        }
        let same = saved
            .and_then(|s| s.url.as_deref())
            .and_then(|v| url::Url::parse(v).ok())
            .is_some_and(|old| old.origin() == dest.origin());
        if !same
            && saved.is_some_and(|s| !s.headers.is_empty())
            && (patch.get("headers").is_none() || entry.headers.values().any(|v| v == MASK))
        {
            return Err("Enter its header values again for the new address".into());
        }
        restore(
            &mut entry.headers,
            saved.filter(|_| same).map(|s| &s.headers),
        )?;
        let masked_login = dest.username() == "redacted" && dest.password() == Some("redacted");
        if masked_login {
            let old = saved.filter(|_| same)
                .and_then(|s| url::Url::parse(s.url.as_deref()?).ok())
                .filter(|u| !u.username().is_empty() || u.password().is_some())
                .ok_or("Enter URL credentials again")?;
            dest.set_username(old.username()).map_err(|_| "Invalid MCP address")?;
            dest.set_password(old.password()).map_err(|_| "Invalid MCP address")?;
        }
        let masked_query = dest.query_pairs().any(|(_, v)| v == MASK);
        if masked_query {
            let old = saved
                .filter(|_| same)
                .and_then(|s| s.url.as_deref())
                .and_then(|v| url::Url::parse(v).ok())
                .ok_or("Enter query credentials again")?;
            let mut pairs = query_values(&dest);
            let mut previous = query_values(&old);
            for (k, v) in &mut pairs {
                if v == MASK {
                    let i = previous
                        .iter()
                        .position(|(name, _)| name == k)
                        .ok_or("Enter query credentials again")?;
                    *v = previous.remove(i).1;
                }
            }
            dest.query_pairs_mut().clear().extend_pairs(pairs);
        }
        entry.url = Some(if masked_login || masked_query { dest.into() } else { url.into() });
    }
    Ok(entry)
}

pub(super) fn import(
    hub: &McpHub,
    name: &str,
    spec: Value,
) -> Result<McpServerEntry, String> {
    import_with_access(
        hub,
        name,
        spec,
        super::client_address::may_edit_programs()
            && std::env::var("POLYGATE_ALLOW_LOCAL_MCP").as_deref() != Ok("0"),
    )
}

fn import_with_access(
    hub: &McpHub,
    name: &str,
    mut spec: Value,
    local: bool,
) -> Result<McpServerEntry, String> {
    let obj = spec.as_object_mut().ok_or("invalid_entry")?;
    let id = naming::slug(name, &hub.server_ids());
    obj.insert("id".into(), json!(id));
    if let Some(env) = obj.remove("environment") {
        obj.entry("env").or_insert(env);
    }
    obj.entry("name").or_insert(json!(name));
    if obj.get("disabled") == Some(&Value::Bool(true)) {
        obj.insert("enabled".into(), json!(false));
    }
    if let Some(url) = obj
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let event =
            url::Url::parse(url).is_ok_and(|v| v.path().trim_end_matches('/').ends_with("/sse"));
        obj.entry("transport")
            .or_insert(json!(if event { "sse" } else { "http" }));
        obj.remove("command");
        obj.remove("args");
        obj.remove("env");
    } else if let Some(parts) = obj.get("command").and_then(Value::as_array).cloned() {
        let (command, args) = parts.split_first().ok_or("missing_endpoint")?;
        obj.insert("command".into(), command.clone());
        obj.insert("args".into(), json!(args));
    }
    if !obj
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
        && !obj
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    {
        return Err("It has neither an address nor a command".into());
    }
    if obj.get("args").is_some_and(|v| !v.is_array()) {
        return Err("Arguments must be an array".into());
    }
    merge(spec, None, local)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn import(hub: &McpHub, name: &str, spec: Value) -> Result<McpServerEntry, String> {
        import_with_access(hub, name, spec, true)
    }
    #[test]
    fn masked_mcp_query_restores_only_same_origin_credentials() {
        let old = merge(
            json!({"url":"https://mcp.example/path?api_key=fixture-secret&mode=read"}),
            None,
            false,
        )
        .unwrap();
        let mut view = json!(old);
        redact(&mut view);
        let masked = view["url"].as_str().unwrap();
        assert!(!masked.contains("fixture-secret"));
        assert!(masked.contains("mode=read"));
        let edited = masked.replace("/path", "/edited");
        let entry = merge(json!({"url":edited}), Some(&old), false).unwrap();
        assert_eq!(
            entry.url.unwrap(),
            "https://mcp.example/edited?api_key=fixture-secret&mode=read"
        );
        assert!(
            merge(
                json!({"url":edited.replace("mcp.example","other.example")}),
                Some(&old),
                false
            )
            .unwrap_err()
            .contains("again")
        );
        assert!(merge(json!({"url":"incomplete"}), None, false).is_err());
    }
    #[test]
    fn credential_inheritance_requires_same_origin_for_both_remote_transports() {
        for transport in ["http", "sse"] {
            let saved = merge(json!({"id":"demo","url":"https://original.example/mcp","transport":transport,
                "headers":{"Authorization":"fixture-secret"}}), None, false).unwrap();
            let update = |patch| merge(patch, Some(&saved), false);
            let url = "https://replacement.example/mcp";
            assert!(update(json!({"url":url})).unwrap_err().contains("Enter its header values again"));
            assert_eq!(update(json!({"url":"https://original.example/other"})).unwrap().headers, saved.headers);
            assert!(update(json!({"url":url,"headers":{}})).unwrap().headers.is_empty());
            let next = update(json!({"url":url,"headers":{"Authorization":"replacement-secret"}})).unwrap();
            assert_eq!(next.headers["Authorization"], "replacement-secret");
        }
    }

    #[test]
    fn edits_keep_remote_credentials_on_same_origin_only() {
        let old=merge(json!({"id":"demo","url":"https://example.test/mcp","routeId":"p","headers":{"Authorization":"saved"},"enabled":false}),None,false).unwrap();
        let sse=merge(json!({"transport":"sse","url":"https://example.test/legacy","headers":{"Authorization":MASK}}),Some(&old),false).unwrap();
        assert_eq!(sse.headers, old.headers);
        assert_eq!(
            merge(json!({"headers":{"X-Api-Key":MASK}}),Some(&old),false).unwrap_err(),
            r#"Enter the value of "X-Api-Key" again."#
        );
        assert!(!sse.enabled);
        assert_eq!(sse.route_id, old.route_id);
        assert_eq!(
            merge(json!({}), Some(&sse), false).unwrap().transport,
            "sse"
        );
        assert_eq!(
            merge(json!({"transport":"http"}), Some(&sse), false)
                .unwrap()
                .transport,
            "http"
        );
        for update in [
            json!({"transport":""}),
            json!({"url":"https://other.invalid"}),
            json!({"url":"http://example.test/mcp","headers":{"Authorization":MASK}}),
            json!({"transport":"stdio","command":"test"}),
        ] {
            assert!(merge(update, Some(&old), true).is_err());
        }
        let hub = McpHub::default();
        hub.upsert_server(sse);
        assert_eq!(
            hub.server_view("demo").unwrap()["headers"]["Authorization"],
            MASK
        );
        assert_eq!(
            hub.server_entry("demo").unwrap().headers["Authorization"],
            "saved"
        );
    }
    #[test]
    fn program_edits_preserve_only_known_masks_and_respect_local_permission() {
        let spec = json!({"name":"local","command":"example","env":{"KEY":"fixture"}});
        assert!(merge(spec.clone(), None, false).is_err());
        let local = merge(spec, None, true).unwrap();
        for update in [
            json!({"command":"other"}),
            json!({"args":["new"]}),
            json!({"env":{"constructor":MASK}}),
            json!({"transport":"http","url":"https://example.test"}),
        ] {
            assert!(merge(update, Some(&local), false).is_err());
        }
        let next = merge(
            json!({"enabled":false,"disabledTools":["where"],"env":{"KEY":MASK}}),
            Some(&local),
            false,
        )
        .unwrap();
        assert_eq!(next.env["KEY"], "fixture");
        assert_eq!(next.command, local.command);
        assert!(!next.enabled);
    }
    #[test]
    fn masked_url_login_roundtrips_only_on_the_original_origin() {
        for address in ["https://alice:p%40ss@example.test/mcp", "https://alice@example.test/sse?token=secret"] {
            let saved = merge(json!({"id":"fixture","url":address}), None, false).unwrap();
            let mut public = json!(saved);
            redact(&mut public);
            let masked = public["url"].as_str().unwrap();
            for secret in ["alice", "p%40ss", "secret"] {
                assert!(!masked.contains(secret));
            }
            let restored = merge(json!({"url":masked}), Some(&saved), false).unwrap();
            assert_eq!(restored.url, saved.url);
            let moved = masked.replace("example.test", "other.invalid");
            assert!(merge(json!({"url":moved}), Some(&saved), false).is_err());
        }
    }

    #[test]
    fn import_names_and_environment_do_not_overwrite_saved_entries() {
        let hub = McpHub::default();
        for (raw, expected) in [
            ("My Server!", "my-server"),
            ("My Server!", "my-server-2"),
            ("polygate", "polygate-tools"),
            ("123", "server"),
            ("Fixture Two", "fixture-two"),
        ] {
            let entry = import(
                &hub,
                raw,
                json!({"url":"https://example.test/mcp","enabled":false}),
            )
            .unwrap();
            assert_eq!(entry.id, expected);
            assert!(!entry.enabled);
            hub.upsert_server(entry);
        }
        let ctx = import(
            &hub,
            "ctx",
            json!({"type":"local","command":["bunx","ctx"],"environment":{"K":"v"}}),
        )
        .unwrap();
        let files = import(
            &hub,
            "files",
            json!({"command":"npx","args":["-y","fixture","C:/x"],"env":{"A":"1"}}),
        ).unwrap();
        assert_eq!(files.transport, "stdio");
        assert!(files.enabled);
        assert_eq!(files.command.as_deref(), Some("npx"));
        assert_eq!(files.args, ["-y", "fixture", "C:/x"]);
        assert_eq!(files.env["A"], "1");
        assert_eq!(ctx.env["K"], "v");
        assert_eq!(ctx.args, ["ctx"]);
        assert_eq!(ctx.command.as_deref(), Some("bunx"));
        assert_eq!(
            import(&hub, "broken", json!({})).unwrap_err(),
            "It has neither an address nor a command"
        );
    }

    #[test]
    fn import_honors_disabled_transport_and_literal_arguments() {
        let hub = McpHub::default();
        let a = import(
            &hub,
            "a",
            json!({"url":"https://example.invalid/sse?demo","disabled":true,"command":"unused"}),
        )
        .unwrap();
        assert_eq!(a.transport, "sse");
        assert!(a.command.is_none() && !a.enabled);
        assert!(
            import(&hub, "b", json!({"command":"local","args":"not an array"}))
                .unwrap_err()
                .contains("array")
        );
        let c = import(
            &hub,
            "c",
            json!({"command":["tool","one two"],"enabled":false}),
        )
        .unwrap();
        assert!(!c.enabled);
        assert_eq!(c.transport, "stdio");
        assert_eq!(c.args, ["one two"]);
    }
}
