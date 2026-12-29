//! The worker reports connection facts only. Never transfer server settings,
//! private headers, commands or environment variables to this policy.
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Off,
    Connecting,
    Ready,
    Error,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Intent {
    Sync,
    Acquire,
    Reconnect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    intent: Intent,
    state: State,
    enabled: bool,
    same: bool,
    opening: bool,
    connected: bool,
    cooling: bool,
}

pub(super) fn action(s: Snapshot) -> &'static str {
    if !s.enabled {
        return "disable";
    }
    if !s.same {
        return "connect";
    }
    if s.opening {
        return "join";
    }
    if matches!(s.intent, Intent::Reconnect) {
        return "connect";
    }
    match s.state {
        State::Ready if s.connected => "reuse",
        State::Error if s.cooling || matches!(s.intent, Intent::Sync) => "defer",
        _ => "connect",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_replacement_supersedes_backoff_and_pending_work() {
        let snapshot = || Snapshot {
            intent: Intent::Acquire,
            state: State::Error,
            enabled: true,
            same: true,
            opening: false,
            connected: false,
            cooling: true,
        };
        assert_eq!(action(snapshot()), "defer");
        assert_eq!(
            action(Snapshot {
                state: State::Ready,
                connected: true,
                ..snapshot()
            }),
            "reuse"
        );
        let facts = serde_json::json!({"intent":"acquire","state":"error","same":true,"enabled":true,"opening":false,"connected":false,"cooling":true});
        for key in ["headers", "command", "env", "url"] {
            let mut input = facts.clone();
            input[key] = serde_json::json!("private");
            assert!(serde_json::from_value::<Snapshot>(input).is_err());
        }
        assert_eq!(
            action(Snapshot {
                same: false,
                ..snapshot()
            }),
            "connect"
        );
        assert_eq!(
            action(Snapshot {
                same: false,
                opening: true,
                ..snapshot()
            }),
            "connect"
        );
        assert_eq!(
            action(Snapshot {
                opening: true,
                ..snapshot()
            }),
            "join"
        );
        assert_eq!(
            action(Snapshot {
                intent: Intent::Reconnect,
                ..snapshot()
            }),
            "connect"
        );
        assert_eq!(
            action(Snapshot {
                enabled: false,
                opening: true,
                ..snapshot()
            }),
            "disable"
        );
        assert_eq!(
            action(Snapshot {
                state: State::Ready,
                ..snapshot()
            }),
            "connect"
        );
    }
}
