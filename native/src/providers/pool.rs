//! Preserve provider order. The worker keeps all model and account data.
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Workbuddy,
    Qwenwork,
}

#[derive(Deserialize)]
struct Row {
    selected: bool,
    paid: bool,
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    kind: Kind,
    restricted: bool,
    rows: Vec<Row>,
}

impl Request {
    fn positions(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let include = if self.restricted {
                    row.selected
                } else {
                    match self.kind {
                        Kind::Workbuddy => !row.paid,
                        Kind::Qwenwork => true,
                    }
                };
                include.then_some(i)
            })
            .collect()
    }
}

pub(crate) fn reply(frame: &str) -> std::io::Result<String> {
    let request: Request = serde_json::from_str(frame)
        .map_err(|_| std::io::Error::other("Invalid pool selection frame"))?;
    let result = serde_json::to_string(&request.positions()).map_err(std::io::Error::other)?;
    Ok(format!("F{} {result}\n", request.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paid_models_require_explicit_workbuddy_selection() {
        let mut frame = json!({"id":4,"kind":"workbuddy","restricted":false,
          "rows":[{"paid":true,"selected":true},{"paid":false,"selected":false}]});
        assert_eq!(reply(&frame.to_string()).unwrap(), "F4 [1]\n");
        frame["kind"] = json!("qwenwork");
        assert_eq!(reply(&frame.to_string()).unwrap(), "F4 [0,1]\n");
        frame["restricted"] = json!(true);
        for kind in ["qwenwork", "workbuddy"] {
            frame["kind"] = json!(kind);
            assert_eq!(reply(&frame.to_string()).unwrap(), "F4 [0]\n");
        }
        frame["kind"] = json!("unknown");
        assert!(reply(&frame.to_string()).is_err());
    }
}
