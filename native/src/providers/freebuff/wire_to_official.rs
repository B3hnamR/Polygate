//! Freebuff wire tool-argument conversion from client shapes to official shapes.
use super::wire_args::{
    js_round_to_value, js_string, js_truthy, normalize_replacements, number_value_if_whole,
    pick_value, string_array, truncate_utf16,
};
use serde_json::{Map, Value, json};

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
