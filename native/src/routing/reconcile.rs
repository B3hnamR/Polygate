use super::capabilities::{Capabilities, Signals};
// Decide what an omission means without receiving model names or credentials.
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub(crate) struct Refresh {
    pub id: u64,
    kind: String,
    selected: bool,
    authoritative: bool,
    now: u64,
    rows: Vec<Previous>,
    features: Vec<Signals>,
}

#[derive(Deserialize)]
struct Previous {
    seen: bool,
    absent: bool,
    available: bool,
    checked: u64,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Update,
    Retry,
    Keep,
    Remove,
    Missing,
}

#[derive(Serialize)]
pub(crate) struct Plan {
    actions: Vec<Action>,
    capabilities: Vec<Capabilities>,
}

impl Refresh {
    pub fn plan(&self) -> Plan {
        Plan {
            actions: self.reconcile(),
            capabilities: self
                .features
                .iter()
                .map(|s| s.resolve(&self.kind))
                .collect(),
        }
    }
    pub fn reconcile(&self) -> Vec<Action> {
        let complete = matches!(
            self.kind.as_str(),
            "qwenwork" | "workbuddy" | "free" | "kilo" | "zai" | "deepai" | "freebuff"
        );
        self.rows
            .iter()
            .map(|row| {
                if row.seen {
                    if row.absent {
                        Action::Retry
                    } else {
                        Action::Update
                    }
                } else if !self.authoritative {
                    Action::Keep
                } else if self.selected || complete {
                    Action::Remove
                } else if self.kind == "openai"
                    && row.available
                    && row.checked.saturating_add(7 * 86_400_000) > self.now
                {
                    Action::Keep
                } else {
                    Action::Missing
                }
            })
            .collect()
    }
}

#[test]
fn omissions_respect_provider_policy_and_failed_fetches() {
    use Action::*;
    let mut refresh = Refresh {
        id: 1,
        kind: "openai".into(),
        selected: false,
        authoritative: true,
        now: 7 * 86_400_000,
        features: vec![],
        rows: vec![
            Previous {
                seen: true,
                absent: true,
                available: false,
                checked: 0,
            },
            Previous {
                seen: false,
                absent: false,
                available: true,
                checked: 1,
            },
            Previous {
                seen: false,
                absent: false,
                available: true,
                checked: 0,
            },
        ],
    };
    assert_eq!(refresh.reconcile(), [Retry, Keep, Missing]);
    refresh.selected = true;
    assert_eq!(refresh.reconcile(), [Retry, Remove, Remove]);
    refresh.selected = false;
    refresh.kind = "kilo".into();
    assert_eq!(refresh.reconcile(), [Retry, Remove, Remove]);
    refresh.authoritative = false;
    assert_eq!(refresh.reconcile(), [Retry, Keep, Keep]);
}
