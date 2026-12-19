//! Resolve one name against the same ordered index used for discovery.
//! The caller rechecks grants after waiting for the selected connection.
use super::names;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    name: String,
    scope: String,
    servers: Vec<(String, String, Vec<String>)>,
}

pub(super) fn resolve(target: Target) -> Value {
    let Target {
        name,
        scope,
        servers,
    } = target;
    if scope == "polygate" {
        return json!({"builtin":name});
    }
    if !scope.is_empty() {
        return servers
            .iter()
            .position(|(_, server, _)| *server == scope)
            .map(|index| json!({"index":index,"tool":name}))
            .unwrap_or(Value::Null);
    }
    if let Some(builtin) = name.strip_prefix("polygate__") {
        return json!({"builtin":builtin});
    }
    let mut rows = Vec::new();
    let mut source = Vec::new();
    for (index, (id, server, tools)) in servers.iter().enumerate() {
        for tool in tools {
            rows.push([id.clone(), server.clone(), tool.clone()]);
            source.push(index);
        }
    }
    if let Some(i) = names::assign(&rows).iter().position(|key| key == &name) {
        return json!({"index":source[i],"tool":rows[i][2]});
    }
    // A client may know a server's original name before discovery has run.
    if let Some((prefix, tool)) = name.split_once("__") {
        if let Some(index) = servers.iter().position(|(_, server, _)| server == prefix) {
            return json!({"index":index,"tool":tool});
        }
    }
    Value::Null
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_public_name_wins_over_prefix_fallback() {
        let select = |scope: &str, name: &str| {
            resolve(Target {
                scope: scope.into(),
                name: name.into(),
                servers: vec![("id".into(), "demo".into(), vec!["a.b".into(), "a_b".into()])],
            })
        };
        assert_eq!(select("", "demo__a_b")["tool"], "a.b");
        assert_eq!(select("demo", "a_b")["tool"], "a_b");
        assert_eq!(select("", "demo__unlisted")["tool"], "unlisted");
        assert_eq!(select("", "polygate__status")["builtin"], "status");
        assert!(select("missing", "demo__a_b").is_null());
    }
}
