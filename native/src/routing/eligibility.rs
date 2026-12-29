//! Provider route restrictions and cooldowns. No endpoint or account data.
use serde::Deserialize;

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Listed,
    Spread,
    Standby,
    Last,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    scope: Scope,
    kind: String,
    only: String,
    enabled: bool,
    ephemeral: bool,
    public_pool: bool,
    direct: bool,
    allow_direct: bool,
    spread_direct: bool,
    now: f64,
    cooldown_until: f64,
    exhausted_until: f64,
    kilo_until: f64,
}

impl Policy {
    fn eligible(&self) -> bool {
        if !self.enabled || self.cooldown_until > self.now {
            return false;
        }
        if !self.only.is_empty()
            && self.only != self.kind
            && !(self.only == "kilo"
                && matches!(
                    self.kind.as_str(),
                    "openai" | "workbuddy" | "qwenwork" | "zai" | "deepai" | "freebuff"
                ))
        {
            return false;
        }
        if matches!(self.kind.as_str(), "" | "free") && self.exhausted_until > self.now {
            return false;
        }
        if self.kind == "kilo" && self.kilo_until > self.now {
            return false;
        }
        if matches!(self.scope, Scope::Spread | Scope::Standby) {
            if self.ephemeral {
                return false;
            }
            if self.public_pool
                && !matches!(
                    self.kind.as_str(),
                    "" | "free" | "kilo" | "zai" | "deepai" | "freebuff"
                )
            {
                return false;
            }
        }
        match self.scope {
            Scope::Listed => true,
            Scope::Spread => !self.direct || self.spread_direct,
            Scope::Standby => !self.direct || self.allow_direct,
            Scope::Last => self.direct && self.allow_direct,
        }
    }
}

fn evaluate(bytes: &[u8]) -> i32 {
    serde_json::from_slice::<Policy>(bytes)
        .map(|p| i32::from(p.eligible()))
        .unwrap_or(-1)
}

/// # Safety
/// Caller supplies a readable immutable slice for this synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_network_eligible_v1(ptr: *const u8, len: u64) -> i32 {
    if ptr.is_null() || len == 0 || len > isize::MAX as u64 {
        return -1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the caller keeps the bounded input alive.
        evaluate(unsafe { std::slice::from_raw_parts(ptr, len as usize) })
    })
    .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn consent_and_allowance_are_scope_specific() {
        let mut input = json!({"kind":"openai","only":"","scope":"listed","enabled":true,
          "ephemeral":false,"publicPool":false,"direct":true,"allowDirect":false,"spreadDirect":false,
          "now":10,"cooldownUntil":10,"exhaustedUntil":11,"kiloUntil":0});
        let check = |v: &serde_json::Value| evaluate(v.to_string().as_bytes());
        assert_eq!(check(&input), 1);
        input["scope"] = json!("standby");
        assert_eq!(check(&input), 0);
        input["allowDirect"] = json!(true);
        assert_eq!(check(&input), 1);
        input["kind"] = json!("free");
        assert_eq!(check(&input), 0);
        input["kind"] = json!("kilo");
        assert_eq!(check(&input), 1);
        input["kiloUntil"] = json!(11);
        assert_eq!(check(&input), 0);
        assert_eq!(evaluate(b"{}"), -1);
    }
}

#[test]
fn direct_consent_cooldown_and_provider_restrictions_are_independent() {
    use serde_json::json;
    let base = json!({"kind":"openai","only":"","scope":"listed","enabled":true,
        "ephemeral":false,"publicPool":false,"direct":true,"allowDirect":false,"spreadDirect":false,
        "now":10,"cooldownUntil":10,"exhaustedUntil":11,"kiloUntil":0});
    for (delta, expected) in [
        (json!({}), 1),
        (json!({"scope":"standby","spreadDirect":true}), 0),
        (json!({"scope":"spread","allowDirect":true}), 0),
        (json!({"scope":"last","allowDirect":true}), 1),
        (json!({"enabled":false}), 0),
        (json!({"kind":"free"}), 0),
        (json!({"kind":"kilo","kiloUntil":11}), 0),
        (json!({"kind":"kilo","now":11,"kiloUntil":11}), 1),
        (json!({"kind":"free","now":11}), 1),
        (json!({"now":9}), 0),
        (
            json!({"publicPool":true,"direct":false,"scope":"standby"}),
            0,
        ),
        (json!({"publicPool":true,"direct":false}), 1),
        (json!({"publicPool":true,"direct":false,"only":"free"}), 0),
    ] {
        let mut v = base.clone();
        v.as_object_mut()
            .unwrap()
            .extend(delta.as_object().unwrap().clone());
        assert_eq!(evaluate(v.to_string().as_bytes()), expected, "{v}");
    }
}
