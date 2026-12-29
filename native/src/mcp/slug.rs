use std::collections::HashSet;

pub(super) fn slug(raw: &str, taken: &HashSet<String>) -> String {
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
