//! Gateway readiness checklist and agent recovery item evaluation and sorting.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyIssue {
    id: String,
    name: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MissingRoute {
    provider_id: String,
    provider_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogIssue {
    provider_id: String,
    provider_name: String,
    error: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteIssue {
    id: String,
    name: String,
    warp_down: bool,
    rest_until_label: Option<String>,
    reset_until_label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PausedSession {
    id: String,
    detail: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRecoveryInput {
    desktop: bool,
    engine_state: String,
    engine_installed: bool,
    engine_message: String,
    agent_key_problem: String,
    paused_sessions: Vec<PausedSession>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
enum Request {
    Evaluate {
        provider_count: usize,
        known_count: usize,
        usable_count: usize,
        starting: bool,
        first_back_label: String,
        usable_key_count: usize,
        key_count: usize,
        all_key_reasons: String,
        key_issues: Vec<KeyIssue>,
        any_allowed_model: bool,
        any_routed: bool,
        route_reason: String,
        missing_routes: Vec<MissingRoute>,
        catalog_issues: Vec<CatalogIssue>,
        route_issues: Vec<RouteIssue>,
        agent_recovery: AgentRecoveryInput,
    },
    AgentRecovery {
        input: AgentRecoveryInput,
    },
}

fn refresh_fix() -> Value {
    json!({ "label": "Refresh catalog", "endpoint": "/admin/discover" })
}

fn push_agent_recovery(items: &mut Vec<Value>, input: AgentRecoveryInput) {
    if !input.desktop
        || (!input.engine_installed && !matches!(input.engine_state.as_str(), "running" | "failed"))
    {
        return;
    }
    if input.engine_state == "failed" {
        let mut item = json!({
            "id": "agent_engine",
            "severity": "warning",
            "title": "The coding agent engine stopped with a problem",
            "detail": if input.engine_message.is_empty() {
                "Agent sessions cannot run. Other model clients can still use the gateway."
            } else {
                input.engine_message.as_str()
            },
            "page": "Agent",
        });
        if input.engine_installed {
            item["fix"] = json!({
                "label": "Start agent engine",
                "endpoint": "/admin/agent/engine/start"
            });
        }
        items.push(item);
    }
    if !input.agent_key_problem.is_empty() {
        items.push(json!({
            "id": "agent_key",
            "severity": "warning",
            "title": "The agent client key cannot be used",
            "detail": format!(
                "The agent key cannot make requests because {}. Review it in Settings; it is never enabled automatically.",
                input.agent_key_problem
            ),
            "page": "Settings",
        }));
    }
    for session in input.paused_sessions {
        items.push(json!({
            "id": format!("agent_paused:{}", session.id),
            "severity": "warning",
            "title": "An agent session is paused",
            "detail": session.detail,
            "page": "Agent",
        }));
    }
}

fn severity_rank(item: &Value) -> u8 {
    if item.get("severity").and_then(Value::as_str) == Some("blocking") {
        0
    } else {
        1
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::AgentRecovery { input } => {
            let mut items = Vec::new();
            push_agent_recovery(&mut items, input);
            json!({ "items": items })
        }
        Request::Evaluate {
            provider_count,
            known_count,
            usable_count,
            starting,
            first_back_label,
            usable_key_count,
            key_count,
            all_key_reasons,
            key_issues,
            any_allowed_model,
            any_routed,
            route_reason,
            missing_routes,
            catalog_issues,
            route_issues,
            agent_recovery,
        } => {
            let mut items = Vec::new();
            if provider_count == 0 {
                items.push(json!({
                    "id": "no_provider",
                    "severity": "blocking",
                    "title": "No provider is switched on",
                    "detail": "No provider is switched on.",
                    "page": "Providers",
                }));
            } else if known_count == 0 && !starting {
                items.push(json!({
                    "id": "no_models",
                    "severity": "blocking",
                    "title": "No models were found",
                    "detail": "No usable models are known yet. Refresh the model catalog.",
                    "page": "Models",
                    "fix": refresh_fix(),
                }));
            } else if known_count > 0 && usable_count == 0 {
                let noun = if known_count == 1 {
                    "model is"
                } else {
                    "models are"
                };
                items.push(json!({
                    "id": "models_resting",
                    "severity": "blocking",
                    "title": "Every model is resting",
                    "detail": format!(
                        "All {known_count} known {noun} resting after errors; the first is back at {first_back_label}. The pause can be turned off on the Models page."
                    ),
                    "page": "Models",
                }));
            }

            if usable_key_count == 0 {
                let detail = if key_count > 0 {
                    format!("No client API key can be used: {all_key_reasons}.")
                } else {
                    "No client API key exists. Add one in Settings.".to_owned()
                };
                items.push(json!({
                    "id": "no_key",
                    "severity": "blocking",
                    "title": "No client key can be used",
                    "detail": detail,
                    "page": "Settings",
                }));
            } else {
                for issue in key_issues {
                    items.push(json!({
                        "id": format!("key:{}", issue.id),
                        "severity": "warning",
                        "title": format!("Client key \"{}\" {}", issue.name, issue.reason),
                        "detail": "Requests that use this key are rejected.",
                        "page": "Settings",
                    }));
                }
            }

            if usable_count > 0 {
                if usable_key_count > 0 && !any_allowed_model {
                    items.push(json!({
                        "id": "no_allowed_model",
                        "severity": "blocking",
                        "title": "No client key can use the available models",
                        "detail": "No usable client API key allows a model that can be used right now. Review the key model allow-lists in Settings; the Agent key also needs a model with tool support.",
                        "page": "Settings",
                    }));
                } else if !any_routed {
                    let detail = if route_reason.is_empty() {
                        "No route can take a request right now.".to_owned()
                    } else {
                        route_reason
                    };
                    items.push(json!({
                        "id": "no_route",
                        "severity": "blocking",
                        "title": "No route can take requests",
                        "detail": detail,
                        "page": "Routing",
                    }));
                }
            }

            for missing in missing_routes {
                items.push(json!({
                    "id": format!("missing:{}", missing.provider_id),
                    "severity": "warning",
                    "title": format!("{} lists a route that no longer exists", missing.provider_name),
                    "detail": "Choose its routes again on the Providers page.",
                    "page": "Providers",
                }));
            }

            for cat in catalog_issues {
                items.push(json!({
                    "id": format!("catalog:{}", cat.provider_id),
                    "severity": "warning",
                    "title": format!("{}: the model list could not be read", cat.provider_name),
                    "detail": cat.error,
                    "page": "Models",
                    "fix": refresh_fix(),
                }));
            }

            let mut warp_said = false;
            for route in route_issues {
                if route.warp_down && !warp_said {
                    warp_said = true;
                    items.push(json!({
                        "id": "warp_down",
                        "severity": "warning",
                        "title": "Cloudflare WARP is not connected",
                        "detail": "Requests assigned to WARP cannot leave.",
                        "page": "WARP",
                        "fix": { "label": "Reconnect WARP", "endpoint": "/admin/warp/connect" },
                    }));
                }
                if let Some(rest_label) = route.rest_until_label {
                    items.push(json!({
                        "id": format!("rest:{}", route.id),
                        "severity": "warning",
                        "title": format!("{} is resting after errors", route.name),
                        "detail": format!(
                            "Requests wait for it until {rest_label}. If the connection is back, try it again now."
                        ),
                        "page": "Routing",
                        "fix": {
                            "label": "Try it again now",
                            "endpoint": "/admin/routes/resume",
                            "body": { "id": route.id }
                        },
                    }));
                }
                if let Some(reset_label) = route.reset_until_label {
                    items.push(json!({
                        "id": format!("used:{}", route.id),
                        "severity": "warning",
                        "title": format!("{} has used up its daily allowance", route.name),
                        "detail": format!(
                            "OpenCode Free is not available through this exit until {reset_label}."
                        ),
                        "page": "Routing",
                    }));
                }
            }

            push_agent_recovery(&mut items, agent_recovery);
            items.sort_by_key(severity_rank);
            json!({ "items": items })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checklist_policy_v1(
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
    fn evaluates_and_sorts_blocking_before_warnings() {
        let out = eval(json!({
            "op": "evaluate",
            "provider_count": 1,
            "known_count": 2,
            "usable_count": 2,
            "starting": false,
            "first_back_label": "",
            "usable_key_count": 1,
            "key_count": 2,
            "all_key_reasons": "",
            "key_issues": [{ "id": "k2", "name": "Old", "reason": "has expired" }],
            "any_allowed_model": false,
            "any_routed": true,
            "route_reason": "",
            "missing_routes": [],
            "catalog_issues": [],
            "route_issues": [{
                "id": "r1",
                "name": "WARP",
                "warp_down": true,
                "rest_until_label": "10:00",
                "reset_until_label": null
            }],
            "agent_recovery": {
                "desktop": true,
                "engine_state": "failed",
                "engine_installed": true,
                "engine_message": "",
                "agent_key_problem": "it is missing",
                "paused_sessions": [{ "id": "s1", "detail": "paused" }]
            }
        }));
        let items = out["items"].as_array().unwrap();
        assert_eq!(items[0]["id"], "no_allowed_model");
        assert_eq!(items[0]["severity"], "blocking");
        assert!(items.iter().skip(1).all(|i| i["severity"] == "warning"));
        assert!(items.iter().any(|i| i["id"] == "warp_down"));
        assert!(items.iter().any(|i| i["id"] == "agent_engine"));
        assert!(items.iter().any(|i| i["id"] == "agent_key"));
        assert!(items.iter().any(|i| i["id"] == "agent_paused:s1"));
    }
}
