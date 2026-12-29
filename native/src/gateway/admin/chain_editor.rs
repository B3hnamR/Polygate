use super::*;

pub(super) fn write(state: &StandaloneState, val: Value, delete: bool) -> Response {
    let models = state.models.all();
    let known = |s: &str| models.iter().any(|m| m.id == s || m.upstream_id == s);
    let id = val["id"].as_str().unwrap_or("").trim();
    let result = crate::storage::update_settings(&state.backend.state_dir, |s| {
        let invalid = |msg: &'static str| (StatusCode::BAD_REQUEST, msg);
        let rows = s
            .as_object_mut()
            .and_then(|o| {
                o.entry("chains")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
            })
            .ok_or_else(|| invalid("Invalid chain settings"))?;
        let pos = rows
            .iter()
            .position(|row| row["id"] == id && !id.is_empty());
        if (delete || !id.is_empty()) && pos.is_none() {
            return Err((StatusCode::NOT_FOUND, "Chain not found"));
        }
        if delete {
            rows.remove(pos.unwrap());
            return Ok(json!({"ok":true}));
        }
        let old = pos.map(|p| &rows[p]).unwrap_or(&Value::Null);
        let field = |key: &str| val.get(key).unwrap_or(&old[key]);
        let name = field("name").as_str().unwrap_or("").trim().to_lowercase();
        let steps: Vec<String> = field("models")
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| m.as_str().unwrap_or("").trim().to_owned())
            .collect();
        let mask = steps
            .iter()
            .map(|step| {
                known(step)
                    || old["models"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == step.as_str()))
            })
            .collect();
        let collision = rows.iter().enumerate().any(|(i, c)| {
            Some(i) != pos
                && c["name"]
                    .as_str()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&name))
        });
        let enabled = field("enabled").as_bool().unwrap_or(true);
        let plan = chain_validation::validate(
            name.clone(),
            known(&name),
            collision,
            steps,
            mask,
            field("description")
                .as_str()
                .unwrap_or("")
                .trim()
                .to_owned(),
            val.get("enabled").is_none_or(Value::is_boolean),
        );
        if plan["ok"] != true {
            return Err(invalid(match plan["code"].as_str().unwrap_or("") {
                "reserved_auto" => "Auto is already built in. Pick another name.",
                "collides_model" => "A model is already called that. Pick another name.",
                "collides_chain" => "A chain with this name already exists.",
                "empty_steps" => "Add at least one model.",
                "too_many_steps" => "Choose up to eight steps.",
                "unknown_step" => "A step is not a model Polygate knows. Choose a listed model.",
                "duplicate_step" => "The same step appears twice.",
                "invalid_enabled" => "Enabled must be a boolean.",
                _ => {
                    "Use up to 40 letters, numbers, dots, dashes or underscores. Start with a letter or number."
                }
            }));
        }
        let id = if pos.is_some() {
            id.to_owned()
        } else {
            uuid::Uuid::new_v4().simple().to_string()
        };
        let mut row = json!({"id":id,"name":name,"models":plan["steps"],"enabled":enabled,"created":old["created"].as_u64().unwrap_or_else(now_ms)});
        if !plan["description"].is_null() {
            row["description"] = plan["description"].clone();
        }
        if let Some(i) = pos {
            rows[i] = row.clone();
        } else {
            if rows.len() >= 100 {
                return Err(invalid("Up to 100 chains are supported."));
            }
            rows.push(row.clone());
        }
        Ok(json!({"ok":true,"chain":row}))
    });
    match result {
        Ok(Ok(reply)) => ok_json(reply),
        Ok(Err((status, message))) => super::super::direct::json_response(
            status,
            json!({"error":{"message":message,"type":"invalid_chain"}}),
        ),
        Err(_) => super::super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"save_failed"}),
        ),
    }
}
