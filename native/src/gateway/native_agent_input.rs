use serde_json::{Value, json};

pub fn skills(settings: &Value) -> Vec<Value> {
    settings["agent"]["library"]["skills"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

pub fn content(m: &Value, settings: &Value) -> Result<Value, &'static str> {
    let mut text = m["text"].as_str().unwrap_or_default().to_owned();
    let mut images = Vec::new();
    let mut size = 0;
    for (i, f) in m["files"].as_array().into_iter().flatten().enumerate() {
        let data = f["data"].as_str().ok_or("Missing inline data")?;
        let mime = f["mime"].as_str().ok_or("Missing file type")?;
        if i >= 8 || data.len() > 14_000_000 {
            return Err("Too many files or file too large");
        }
        let bytes = super::deepai_http::decode_base64(data).map_err(|_| "Invalid file data")?;
        size += bytes.len();
        if size > 10 * 1024 * 1024 || bytes.is_empty() {
            return Err("Empty attachment or more than 10 MiB");
        }
        match mime {
 "image/jpeg"|"image/png"|"image/gif"|"image/webp"=>images.push(json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{data}")}})),
 "application/pdf"=>images.push(json!({"type":"file","file":{"filename":f["name"],"file_data":format!("data:{mime};base64,{data}")}})),
 _=>{let body=std::str::from_utf8(&bytes).map_err(|_|"Unsupported binary attachment")?;
 text.push_str(&format!("\nAttachment {}\n{}",f["name"].as_str().unwrap_or("file"),body));}
 }
    }
    for id in m["skills"].as_array().into_iter().flatten() {
        let id = id
            .as_str()
            .or_else(|| id["id"].as_str())
            .ok_or("Invalid skill")?;
        let item = skills(settings)
            .into_iter()
            .find(|k| k["id"] == id)
            .ok_or("Skill unavailable")?;
        text.push_str(&format!(
            "\nSkill {id}\n{}",
            item["text"].as_str().ok_or("Missing skill text")?
        ));
    }
    if images.is_empty() {
        return Ok(json!(text));
    }
    if !text.is_empty() {
        images.insert(0, json!({"type":"text","text":text}));
    }
    Ok(Value::Array(images))
}

pub fn rule(settings: &Value, folder: Option<&str>, tool: &str, args: &Value) -> Option<bool> {
    let folder = folder.filter(|f| !f.is_empty())?;
    settings["agent"]["rules"]
        .as_array()?
        .iter()
        .filter(|r| r["folder"] == folder && r["action"] == tool && r.get("input") == Some(args))
        .filter_map(|r| match r["effect"].as_str()? {
            "allow" => Some(true),
            "deny" => Some(false),
            _ => None,
        })
        .min()
}

#[test]
fn inline_content_and_scoped_rules() {
    let s = json!({"agent":{"library":{"skills":[{"id":"a","text":"Review code"}]},"rules":[{"folder":"a","action":"write","input":{"path":"x"},"effect":"allow"}]}});
    let m = json!({"skills":["a"],"files":[{"mime":"text/plain","data":"SGk="},{"mime":"image/png","data":"YWJj"}]});
    let out = content(&m, &s).unwrap();
    assert!(
        out[0]["text"]
            .as_str()
            .unwrap()
            .contains("Hi\nSkill a\nReview code")
    );
    assert_eq!(out[1]["image_url"]["url"], "data:image/png;base64,YWJj");
    assert!(content(&json!({"files":[{"path":"local"}]}), &s).is_err());
    assert_eq!(
        rule(&s, Some("a"), "write", &json!({"path":"x"})),
        Some(true)
    );
    assert_eq!(rule(&s, Some("a"), "write", &json!({"path":"y"})), None);
    assert_eq!(rule(&s, Some("b"), "write", &json!({"path":"x"})), None);
}
