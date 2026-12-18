use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
pub(super) struct Permission {
    pub model: String,
    pub upstream: Option<String>,
    pub grants: Vec<String>,
    pub kinds: HashMap<String, String>,
}

impl Permission {
    pub fn allowed(&self) -> bool {
        allowed(
            &self.model,
            self.upstream.as_deref(),
            &self.grants,
            &self.kinds,
        )
    }
}

pub(super) fn allowed(
    model: &str,
    upstream: Option<&str>,
    grants: &[String],
    kinds: &HashMap<String, String>,
) -> bool {
    grants.is_empty()
        || model == "auto"
        || model.starts_with("auto:")
        || grants.iter().any(|grant| {
            // Legacy grants containing a slash stay provider-qualified after catalog changes.
            let alias = kinds
                .get(grant)
                .map_or_else(|| !grant.contains('/'), |kind| kind == "upstream");
            if alias {
                upstream == Some(grant.as_str())
            } else {
                grant == model
            }
        })
}
