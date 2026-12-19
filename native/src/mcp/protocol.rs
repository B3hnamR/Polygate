use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Hub {
    protocols: Vec<String>,
    instructions: String,
}

static HUB: LazyLock<Hub> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../backend/mcp/hub.json"))
        .expect("MCP protocol manifest")
});

pub(super) fn negotiate(asked: &str) -> &'static str {
    HUB.protocols
        .iter()
        .find(|p| p.as_str() == asked)
        .unwrap_or(&HUB.protocols[0])
        .as_str()
}

pub(super) fn initialize(asked: &str, scope: &str, version: &str) -> Value {
    let protocol = negotiate(asked);
    let (name, title) = if scope.is_empty() {
        ("polygate".to_owned(), "Polygate MCP hub".to_owned())
    } else {
        (format!("polygate-{scope}"), format!("{scope} via Polygate"))
    };
    let mut result = json!({"protocolVersion":protocol,"capabilities":{"tools":{"listChanged":false}},
            "serverInfo":{"name":name,"title":title,"version":version}});
    if scope.is_empty() {
        result["instructions"] = json!(HUB.instructions)
    }
    result
}
