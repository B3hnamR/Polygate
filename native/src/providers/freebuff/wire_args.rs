//! Freebuff wire tool-argument normalization and translation between client and official shapes.
use serde_json::{Map, Number, Value, json};

pub(super) fn norm_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub(super) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub(super) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

pub(super) fn truncate_utf16(value: &str, max_units: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

pub(super) fn tool_name_of(tool: Option<&Value>) -> String {
    tool.and_then(|t| t.get("function"))
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub(super) fn tool_props(tool: Option<&Value>) -> Vec<String> {
    tool.and_then(|t| t.get("function"))
        .and_then(|f| f.get("parameters"))
        .and_then(|p| p.get("properties"))
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

pub(super) fn nested_item_props(tool: Option<&Value>, array_key: &str) -> Vec<String> {
    tool.and_then(|t| t.get("function"))
        .and_then(|f| f.get("parameters"))
        .and_then(|p| p.get("properties"))
        .and_then(|p| p.get(array_key))
        .and_then(|k| k.get("items"))
        .and_then(|i| i.get("properties"))
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

pub(super) fn tool_supports_bulk_edit(tool: Option<&Value>) -> bool {
    let props = tool_props(tool);
    props.iter().any(|k| k == "replacements" || k == "edits")
}

pub(super) fn pick_value<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(v) = obj.get(*key)
            && !v.is_null()
        {
            return Some(v);
        }
    }
    None
}

fn choose_key<'a>(props: &[String], candidates: &[&'a str]) -> Option<&'a str> {
    if props.is_empty() {
        return candidates.first().copied();
    }
    candidates
        .iter()
        .copied()
        .find(|cand| props.iter().any(|p| p == cand))
}

fn set_client_value(
    out: &mut Map<String, Value>,
    props: &[String],
    candidates: &[&str],
    value: Value,
) {
    if value.is_null() {
        return;
    }
    if let Some(key) = choose_key(props, candidates) {
        out.insert(key.to_owned(), value);
    }
}

fn string_array(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_string())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn js_round_to_value(value: f64) -> Value {
    let rounded = (value + 0.5).floor();
    if rounded.is_finite()
        && rounded >= i64::MIN as f64
        && rounded <= i64::MAX as f64
        && rounded.fract() == 0.0
    {
        Value::Number(Number::from(rounded as i64))
    } else {
        Number::from_f64(rounded).map_or(Value::Null, Value::Number)
    }
}

fn number_value_if_whole(value: f64) -> Value {
    if value.is_finite()
        && value >= i64::MIN as f64
        && value <= i64::MAX as f64
        && value.fract() == 0.0
    {
        Value::Number(Number::from(value as i64))
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

pub(super) fn normalize_replacements(raw: Option<&Value>) -> Vec<Value> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let old_string = pick_value(
            obj,
            &[
                "oldString",
                "old_string",
                "old_str",
                "oldText",
                "search",
                "find",
                "target",
            ],
        )
        .and_then(Value::as_str);
        let new_string = pick_value(
            obj,
            &[
                "newString",
                "new_string",
                "new_str",
                "newText",
                "replace",
                "replacement",
            ],
        )
        .and_then(Value::as_str);
        let (Some(old_string), Some(new_string)) = (old_string, new_string) else {
            continue;
        };
        let allow_multiple = obj
            .get("allowMultiple")
            .filter(|v| !v.is_null())
            .or_else(|| obj.get("replace_all").filter(|v| !v.is_null()))
            .or_else(|| obj.get("replaceAll").filter(|v| !v.is_null()))
            .is_some_and(js_truthy);
        let mut entry = Map::new();
        entry.insert("oldString".to_owned(), Value::String(old_string.to_owned()));
        entry.insert("newString".to_owned(), Value::String(new_string.to_owned()));
        if allow_multiple {
            entry.insert("allowMultiple".to_owned(), Value::Bool(true));
        }
        out.push(Value::Object(entry));
    }
    out
}

