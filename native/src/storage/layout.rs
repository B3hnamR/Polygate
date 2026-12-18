use super::crypto::corrupt;
use ring::digest::{SHA256, digest};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, io};

pub(super) const POOLS: [&str; 5] = ["zai", "deepai", "qwenwork", "workbuddy", "freebuff"];

pub(super) fn builtin(name: &str) -> bool {
    POOLS.contains(&name) || matches!(name, "kilo" | "opencode" | "nexamodel")
}

fn folder(provider: &Value) -> io::Result<String> {
    let id = provider["id"].as_str().ok_or_else(corrupt)?;
    let kind = provider["kind"].as_str().ok_or_else(corrupt)?;
    if (kind == id && builtin(id))
        || matches!((id, kind), ("opencode", "free") | ("nexamodel", "openai"))
    {
        return Ok(id.into());
    }
    use std::fmt::Write;
    let mut name = String::from("custom-");
    for byte in digest(&SHA256, id.as_bytes()).as_ref() {
        write!(name, "{byte:02x}").expect("writing to a string");
    }
    Ok(name)
}

#[derive(Default, Serialize)]
pub(super) struct Block {
    entries: Vec<(usize, Value)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pool: Option<Value>,
}

pub(super) fn split(shared: &mut Value) -> io::Result<BTreeMap<String, Block>> {
    let mut blocks = BTreeMap::<String, Block>::new();
    let obj = shared.as_object_mut().ok_or_else(corrupt)?;
    if obj.contains_key("providerFiles") {
        return Err(corrupt());
    }
    let providers = obj
        .get_mut("providers")
        .and_then(Value::as_array_mut)
        .ok_or_else(corrupt)?;
    for (index, provider) in providers.drain(..).enumerate() {
        blocks
            .entry(folder(&provider)?)
            .or_default()
            .entries
            .push((index, provider));
    }
    for kind in POOLS {
        if let Some(pool) = obj.remove(kind) {
            blocks.entry(kind.to_owned()).or_default().pool = Some(pool);
        }
    }
    Ok(blocks)
}
