//! Outbound client control messages. Tool calls, credentials and results stay
//! with the transport. Decisions are pure so retrying a short buffer is safe.
use super::protocol::negotiate;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Command {
    Start {
        version: String,
    },
    Ready {
        protocol: String,
    },
    Cancel {
        id: u64,
        #[serde(default)]
        caller: bool,
    },
    Incoming {
        method: String,
        identified: bool,
    },
    Page {
        page: u32,
        more: bool,
        repeated: bool,
    },
}

pub(super) fn plan(command: Command) -> Value {
    use Command::*;
    match command {
        Start { version } => {
            json!({"protocolVersion":negotiate(""),"capabilities":{"roots":{"listChanged":false}},
            "clientInfo":{"name":"Polygate","title":"Polygate MCP hub","version":version}})
        }
        Ready { protocol } => {
            json!({"protocol":negotiate(&protocol),"message":{"jsonrpc":"2.0","method":"notifications/initialized"}})
        }
        Cancel { id, caller } => {
            let reason = if caller {
                "Cancelled in Polygate"
            } else {
                "Timed out in Polygate"
            };
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":reason}})
        }
        Incoming { method, identified } => match (identified, method.as_str()) {
            (true, "") => json!({"action":"settle"}),
            (true, "ping") => json!({"action":"reply","result":{}}),
            (true, "roots/list") => json!({"action":"reply","result":{"roots":[]}}),
            (true, _) => {
                json!({"action":"reply","error":{"code":-32601,"message":format!("Polygate does not support {method}")}})
            }
            (false, "notifications/tools/list_changed") => json!({"action":"refresh"}),
            _ => json!({"action":"ignore"}),
        },
        Page {
            page,
            more,
            repeated,
        } => json!(if !more {
            "done"
        } else if repeated {
            "cycle"
        } else if page >= 20 {
            "limit"
        } else {
            "next"
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replies_never_expose_workspace_roots() {
        let cmd = |method: &str, identified| {
            plan(Command::Incoming {
                method: method.into(),
                identified,
            })
        };
        assert_eq!(cmd("roots/list", true)["result"], json!({"roots":[]}));
        assert_eq!(cmd("sampling/createMessage", true)["error"]["code"], -32601);
        assert_eq!(
            cmd("notifications/tools/list_changed", true)["action"],
            "reply"
        );
        assert_eq!(
            cmd("notifications/tools/list_changed", false)["action"],
            "refresh"
        );
        assert_eq!(cmd("", true)["action"], "settle");
    }
}
