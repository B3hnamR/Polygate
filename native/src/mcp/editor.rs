//! Server editor policy. Secret values, URLs and command lines remain outside
//! this interface. The worker applies the result to the original input.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Import {
    remote: bool,
    event: bool,
    command: bool,
    enabled: bool,
    disabled: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Edit {
    Slug {
        raw: String,
        taken: HashSet<String>,
    },
    Import {
        rows: Vec<Import>,
    },
    Server {
        name: String,
        transport: String,
        previous: Option<String>,
        taken: HashSet<String>,
    },
    Keys {
        selected: Vec<String>,
        known: HashSet<String>,
    },
    Fields {
        header: bool,
        rows: Vec<(String, bool, bool)>,
    },
}

fn slug(raw: &str, taken: &HashSet<String>) -> String {
    let mut base = String::new();
    let mut separator = false;
    for c in raw.to_lowercase().chars() {
        if c.is_ascii_alphabetic() || (!base.is_empty() && c.is_ascii_digit()) {
            if separator {
                base.push('-');
                separator = false;
            }
            base.push(c);
            if base.len() >= 24 {
                break;
            }
        } else if !base.is_empty() {
            separator = true;
        }
    }
    base.truncate(24);
    if base.is_empty() {
        base.push_str("server");
    }
    if base == "polygate" {
        base.push_str("-tools");
    }
    let mut name = base.clone();
    for index in 2u64.. {
        if !taken.contains(&name) {
            break;
        }
        let suffix = format!("-{index}");
        name = format!("{}{}", &base[..base.len().min(24 - suffix.len())], suffix);
    }
    name
}

fn valid_field(name: &str, header: bool) -> bool {
    if name.is_empty() {
        return false;
    }
    if header {
        name.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&b))
    } else {
        !name.as_bytes()[0].is_ascii_digit()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }
}

pub(super) fn plan(edit: Edit) -> Value {
    use Edit::*;
    match edit {
        Slug { raw, taken } => json!(slug(&raw, &taken)),
        Import { rows } => Value::Array(
            rows.into_iter()
                .map(|r| {
                    let transport = if r.remote {
                        if r.event { "sse" } else { "http" }
                    } else if r.command {
                        "stdio"
                    } else {
                        "invalid"
                    };
                    json!([transport, r.enabled && !r.disabled])
                })
                .collect(),
        ),
        Keys { selected, known } => json!(selected.iter().all(|id| known.contains(id))),
        Server {
            name,
            transport,
            previous,
            taken,
        } => json!(if !matches!(transport.as_str(), "http" | "sse" | "stdio") {
            "transport"
        } else if previous.is_some_and(|p| (p == "stdio") != (transport == "stdio")) {
            "change"
        } else if name.len() > 24
            || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            "name"
        } else if name == "polygate" {
            "reserved"
        } else if taken.contains(&name) {
            "duplicate"
        } else {
            "ok"
        }),
        Fields { header, rows } => {
            for (i, (name, masked, known)) in rows.into_iter().enumerate() {
                if !valid_field(&name, header) {
                    return json!([i, "invalid"]);
                }
                if masked && !known {
                    return json!([i, "missing"]);
                }
            }
            Value::Null
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trims_prefixes_and_reserves_the_builtin_namespace() {
        let used = HashSet::from(["example".into(), "example-2".into()]);
        assert_eq!(slug("123 Example!!!", &used), "example-3");
        assert_eq!(slug("Polygate", &used), "polygate-tools");
        assert_eq!(slug("工具", &used), "server");
        assert!(valid_field("X-Example", true));
        assert!(!valid_field("X-Example", false));
        assert!(!valid_field("2bad", false));
    }
}