pub(super) fn to_official_args(official_name: &str, args_raw: &Value) -> Value {
    let empty = Map::new();
    let args = args_raw.as_object().unwrap_or(&empty);
    match official_name {
        "read_files" => {
            if let Some(paths_raw) = args.get("paths").and_then(Value::as_array) {
                let paths: Vec<Value> = paths_raw
                    .iter()
                    .filter_map(|entry| {
                        if let Some(s) = entry.as_str() {
                            if !s.is_empty() {
                                return Some(Value::String(s.to_owned()));
                            }
                            return None;
                        }
                        if let Some(obj) = entry.as_object()
                            && let Some(path) = obj.get("path").and_then(Value::as_str)
                        {
                            let mut item = Map::new();
                            item.insert("path".to_owned(), Value::String(path.to_owned()));
                            if let Some(offset) = obj.get("offset").filter(|v| v.is_number()) {
                                item.insert("offset".to_owned(), offset.clone());
                            }
                            if let Some(limit) = obj.get("limit").filter(|v| v.is_number()) {
                                item.insert("limit".to_owned(), limit.clone());
                            }
                            return Some(Value::Object(item));
                        }
                        None
                    })
                    .collect();
                return json!({ "paths": paths });
            }
            let Some(path) =
                pick_value(args, &["path", "file_path", "filePath", "filename", "file"])
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            else {
                return Value::Object(args.clone());
            };
            let offset = pick_value(args, &["offset", "start_line", "startLine", "line"]);
            let explicit_limit = pick_value(args, &["limit", "num_lines", "numLines"]);
            let end_line = pick_value(args, &["end_line", "endLine"]);
            let mut entry = Map::new();
            entry.insert("path".to_owned(), Value::String(path.to_owned()));
            if let Some(off) = offset.filter(|v| v.is_number()) {
                entry.insert("offset".to_owned(), off.clone());
            }
            if let Some(lim) = explicit_limit.filter(|v| v.is_number()) {
                entry.insert("limit".to_owned(), lim.clone());
            } else if let Some(end) = end_line.and_then(Value::as_f64) {
                let start = offset
                    .and_then(Value::as_f64)
                    .filter(|n| *n >= 1.0)
                    .unwrap_or(1.0);
                let computed = (end - start + 1.0).max(1.0);
                entry.insert("limit".to_owned(), number_value_if_whole(computed));
            }
            json!({ "paths": [Value::Object(entry)] })
        }
        "str_replace" => {
            let Some(path) =
                pick_value(args, &["path", "file_path", "filePath", "filename", "file"])
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            else {
                return Value::Object(args.clone());
            };
            let mut replacements = normalize_replacements(args.get("replacements"));
            if replacements.is_empty() {
                if let Some(edits) = args.get("edits").filter(|v| v.is_array()) {
                    replacements = normalize_replacements(Some(edits));
                } else if let Some(changes) = args.get("changes").filter(|v| v.is_array()) {
                    replacements = normalize_replacements(Some(changes));
                } else {
                    let single = Value::Array(vec![Value::Object(args.clone())]);
                    replacements = normalize_replacements(Some(&single));
                }
            }
            if replacements.is_empty() {
                return Value::Object(args.clone());
            }
            let allow_all = args
                .get("allowMultiple")
                .filter(|v| !v.is_null())
                .or_else(|| args.get("replace_all").filter(|v| !v.is_null()))
                .or_else(|| args.get("replaceAll").filter(|v| !v.is_null()))
                .is_some_and(js_truthy);
            if allow_all {
                for r in &mut replacements {
                    if let Some(obj) = r.as_object_mut() {
                        obj.insert("allowMultiple".to_owned(), Value::Bool(true));
                    }
                }
            }
            json!({ "path": path, "replacements": replacements })
        }
        "write_file" => {
            let path = pick_value(args, &["path", "file_path", "filePath", "filename", "file"])
                .and_then(Value::as_str);
            let content =
                pick_value(args, &["content", "contents", "text", "data"]).and_then(Value::as_str);
            let (Some(path), Some(content)) = (path, content) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            out.insert("path".to_owned(), Value::String(path.to_owned()));
            out.insert("content".to_owned(), Value::String(content.to_owned()));
            if let Some(instructions) = args.get("instructions").and_then(Value::as_str) {
                out.insert(
                    "instructions".to_owned(),
                    Value::String(instructions.to_owned()),
                );
            }
            Value::Object(out)
        }
        "run_terminal_command" => {
            let Some(command) = pick_value(args, &["command", "cmd", "script", "shell_command"])
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Value::Object(args.clone());
            };
            let cwd = pick_value(
                args,
                &[
                    "cwd",
                    "workdir",
                    "workDir",
                    "working_directory",
                    "directory",
                    "path",
                ],
            )
            .and_then(Value::as_str);
            let mut timeout_val = pick_value(args, &["timeout_seconds", "timeoutSeconds"]).cloned();
            if timeout_val.is_none() {
                let ms = pick_value(args, &["timeout_ms", "timeoutMs"]).and_then(Value::as_f64);
                let generic = pick_value(args, &["timeout"]).and_then(Value::as_f64);
                if let Some(ms) = ms.filter(|n| *n > 0.0) {
                    timeout_val = Some(js_round_to_value(ms / 1000.0));
                } else if let Some(g) = generic.filter(|n| *n > 0.0) {
                    timeout_val = Some(if g > 600.0 {
                        js_round_to_value(g / 1000.0)
                    } else {
                        number_value_if_whole(g)
                    });
                }
            }
            let mut process_type = args.get("process_type").and_then(Value::as_str);
            if process_type.is_none_or(str::is_empty)
                && (args.get("run_in_background") == Some(&Value::Bool(true))
                    || args.get("background") == Some(&Value::Bool(true)))
            {
                process_type = Some("BACKGROUND");
            }
            let mut out = Map::new();
            out.insert("command".to_owned(), Value::String(command.to_owned()));
            if let Some(pt @ ("SYNC" | "BACKGROUND")) = process_type {
                out.insert("process_type".to_owned(), Value::String(pt.to_owned()));
            }
            if let Some(cwd) = cwd {
                out.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
            }
            if let Some(tv) = timeout_val
                && tv.as_f64().is_some_and(|n| n > 0.0)
            {
                out.insert("timeout_seconds".to_owned(), tv);
            }
            Value::Object(out)
        }
        "code_search" => {
            let Some(pattern) = pick_value(args, &["pattern", "query", "regex", "search", "text"])
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            out.insert("pattern".to_owned(), Value::String(pattern.to_owned()));
            if let Some(flags) = args
                .get("flags")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                out.insert("flags".to_owned(), Value::String(flags.to_owned()));
            }
            if let Some(cwd) =
                pick_value(args, &["cwd", "path", "directory", "dir"]).and_then(Value::as_str)
            {
                out.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
            }
            if let Some(max) =
                pick_value(args, &["maxResults", "max_results", "limit", "max_matches"])
                    .filter(|v| v.is_number())
            {
                out.insert("maxResults".to_owned(), max.clone());
            }
            Value::Object(out)
        }
        "glob" => {
            let Some(pattern) = pick_value(args, &["pattern", "glob", "query", "file_pattern"])
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            out.insert("pattern".to_owned(), Value::String(pattern.to_owned()));
            if let Some(cwd) =
                pick_value(args, &["cwd", "path", "directory", "dir"]).and_then(Value::as_str)
            {
                out.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
            }
            if let Some(max) =
                pick_value(args, &["max_results", "maxResults", "limit"]).filter(|v| v.is_number())
            {
                out.insert("max_results".to_owned(), max.clone());
            }
            Value::Object(out)
        }
        "list_directory" => {
            let path = pick_value(args, &["path", "dir", "directory", "file_path"])
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(".");
            json!({ "path": path })
        }
        "write_todos" => {
            let raw_todos = args
                .get("todos")
                .and_then(Value::as_array)
                .or_else(|| args.get("tasks").and_then(Value::as_array));
            let Some(raw_todos) = raw_todos.filter(|list| !list.is_empty()) else {
                return Value::Object(args.clone());
            };
            let todos: Vec<Value> = raw_todos
                .iter()
                .filter_map(Value::as_object)
                .map(|todo| {
                    let task = pick_value(
                        todo,
                        &[
                            "task",
                            "content",
                            "subject",
                            "title",
                            "step",
                            "description",
                            "text",
                        ],
                    )
                    .map(js_string)
                    .unwrap_or_default();
                    let completed = todo.get("completed") == Some(&Value::Bool(true))
                        || matches!(
                            todo.get("status").and_then(Value::as_str),
                            Some("completed" | "done")
                        );
                    json!({ "task": task, "completed": completed })
                })
                .collect();
            json!({ "todos": todos })
        }
        "web_search" => {
            let Some(query) = pick_value(args, &["query", "q", "search"]).and_then(Value::as_str)
            else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            out.insert("query".to_owned(), Value::String(query.to_owned()));
            if let Some(objective) =
                pick_value(args, &["objective", "description"]).and_then(Value::as_str)
            {
                out.insert("objective".to_owned(), Value::String(objective.to_owned()));
            }
            let extra = string_array(args.get("additional_queries"));
            if !extra.is_empty() {
                out.insert("additional_queries".to_owned(), Value::Array(extra));
            }
            if let Some(live) = args.get("live").and_then(Value::as_bool) {
                out.insert("live".to_owned(), Value::Bool(live));
            }
            Value::Object(out)
        }
        "read_url" => {
            let Some(url) =
                pick_value(args, &["url", "uri", "link", "href"]).and_then(Value::as_str)
            else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            out.insert("url".to_owned(), Value::String(url.to_owned()));
            if let Some(objective) =
                pick_value(args, &["objective", "prompt", "question", "instruction"])
                    .and_then(Value::as_str)
            {
                out.insert("objective".to_owned(), Value::String(objective.to_owned()));
            }
            if let Some(live) = args.get("live").and_then(Value::as_bool) {
                out.insert("live".to_owned(), Value::Bool(live));
            }
            if let Some(max_chars) = args.get("max_chars").filter(|v| v.is_number()) {
                out.insert("max_chars".to_owned(), max_chars.clone());
            }
            Value::Object(out)
        }
        "ask_user" => {
            let questions_raw: Vec<&Value> =
                if let Some(list) = args.get("questions").and_then(Value::as_array) {
                    list.iter().collect()
                } else if let Some(single) = args.get("question").filter(|v| v.is_object()) {
                    vec![single]
                } else {
                    Vec::new()
                };
            if questions_raw.is_empty() {
                return Value::Object(args.clone());
            }
            let questions: Vec<Value> = questions_raw
                .into_iter()
                .filter_map(Value::as_object)
                .map(|question| {
                    let options: Vec<Value> = question
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(Value::as_object)
                                .map(|option| {
                                    let label =
                                        pick_value(option, &["label", "value", "text", "title"])
                                            .map(js_string)
                                            .unwrap_or_default();
                                    let mut opt = Map::new();
                                    opt.insert("label".to_owned(), Value::String(label));
                                    if let Some(desc) =
                                        pick_value(option, &["description", "detail"])
                                            .and_then(Value::as_str)
                                    {
                                        opt.insert(
                                            "description".to_owned(),
                                            Value::String(desc.to_owned()),
                                        );
                                    }
                                    Value::Object(opt)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut q = Map::new();
                    let qtext = pick_value(question, &["question", "text", "prompt"])
                        .map(js_string)
                        .unwrap_or_default();
                    q.insert("question".to_owned(), Value::String(qtext));
                    if let Some(header) = question.get("header").and_then(Value::as_str) {
                        q.insert(
                            "header".to_owned(),
                            Value::String(truncate_utf16(header, 18)),
                        );
                    }
                    q.insert("options".to_owned(), Value::Array(options));
                    if let Some(multi) = question.get("multiSelect").and_then(Value::as_bool) {
                        q.insert("multiSelect".to_owned(), Value::Bool(multi));
                    }
                    Value::Object(q)
                })
                .collect();
            json!({ "questions": questions })
        }
        "suggest_followups" => {
            let source = args
                .get("followups")
                .filter(|v| !v.is_null())
                .or_else(|| args.get("suggestions").filter(|v| !v.is_null()))
                .or_else(|| args.get("items").filter(|v| !v.is_null()));
            let followups = string_array(source);
            if followups.is_empty() {
                Value::Object(args.clone())
            } else {
                json!({ "followups": followups })
            }
        }
        "skill" => {
            if let Some(name) = pick_value(args, &["name", "skill", "skill_name", "skillName"])
                .and_then(Value::as_str)
            {
                json!({ "name": name })
            } else {
                Value::Object(args.clone())
            }
        }
        "generate_image" => {
            let Some(prompt) =
                pick_value(args, &["prompt", "description", "text"]).and_then(Value::as_str)
            else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            out.insert("prompt".to_owned(), Value::String(prompt.to_owned()));
            if let Some(ratio) = args.get("aspect_ratio").and_then(Value::as_str) {
                out.insert("aspect_ratio".to_owned(), Value::String(ratio.to_owned()));
            }
            if let Some(url) = args.get("image_url").and_then(Value::as_str) {
                out.insert("image_url".to_owned(), Value::String(url.to_owned()));
            }
            Value::Object(out)
        }
        _ => Value::Object(args.clone()),
    }
}

