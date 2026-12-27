//! Revalidate a live request without charging admission twice. No bearer
//! tokens, private server signatures or raw tool definitions cross this API.
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    dashboard: bool,
    admitted: bool,
    presented: bool,
    unchanged: bool,
    enabled: bool,
    expires: f64,
    now: f64,
    used: f64,
    budget: f64,
    hub: bool,
}

pub(super) fn check(s: Identity) -> &'static str {
    if !s.admitted {
        if !s.dashboard || s.presented {
            return "required";
        }
    } else {
        if !s.presented || !s.unchanged {
            return "changed";
        }
        if !s.enabled
            || (s.expires != 0.0 && s.expires < s.now)
            || (s.budget != 0.0 && s.used >= s.budget)
        {
            return "inactive";
        }
    }
    if !s.hub {
        return "off";
    }
    "allow"
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grants {
    enabled: bool,
    caller: Option<String>,
    keys: HashSet<String>,
    disabled: HashSet<String>,
    // None means a normal client. An empty list means no permitted tools.
    shared: Option<HashSet<(String, String)>>,
    tools: Vec<(String, String)>,
}

pub(super) fn visible(g: Grants) -> Vec<usize> {
    if !g.enabled
        || g.caller
            .is_some_and(|id| !g.keys.is_empty() && !g.keys.contains(&id))
    {
        return Vec::new();
    }
    g.tools
        .iter()
        .enumerate()
        .filter_map(|(i, tool)| {
            if g.disabled.contains(&tool.0) {
                return None;
            }
            if let Some(selected) = &g.shared
                && (tool.1.is_empty() || !selected.contains(tool))
            {
                return None;
            }
            Some(i)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn access_checks_expiry_budget_identity_and_dashboard_authority() {
        let baseline = || Identity {
            dashboard: false,
            admitted: true,
            presented: true,
            unchanged: true,
            enabled: true,
            expires: 100.0,
            now: 100.0,
            used: 1.0,
            budget: 2.0,
            hub: true,
        };
        assert_eq!(check(baseline()), "allow");
        assert_eq!(
            check(Identity {
                used: 2.0,
                ..baseline()
            }),
            "inactive"
        );
        assert_eq!(
            check(Identity {
                now: 101.0,
                ..baseline()
            }),
            "inactive"
        );
        assert_eq!(
            check(Identity {
                unchanged: false,
                ..baseline()
            }),
            "changed"
        );
        assert_eq!(
            check(Identity {
                admitted: false,
                dashboard: true,
                ..baseline()
            }),
            "required"
        );
        assert_eq!(
            check(Identity {
                admitted: false,
                dashboard: true,
                presented: false,
                ..baseline()
            }),
            "allow"
        );
        assert_eq!(
            check(Identity {
                hub: false,
                ..baseline()
            }),
            "off"
        );
    }

    #[test]
    fn exact_consent_and_key_grants_intersect() {
        let grants = || Grants {
            enabled: true,
            caller: Some("k".into()),
            keys: HashSet::from(["k".into()]),
            disabled: HashSet::from(["write".into()]),
            shared: Some(HashSet::from([
                ("read".into(), "v1".into()),
                ("write".into(), "v1".into()),
            ])),
            tools: vec![
                ("read".into(), "v2".into()),
                ("read".into(), "v1".into()),
                ("write".into(), "v1".into()),
            ],
        };
        assert_eq!(visible(grants()), vec![1]);
        assert!(
            visible(Grants {
                caller: Some("other".into()),
                ..grants()
            })
            .is_empty()
        );
        assert!(
            visible(Grants {
                shared: Some(HashSet::new()),
                ..grants()
            })
            .is_empty()
        );
        assert_eq!(
            visible(Grants {
                shared: None,
                ..grants()
            }),
            vec![0, 1]
        );
    }
}
