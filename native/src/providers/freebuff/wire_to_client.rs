//! Freebuff wire tool-argument conversion from official shapes to client shapes.
use super::wire_args::{
    choose_key, js_string, js_truthy, nested_item_props, normalize_replacements,
    number_value_if_whole, set_client_value, string_array, tool_props,
};
use serde_json::{Map, Value, json};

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
