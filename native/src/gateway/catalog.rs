#[cfg(test)]
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(test)]
use std::collections::{HashMap, HashSet};
#[cfg(test)]
#[derive(Deserialize)]
pub struct Catalog {
    providers: HashSet<String>,
    chains: Vec<String>,
    grants: Vec<String>,
    kinds: HashMap<String, String>,
    models: Vec<Model>,
}
#[cfg(test)]
#[derive(Deserialize)]
struct Model {
    id: String,
    provider: String,
    upstream: String,
    unavailable: bool,
}
#[cfg(test)]
impl Catalog {
    fn permitted(&self, m: &Model) -> bool {
        self.providers.contains(&m.provider)
            && !m.unavailable
            && super::grants::allowed(&m.id, Some(m.upstream.as_str()), &self.grants, &self.kinds)
    }
    pub fn list(&self) -> Value {
        let row = |id: &str, owner: &str| json!({"id":id,"object":"model","owned_by":owner});
        let mut rows = vec![row("auto", "polygate")];
        rows.extend(self.chains.iter().map(|name| row(name, "polygate-chain")));
        rows.extend(
            self.models
                .iter()
                .filter(|m| self.permitted(m))
                .map(|m| row(&m.id, &m.provider)),
        );
        json!({"object":"list","data":rows})
    }
}
pub fn estimate(body: &Value) -> Value {
    // Match the existing estimate based on JSON.stringify(...).length in UTF-16 units.
    json!({"input_tokens":body.to_string().encode_utf16().count().div_ceil(4),"estimated":true})
}
#[test]
fn grants_never_widen_across_providers() {
    let mut catalog: Catalog = serde_json::from_value(json!({
    "providers":["one","two"],"chains":["fast"],"grants":["one/a"],"kinds":{},
    "models":[{"provider":"one","id":"one/a","upstream":"a","unavailable":false},
    {"provider":"two","id":"two/one/a","upstream":"one/a","unavailable":false},
    {"provider":"off","id":"off/one/a","upstream":"one/a","unavailable":false},
    {"provider":"two","id":"two/b","upstream":"one/a","unavailable":true}]
    }))
    .unwrap();
    let items = catalog.list();
    assert_eq!(items["data"].as_array().unwrap().len(), 3);
    assert_eq!(items["data"][2]["id"], "one/a");
    catalog.kinds.insert("one/a".into(), "upstream".into());
    let items = catalog.list();
    assert_eq!(items["data"].as_array().unwrap().len(), 3);
    assert_eq!(items["data"][2]["id"], "two/one/a");
}
#[test]
fn unicode_token_estimate() {
    assert_eq!(estimate(&json!({"x":"你好😃"}))["input_tokens"], 3);
}
