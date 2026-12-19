//! Repair unambiguous misnamed required tool arguments before returning them to clients.
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolSchema {
    properties: Map<String, Value>,
    required: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    RepairArgs {
        schema: Option<ToolSchema>,
        raw: String,
    },
}

fn norm(k: &str) -> String {
    k.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn synonyms(key: &str) -> &'static [&'static str] {
    match key {
        "filepath" => &[
            "path",
            "file",
            "filename",
            "targetfile",
            "absolutepath",
            "fullpath",
        ],
        "path" => &["filepath", "file", "dir", "directory", "folder"],
        "command" => &["cmd", "shellcommand", "script"],
        "content" => &["contents", "text", "filecontent"],
        "pattern" => &["glob", "regex", "query"],
        "url" => &["uri", "link"],
        "query" => &["q", "search", "searchquery"],
        "description" => &["desc"],
        _ => &[],
    }
}

fn type_fits(spec: Option<&Value>, v: &Value) -> bool {
    let Some(t) = spec.and_then(|s| s.get("type")) else {
        return true;
    };
    if t.is_array() || t.is_null() {
        return true;
    }
    let Some(ty) = t.as_str() else {
        return true;
    };
    if ty.is_empty() {
        return true;
    }
    match ty {
        "string" => v.is_string(),
        "number" | "integer" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

fn repair(schema: Option<ToolSchema>, raw: &str) -> Value {
    let Some(schema) = schema else {
        return json!({ "repaired": false });
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return json!({ "repaired": false });
    };
    let Some(args) = parsed.as_object() else {
        return json!({ "repaired": false });
    };
    let missing: Vec<&str> = schema
        .required
        .iter()
        .map(String::as_str)
        .filter(|r| !args.contains_key(*r))
        .collect();
    if missing.is_empty() {
        return json!({ "repaired": false });
    }
    let extra: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|k| !schema.properties.contains_key(*k))
        .collect();

    let mut renamed = Vec::new();
    let mut rename_map: HashMap<&str, &str> = HashMap::new();
    let mut taken: HashSet<&str> = HashSet::new();
    for want in missing {
        let w = norm(want);
        let alts = synonyms(&w);
        let exact: Vec<&str> = extra
            .iter()
            .copied()
            .filter(|k| !taken.contains(*k) && norm(k) == w)
            .collect();
        let found: Vec<&str> = if !exact.is_empty() {
            exact
        } else {
            extra
                .iter()
                .copied()
                .filter(|k| !taken.contains(*k) && alts.contains(&norm(k).as_str()))
                .collect()
        };
        if found.len() != 1 || !type_fits(schema.properties.get(want), &args[found[0]]) {
            continue;
        }
        taken.insert(found[0]);
        rename_map.insert(found[0], want);
        renamed.push(format!("{} \u{2192} {want}", found[0]));
    }
    if renamed.is_empty() {
        return json!({ "repaired": false });
    }
    let mut out = Map::new();
    for (k, v) in args {
        let target = rename_map.get(k.as_str()).copied().unwrap_or(k.as_str());
        out.insert(target.to_owned(), v.clone());
    }
    let Ok(serialized) = serde_json::to_string(&Value::Object(out)) else {
        return json!({ "repaired": false });
    };
    json!({
        "repaired": true,
        "args": serialized,
        "renamed": renamed,
    })
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::RepairArgs { schema, raw } => repair(schema, &raw),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_toolargs_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn repairs_unambiguous_misnamed_required_argument() {
        let out = eval(json!({
            "op": "repair_args",
            "schema": {
                "properties": { "filePath": { "type": "string" } },
                "required": ["filePath"]
            },
            "raw": "{\"path\":\"a.ts\"}"
        }));
        assert_eq!(out["repaired"], true);
        assert_eq!(out["args"], "{\"filePath\":\"a.ts\"}");
        assert_eq!(out["renamed"], json!(["path \u{2192} filePath"]));

        let wrong_type = eval(json!({
            "op": "repair_args",
            "schema": {
                "properties": { "filePath": { "type": "string" } },
                "required": ["filePath"]
            },
            "raw": "{\"path\":123}"
        }));
        assert_eq!(wrong_type["repaired"], false);
    }
}
