//! MCP cannot use relays or provider-private routes. Explicit non-default
//! pins stay pinned so the network layer can refuse disabled destinations.
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Route {
    id: String,
    enabled: bool,
    relay: bool,
    private: bool,
}

pub(super) fn select<'a>(routes: &'a [Route], selected: &str, pin: &'a str) -> &'a str {
    if !pin.is_empty() && pin != "direct" {
        return pin;
    }
    if routes
        .iter()
        .find(|r| r.id == "direct")
        .is_none_or(|r| r.enabled)
    {
        return "direct";
    }
    let mut eligible = routes
        .iter()
        .filter(|r| r.enabled && !r.relay && !r.private);
    let first = eligible.next();
    if let Some(first) = first {
        if first.id == selected {
            return &first.id;
        }
        return eligible
            .find(|r| r.id == selected)
            .map_or(first.id.as_str(), |r| r.id.as_str());
    }
    // A disabled Direct sentinel is rejected by networkFetch.
    "direct"
}
