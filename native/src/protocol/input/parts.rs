use super::{Issue, Result, shared::*};
use serde_json::{Value, json};

fn picture(p: &Value, tool: bool) -> Result<Value> {
    let mut image = match first(&p["image_url"], &p["url"]) {
        Value::String(s) if !s.is_empty() => json!({"url":s}),
        v if v.is_object() => v.clone(),
        _ if nonempty(&p["file_id"]).is_some() => {
            let prefix = if tool { "function_call_output " } else { "" };
            return Err(Issue::Invalid(format!(
                "{prefix}input_image with file_id is not supported; provide image_url or a data URL."
            )));
        }
        _ if tool => {
            return Err("Unsupported function_call_output content part type: input_image".into());
        }
        _ => return Err("input_image requires image_url.".into()),
    };
    copy(p, &mut image, &["detail"]);
    Ok(json!({"type":"image_url","image_url":image}))
}

fn file(p: &Value) -> Result<Value> {
    let mut data = json!({});
    for key in ["file_id", "file_data", "filename"] {
        if let Some(s) = nonempty(&p[key]) {
            data[key] = json!(s);
        }
    }
    if data["file_id"].is_null() && data["file_data"].is_null() {
        if nonempty(&p["file_url"]).is_some() {
            return Err(
                "input_file with file_url is not supported; provide file_data or file_id.".into(),
            );
        }
        return Err("input_file requires file_data or file_id.".into());
    }
    Ok(json!({"type":"file","file":data}))
}

pub(super) fn parts(list: &[Value], tool: bool) -> Result<(Vec<Value>, String)> {
    let mut content = vec![];
    let mut lines = vec![];
    for p in list {
        let text = match p["type"].as_str() {
            _ if p.is_string() => nonempty(p),
            Some("input_text" | "output_text" | "text")
                if !tool || nonempty(&p["text"]).is_some() =>
            {
                nonempty(&p["text"])
            }
            Some("input_image") => {
                content.push(picture(p, tool)?);
                continue;
            }
            Some("input_file") if !tool => {
                content.push(file(p)?);
                continue;
            }
            Some(kind) => {
                let source = if tool {
                    "function_call_output"
                } else {
                    "Responses input"
                };
                return Err(Issue::Invalid(format!(
                    "Unsupported {source} content part type: {kind}"
                )));
            }
            None => return Err(Issue::Compatibility),
        };
        if let Some(s) = text {
            if tool {
                lines.push(s);
            } else {
                content.push(json!({"type":"text","text":s}));
            }
        }
    }
    Ok((content, lines.join("\n")))
}