pub(super) fn to_client_args(
    official_name: &str,
    args_raw: &Value,
    client_tool: Option<&Value>,
) -> Value {
    let empty = Map::new();
    let args = args_raw.as_object().unwrap_or(&empty);
    let Some(client_tool) = client_tool else {
        return Value::Object(args.clone());
    };
    let props = tool_props(Some(client_tool));
    if props.is_empty() {
        return Value::Object(args.clone());
    }
    let has = |k: &str| props.iter().any(|p| p == k);

    match official_name {
        "read_files" => {
            if has("paths") {
                return Value::Object(args.clone());
            }
            let first = args
                .get("paths")
                .and_then(Value::as_array)
                .and_then(|a| a.first());
            let (path, offset, limit) = match first {
                Some(Value::String(s)) => (s.as_str(), None, None),
                Some(Value::Object(o)) => match o.get("path").and_then(Value::as_str) {
                    Some(p) => (
                        p,
                        o.get("offset").filter(|v| v.is_number()),
                        o.get("limit").filter(|v| v.is_number()),
                    ),
                    None => return Value::Object(args.clone()),
                },
                _ => return Value::Object(args.clone()),
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["file_path", "filePath", "path", "filename", "file"],
                Value::String(path.to_owned()),
            );
            if let Some(off) = offset {
                set_client_value(
                    &mut out,
                    &props,
                    &["offset", "start_line", "startLine", "line"],
                    off.clone(),
                );
            }
            if let Some(lim) = limit {
                if has("limit") || has("num_lines") || has("numLines") {
                    set_client_value(
                        &mut out,
                        &props,
                        &["limit", "num_lines", "numLines"],
                        lim.clone(),
                    );
                } else if has("end_line") || has("endLine") {
                    let start = offset
                        .and_then(Value::as_f64)
                        .filter(|n| *n >= 1.0)
                        .unwrap_or(1.0);
                    let end = start + lim.as_f64().unwrap_or(0.0) - 1.0;
                    set_client_value(
                        &mut out,
                        &props,
                        &["end_line", "endLine"],
                        number_value_if_whole(end),
                    );
                }
            }
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "str_replace" => {
            let replacements = normalize_replacements(args.get("replacements"));
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            if replacements.is_empty() {
                return Value::Object(args.clone());
            }
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["file_path", "filePath", "path", "filename", "file"],
                Value::String(path.to_owned()),
            );
            if has("edits") && !has("old_string") && !has("oldString") && !has("oldText") {
                let item_props = nested_item_props(Some(client_tool), "edits");
                let old_key = choose_key(
                    &item_props,
                    &["oldText", "oldString", "old_string", "old_str"],
                )
                .unwrap_or("oldText");
                let new_key = choose_key(
                    &item_props,
                    &["newText", "newString", "new_string", "new_str"],
                )
                .unwrap_or("newText");
                let edits: Vec<Value> = replacements
                    .iter()
                    .map(|r| {
                        let mut item = Map::new();
                        item.insert(
                            old_key.to_owned(),
                            r.get("oldString").cloned().unwrap_or(Value::Null),
                        );
                        item.insert(
                            new_key.to_owned(),
                            r.get("newString").cloned().unwrap_or(Value::Null),
                        );
                        Value::Object(item)
                    })
                    .collect();
                out.insert("edits".to_owned(), Value::Array(edits));
                return Value::Object(out);
            }
            if has("replacements") {
                out.insert("replacements".to_owned(), Value::Array(replacements));
                return Value::Object(out);
            }
            let first = &replacements[0];
            set_client_value(
                &mut out,
                &props,
                &[
                    "old_string",
                    "oldString",
                    "oldText",
                    "old_str",
                    "search",
                    "find",
                ],
                first.get("oldString").cloned().unwrap_or(Value::Null),
            );
            set_client_value(
                &mut out,
                &props,
                &[
                    "new_string",
                    "newString",
                    "newText",
                    "new_str",
                    "replace",
                    "replacement",
                ],
                first.get("newString").cloned().unwrap_or(Value::Null),
            );
            if first.get("allowMultiple").is_some_and(js_truthy) {
                set_client_value(
                    &mut out,
                    &props,
                    &["replace_all", "replaceAll"],
                    Value::Bool(true),
                );
            }
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "write_file" => {
            let (Some(path), Some(content)) = (
                args.get("path").and_then(Value::as_str),
                args.get("content").and_then(Value::as_str),
            ) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["file_path", "filePath", "path", "filename", "file"],
                Value::String(path.to_owned()),
            );
            set_client_value(
                &mut out,
                &props,
                &["content", "contents", "text", "data"],
                Value::String(content.to_owned()),
            );
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "run_terminal_command" => {
            let Some(command) = args.get("command").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["command", "cmd", "script", "shell_command"],
                Value::String(command.to_owned()),
            );
            if let Some(cwd) = args.get("cwd").and_then(Value::as_str) {
                set_client_value(
                    &mut out,
                    &props,
                    &[
                        "cwd",
                        "workdir",
                        "workDir",
                        "working_directory",
                        "directory",
                    ],
                    Value::String(cwd.to_owned()),
                );
            }
            if let Some(timeout_seconds) = args.get("timeout_seconds").filter(|v| v.is_number()) {
                let secs = timeout_seconds.as_f64().unwrap_or(0.0);
                if has("timeout_seconds") {
                    out.insert("timeout_seconds".to_owned(), timeout_seconds.clone());
                } else if has("timeout") {
                    out.insert("timeout".to_owned(), number_value_if_whole(secs * 1000.0));
                } else if has("timeout_ms") {
                    out.insert(
                        "timeout_ms".to_owned(),
                        number_value_if_whole(secs * 1000.0),
                    );
                } else if has("timeoutMs") {
                    out.insert("timeoutMs".to_owned(), number_value_if_whole(secs * 1000.0));
                }
            }
            if args.get("process_type").and_then(Value::as_str) == Some("BACKGROUND") {
                set_client_value(
                    &mut out,
                    &props,
                    &["run_in_background", "background"],
                    Value::Bool(true),
                );
            }
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "code_search" => {
            let Some(pattern) = args.get("pattern").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["pattern", "query", "regex", "search"],
                Value::String(pattern.to_owned()),
            );
            if let Some(cwd) = args.get("cwd").and_then(Value::as_str) {
                set_client_value(
                    &mut out,
                    &props,
                    &["path", "cwd", "directory", "dir"],
                    Value::String(cwd.to_owned()),
                );
            }
            if let Some(max) = args.get("maxResults").filter(|v| v.is_number()) {
                set_client_value(
                    &mut out,
                    &props,
                    &["limit", "max_results", "maxResults"],
                    max.clone(),
                );
            }
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "glob" => {
            let Some(pattern) = args.get("pattern").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["pattern", "glob", "query", "file_pattern"],
                Value::String(pattern.to_owned()),
            );
            if let Some(cwd) = args.get("cwd").and_then(Value::as_str) {
                set_client_value(
                    &mut out,
                    &props,
                    &["path", "cwd", "directory", "dir"],
                    Value::String(cwd.to_owned()),
                );
            }
            if let Some(max) = args.get("max_results").filter(|v| v.is_number()) {
                set_client_value(
                    &mut out,
                    &props,
                    &["limit", "max_results", "maxResults"],
                    max.clone(),
                );
            }
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "list_directory" => {
            let mut out = Map::new();
            let path = args.get("path").and_then(Value::as_str).unwrap_or(".");
            set_client_value(
                &mut out,
                &props,
                &["path", "dir", "directory", "file_path"],
                Value::String(path.to_owned()),
            );
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "write_todos" => {
            let Some(todos) = args.get("todos").and_then(Value::as_array) else {
                return Value::Object(args.clone());
            };
            if todos.is_empty() {
                return Value::Object(args.clone());
            }
            let list_key = if has("todos") {
                "todos"
            } else if has("tasks") {
                "tasks"
            } else if has("plan") {
                "plan"
            } else {
                return Value::Object(args.clone());
            };
            let item_props = nested_item_props(Some(client_tool), list_key);
            let ih = |k: &str| item_props.iter().any(|p| p == k);
            let mut out = Map::new();
            if has("action") {
                out.insert("action".to_owned(), Value::String("create".to_owned()));
            }
            let items: Vec<Value> = todos
                .iter()
                .map(|todo| {
                    let task = todo.get("task").map(js_string).unwrap_or_default();
                    let completed = todo.get("completed").is_some_and(js_truthy);
                    if ih("content") {
                        json!({
                            "content": task,
                            "status": if completed { "completed" } else { "pending" }
                        })
                    } else if ih("subject") {
                        let mut m = Map::new();
                        m.insert("subject".to_owned(), Value::String(task));
                        if ih("status") {
                            m.insert(
                                "status".to_owned(),
                                Value::String(
                                    if completed { "completed" } else { "pending" }.to_owned(),
                                ),
                            );
                        }
                        Value::Object(m)
                    } else if ih("title") {
                        json!({ "title": task, "completed": completed })
                    } else {
                        json!({ "task": task, "completed": completed })
                    }
                })
                .collect();
            out.insert(list_key.to_owned(), Value::Array(items));
            Value::Object(out)
        }
        "web_search" => {
            let Some(query) = args.get("query").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["query", "q", "search"],
                Value::String(query.to_owned()),
            );
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "read_url" => {
            let Some(url) = args.get("url").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["url", "uri", "link", "href"],
                Value::String(url.to_owned()),
            );
            if let Some(objective) = args.get("objective").and_then(Value::as_str) {
                set_client_value(
                    &mut out,
                    &props,
                    &["prompt", "objective", "question", "instruction"],
                    Value::String(objective.to_owned()),
                );
            }
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "ask_user" => {
            let Some(raw_questions) = args.get("questions").and_then(Value::as_array) else {
                return Value::Object(args.clone());
            };
            let questions: Vec<Value> = raw_questions
                .iter()
                .map(|q| {
                    let mut m = Map::new();
                    if let Some(text) = q.get("question") {
                        m.insert("question".to_owned(), text.clone());
                    }
                    if let Some(header) = q.get("header") {
                        m.insert("header".to_owned(), header.clone());
                    }
                    if let Some(options) = q.get("options").and_then(Value::as_array) {
                        let mapped: Vec<Value> = options
                            .iter()
                            .map(|o| {
                                let mut om = Map::new();
                                if let Some(label) = o.get("label") {
                                    om.insert("label".to_owned(), label.clone());
                                }
                                if let Some(desc) = o.get("description") {
                                    om.insert("description".to_owned(), desc.clone());
                                }
                                Value::Object(om)
                            })
                            .collect();
                        m.insert("options".to_owned(), Value::Array(mapped));
                    }
                    if let Some(multi) = q.get("multiSelect") {
                        m.insert("multiSelect".to_owned(), multi.clone());
                    }
                    Value::Object(m)
                })
                .collect();
            let mut out = Map::new();
            set_client_value(&mut out, &props, &["questions"], Value::Array(questions));
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "suggest_followups" => {
            let followups = string_array(args.get("followups"));
            if followups.is_empty() {
                return Value::Object(args.clone());
            }
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["followups", "suggestions", "items"],
                Value::Array(followups),
            );
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "skill" => {
            let Some(name) = args.get("name").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["name", "skill", "skill_name", "skillName"],
                Value::String(name.to_owned()),
            );
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        "generate_image" => {
            let Some(prompt) = args.get("prompt").and_then(Value::as_str) else {
                return Value::Object(args.clone());
            };
            let mut out = Map::new();
            set_client_value(
                &mut out,
                &props,
                &["prompt", "description", "text"],
                Value::String(prompt.to_owned()),
            );
            if out.is_empty() {
                Value::Object(args.clone())
            } else {
                Value::Object(out)
            }
        }
        _ => Value::Object(args.clone()),
    }
}
