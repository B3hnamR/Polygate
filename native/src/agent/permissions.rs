//! Agent permission decisions and project rule validation.
//! Matches backend/agent-permissions.ts without touching files or running commands.
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use std::sync::LazyLock;

static DANGEROUS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)\b(?:powershell|pwsh)(?:\.exe)?\b[^\r\n]*\s-(?:enc(?:odedcommand)?|e|ec)\b")
            .expect("valid regex"),
        Regex::new(
            r"(?i)(?:^|[\s;&|])(?:diskpart|format(?:\.com)?|bcdedit|reg(?:\.exe)?|regedit|cmdkey|vaultcmd)\b",
        )
        .expect("valid regex"),
        Regex::new(
            r"(?i)\b(?:curl|wget|Invoke-WebRequest|irm|iwr)\b[^\r\n]*\|\s*(?:sh|bash|pwsh|powershell|iex|Invoke-Expression)\b",
        )
        .expect("valid regex"),
        Regex::new(r"(?i)\b(?:Remove-Item|rm|rmdir|rd)\b[^\r\n]*(?:-r(?:ecurse)?\b|-rf\b|/s\b)")
            .expect("valid regex"),
    ]
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    action: String,
    resources: Vec<String>,
    effect: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Decide {
        mode: String,
        action: String,
        resources: Vec<String>,
        rules: Vec<Rule>,
        inspections: Vec<String>,
    },
    ValidateRule {
        action: String,
        resources: Vec<String>,
        effect: String,
    },
}

fn is_dangerous_shell(command: &str) -> bool {
    DANGEROUS.iter().any(|re| re.is_match(command))
}

fn is_allowed_rule_action(action: &str) -> bool {
    matches!(
        action,
        "shell" | "edit" | "read" | "webfetch" | "websearch" | "external_directory" | "subagent"
    )
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ValidateRule {
            action,
            resources,
            effect,
        } => {
            let valid = is_allowed_rule_action(&action)
                && !resources.is_empty()
                && resources.len() <= 100
                && resources
                    .iter()
                    .all(|r| !r.is_empty() && r.encode_utf16().count() <= 10_000)
                && matches!(effect.as_str(), "allow" | "deny");
            json!({ "valid": valid })
        }
        Request::Decide {
            mode,
            action,
            resources,
            rules,
            inspections,
        } => {
            let decision = if mode == "plan"
                && (matches!(action.as_str(), "shell" | "edit" | "subagent")
                    || action.starts_with("polygate_shared_"))
            {
                "deny"
            } else if action == "execute" || mode == "full" {
                "allow"
            } else if resources.is_empty() {
                "ask"
            } else if mode == "rules"
                && action == "shell"
                && resources.iter().any(|c| is_dangerous_shell(c))
            {
                "deny"
            } else if let Some(rule) = rules
                .iter()
                .rev()
                .find(|r| r.action == action && r.resources == resources)
                .filter(|r| matches!(r.effect.as_str(), "allow" | "deny"))
            {
                rule.effect.as_str()
            } else if mode == "rules"
                && action == "shell"
                && resources.iter().all(|r| inspections.contains(r))
            {
                "allow"
            } else {
                "ask"
            };
            json!({ "decision": decision })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_permission_v1(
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
    use serde_json::Value;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn enforces_plan_dangerous_shell_exact_rules_and_inspections() {
        assert_eq!(
            eval(
                json!({"op":"decide","mode":"plan","action":"polygate_shared_x","resources":["a"],"rules":[],"inspections":[]})
            )["decision"],
            "deny"
        );
        assert_eq!(
            eval(
                json!({"op":"decide","mode":"rules","action":"shell","resources":["powershell -enc AAAA"],"rules":[],"inspections":[]})
            )["decision"],
            "deny"
        );
        assert_eq!(
            eval(
                json!({"op":"decide","mode":"rules","action":"shell","resources":["git ls-files"],"rules":[],"inspections":["git ls-files"]})
            )["decision"],
            "allow"
        );
        assert_eq!(
            eval(
                json!({"op":"decide","mode":"ask","action":"shell","resources":["npm test"],"rules":[{"action":"shell","resources":["npm test"],"effect":"allow"}],"inspections":[]})
            )["decision"],
            "allow"
        );
        assert_eq!(
            eval(
                json!({"op":"validate_rule","action":"shell","resources":["npm test"],"effect":"allow"})
            )["valid"],
            true
        );
        assert_eq!(
            eval(
                json!({"op":"validate_rule","action":"execute","resources":["npm test"],"effect":"allow"})
            )["valid"],
            false
        );
    }
}
