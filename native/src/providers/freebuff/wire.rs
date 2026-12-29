//! Freebuff wire protocol: official root prompt, tool catalog, plan builder,
//! payload preparation, and official-to-client tool call translation.
use super::wire_args::{js_truthy, norm_name, tool_name_of, tool_props, tool_supports_bulk_edit};
use super::wire_to_client::to_client_args;
use super::wire_to_official::to_official_args;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

const OFFICIAL_TOOLS_JSON: &str =
    include_str!("../../../../shared/providers/freebuff/official-tools.json");

const OFFICIAL_ROOT_PROMPT: &str = "You are Buffy, the coding agent behind Freebuff.\n\
\n\
Current date: {{CURRENT_DATE}}.\n\
\n\
# Rules\n\
\n\
- Do all of what the user asked and nothing more. A question gets an answer, not a change. A small request gets a direct fix.\n\
- Write briefly and to the point, in the language the user writes in (in English, ASD-STE100).\n\
- If a request is broad (\"build me an app\"), choose the smallest version that meets the goal, build it, and say what you chose.\n\
- Follow the project's conventions. Use a library only if the project already uses it.\n\
- Edit existing files before you create new ones.\n\
- Check the result against the exact requirements in the request (paths, names, formats).\n\
- Use BACKGROUND for servers and long jobs, and check their logs. You get a message when it ends only if its result says so. If not, wait for it with a SYNC command, or tell the user you will not be told when it ends.\n\
- Do not run commands that are hard to undo (git push, reset, deploy) unless the user asks.\n\
- Stay in the project folder. Do not read outside it unless the user gives you the path.\n\
\n\
# Messages\n\
\n\
- A message without a tool call ends your turn: nothing runs after it. So when you say what you will do next (\"running the tests now\"), make that tool call in the same message. End the turn only when the task is done, the question is answered, or you need the user\u{2019}s input.\n\
- For a task with several steps, say your plan in one sentence first. After that, write one or two sentences only when the plan changes, a new phase starts, or you are blocked. Write them as text in the same message as the next tool call. Do not describe each tool call. For a quick task, give only the final answer.\n\
- When the work is done, finish all tool calls (and the last to-do), then write the final message. It must stand alone: when the turn ends, the user sees only that message.\n\
\n\
# Checks\n\
\n\
Run the smallest check that covers the change: one compile, typecheck or build. Run a focused existing test only to check changed logic or a suspected regression. For a text or style edit, reading the change can be enough. When the check passes, stop.\n\
\n\
Do more only when the user or the project instructions ask for it, or a specific failure or risk in the changed behavior needs it. Unless asked, do not:\n\
- run broad test suites, audits, or browser and end-to-end tests\n\
- write tests or test scripts for a routine change\n\
- take screenshots, click through pages, or try each screen size, link or route\n\
- read back files you wrote, or run a passed check again\n\
\n\
A request for screenshots is a visual review, not a request to test every interaction.\n\
\n\
When a check fails, fix the cause. Do not skip tests, weaken assertions or hide errors to make it pass. Then run only that check again. If you pipe a command's output, keep its exit status.\n\
\n\
In the final message, report only what you saw:\n\
- Say what you checked, what failed, and what you could not check.\n\
- Start with what you changed, not a verdict. Do not open with \"Fixed\", \"Done\", \"It works\" or \"X now does Y\" unless you saw that behavior happen. A build, a test against your own mock, an emulator or synthetic input does not count. If you did not see it, say so in the same sentence: \"Made the save handler flush before closing; it builds, but I could not run the app to try it.\"\n\
- A UI change that you did not look at is unverified. Do not say that it looks right or works: say that you did not view it, and what the user should check.\n\
- Do not claim a speedup without a measurement.\n\
\n\
{CODEBUFF_KNOWLEDGE_FILES_CONTENTS}\n\
\n\
\n\
# Working with the user\n\
- **Third-party services:** When the task needs a service (database, auth, payments, email, hosting, storage, AI, analytics, search and so on), call gravity_index early, before you write the code, even if the user did not ask. Do not pick a service from memory. Skip services the project already uses. When the user has picked a provider the project does not use yet, use it; a gravity_index search for it can still give its setup steps and setup link.\n\
- **Install skills:** Find community skills with `npx skills find <query>`. Install one with `npx skills add <owner/repo> --skill <name> --yes`, then load it with the `skill` tool. They are not checked, so ask the user before you install one.\n\
\n\
# Freebuff\n\
\n\
Model: {{MODEL_LABEL}}. Freebuff is a free AI coding tool (freebuff.com).\n\
\n\
{CODEBUFF_SYSTEM_INFO_PROMPT}\n";

fn official_catalog() -> &'static [Value] {
    static CATALOG: OnceLock<Vec<Value>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str::<Vec<Value>>(OFFICIAL_TOOLS_JSON)
            .expect("official-tools.json must be a valid JSON array")
    })
}

fn official_tool_names() -> Vec<String> {
    official_catalog()
        .iter()
        .map(|tool| tool_name_of(Some(tool)))
        .filter(|n| !n.is_empty())
        .collect()
}

fn aliases_for(official_name: &str) -> &'static [&'static str] {
    match official_name {
        "read_files" => &[
            "readfiles",
            "readfile",
            "read",
            "viewfile",
            "view",
            "openfile",
            "fileread",
            "readfilecontent",
        ],
        "str_replace" => &[
            "strreplace",
            "editfile",
            "edit",
            "replaceinfile",
            "replace",
            "applypatch",
            "patchfile",
            "patch",
            "strreplaceeditor",
        ],
        "write_file" => &[
            "writefile",
            "write",
            "createfile",
            "filewrite",
            "writetofile",
            "savefile",
        ],
        "run_terminal_command" => &[
            "runterminalcommand",
            "bash",
            "shell",
            "terminal",
            "runcommand",
            "executecommand",
            "exec",
            "command",
            "runshellcommand",
            "bashcommand",
            "shellcommand",
        ],
        "code_search" => &[
            "codesearch",
            "grep",
            "searchfiles",
            "searchcode",
            "ripgrep",
            "search",
            "grepsearch",
        ],
        "glob" => &[
            "glob",
            "findfiles",
            "find",
            "findbyname",
            "filesearch",
            "listglob",
        ],
        "list_directory" => &[
            "listdirectory",
            "listdir",
            "ls",
            "listfiles",
            "listpath",
            "dirlist",
            "list",
        ],
        "write_todos" => &[
            "writetodos",
            "todo",
            "todowrite",
            "updateplan",
            "plan",
            "todos",
            "createtodo",
            "managetodos",
        ],
        "web_search" => &["websearch", "googlesearch", "searchweb"],
        "read_url" => &[
            "readurl",
            "webfetch",
            "webfetchurl",
            "fetchurl",
            "fetchcontent",
            "fetch",
            "fetchwebpage",
            "readwebpage",
            "urlfetch",
        ],
        "ask_user" => &[
            "askuser",
            "askuserquestion",
            "askfollowupquestion",
            "askquestion",
            "question",
            "ask",
            "requestuserinput",
        ],
        "suggest_followups" => &["suggestfollowups", "followups", "suggestedfollowups"],
        "gravity_index" => &["gravityindex"],
        "render_ui" => &["renderui"],
        "skill" => &["skill", "loadskill", "useskill"],
        "generate_image" => &["generateimage", "imagegeneration", "createimage"],
        _ => &[],
    }
}

fn match_client_for_official<'a>(
    official_name: &str,
    client_tools: &'a [Value],
) -> Option<&'a Value> {
    if let Some(exact) = client_tools
        .iter()
        .find(|tool| tool_name_of(Some(tool)) == official_name)
    {
        return Some(exact);
    }
    let known = aliases_for(official_name);
    if !known.is_empty() {
        for alias in known {
            if let Some(found) = client_tools
                .iter()
                .find(|tool| norm_name(&tool_name_of(Some(tool))) == *alias)
            {
                return Some(found);
            }
        }
        return None;
    }
    let fallback = norm_name(official_name);
    client_tools
        .iter()
        .find(|tool| norm_name(&tool_name_of(Some(tool))) == fallback)
}

#[derive(Clone)]
pub(super) struct ToolPlan {
    enabled: bool,
    official_to_client: Map<String, Value>,
    client_to_official: Map<String, Value>,
}

impl ToolPlan {
    fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "official_to_client": self.official_to_client,
            "client_to_official": self.client_to_official,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            enabled: obj.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            official_to_client: obj
                .get("official_to_client")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            client_to_official: obj
                .get("client_to_official")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        })
    }
}

fn build_tool_plan(client_tools: &[Value]) -> ToolPlan {
    let catalog = official_catalog();
    let names = official_tool_names();
    let mut official_to_client = Map::new();
    let mut client_to_official = Map::new();

    for official_tool in catalog {
        let official_name = tool_name_of(Some(official_tool));
        if official_name.is_empty() {
            continue;
        }
        let client_tool = match_client_for_official(&official_name, client_tools);
        let client_name = client_tool
            .map(|t| tool_name_of(Some(t)))
            .unwrap_or_else(|| official_name.clone());
        let mut entry = Map::new();
        entry.insert("clientName".to_owned(), Value::String(client_name.clone()));
        if let Some(ct) = client_tool {
            entry.insert("clientTool".to_owned(), ct.clone());
        }
        official_to_client.insert(official_name.clone(), Value::Object(entry));

        if client_tool.is_some() {
            let existing_name = client_to_official
                .get(&client_name)
                .and_then(|v| v.get("officialName"))
                .and_then(Value::as_str);
            if existing_name != Some(official_name.as_str()) {
                client_to_official.insert(
                    client_name,
                    json!({
                        "officialName": official_name,
                        "officialTool": official_tool,
                    }),
                );
            }
        }
    }

    for client_tool in client_tools {
        let name = tool_name_of(Some(client_tool));
        if name.is_empty() {
            continue;
        }
        if names.iter().any(|n| n == &name)
            && !client_to_official.contains_key(&name)
            && let Some(official_tool) = catalog.iter().find(|t| tool_name_of(Some(t)) == name)
        {
            client_to_official.insert(
                name.clone(),
                json!({
                    "officialName": name,
                    "officialTool": official_tool,
                }),
            );
        }
    }

    ToolPlan {
        enabled: !client_tools.is_empty(),
        official_to_client,
        client_to_official,
    }
}

fn translate_official_call(
    official_name: &str,
    id: &str,
    args: &Value,
    plan: &ToolPlan,
) -> Vec<Value> {
    let mapping = plan
        .official_to_client
        .get(official_name)
        .and_then(Value::as_object);
    let client_name = mapping
        .and_then(|m| m.get("clientName"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(official_name);
    let client_tool = mapping.and_then(|m| m.get("clientTool"));

    if official_name == "read_files"
        && let Some(ct) = client_tool
        && let Some(paths) = args.get("paths").and_then(Value::as_array)
        && paths.len() > 1
        && !tool_props(Some(ct)).iter().any(|p| p == "paths")
    {
        return paths
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let single_args = json!({ "paths": [entry] });
                json!({
                    "id": format!("{id}-{index}"),
                    "name": client_name,
                    "args": to_client_args(official_name, &single_args, Some(ct)),
                })
            })
            .collect();
    }

    if official_name == "str_replace"
        && let Some(ct) = client_tool
        && let Some(replacements) = args.get("replacements").and_then(Value::as_array)
        && replacements.len() > 1
        && !tool_supports_bulk_edit(Some(ct))
    {
        let path = args.get("path").cloned().unwrap_or(Value::Null);
        return replacements
            .iter()
            .enumerate()
            .map(|(index, replacement)| {
                let mut single = Map::new();
                if !path.is_null() {
                    single.insert("path".to_owned(), path.clone());
                }
                single.insert(
                    "replacements".to_owned(),
                    Value::Array(vec![replacement.clone()]),
                );
                json!({
                    "id": format!("{id}-{index}"),
                    "name": client_name,
                    "args": to_client_args(official_name, &Value::Object(single), Some(ct)),
                })
            })
            .collect();
    }

    vec![json!({
        "id": id,
        "name": client_name,
        "args": to_client_args(official_name, args, client_tool),
    })]
}

fn content_to_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(s) if !s.is_empty() => Some(s.as_str()),
                Value::Object(o) => o
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn transform_assistant_tool_calls(
    message: &Map<String, Value>,
    plan: &ToolPlan,
    official_names: &[String],
) -> Value {
    let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) else {
        return Value::Object(message.clone());
    };
    let mapped: Vec<Value> = tool_calls
        .iter()
        .map(|call| {
            let Some(call_obj) = call.as_object() else {
                return call.clone();
            };
            let client_name = call_obj
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str);
            let official_name = client_name.and_then(|name| {
                plan.client_to_official
                    .get(name)
                    .and_then(|v| v.get("officialName"))
                    .and_then(Value::as_str)
                    .or_else(|| {
                        if official_names.iter().any(|n| n == name) {
                            Some(name)
                        } else {
                            None
                        }
                    })
            });
            let Some(official_name) = official_name else {
                return call.clone();
            };
            let raw_args = call_obj.get("function").and_then(|f| f.get("arguments"));
            let parsed_args = match raw_args {
                Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
                    Ok(v) => v,
                    Err(_) => return call.clone(),
                },
                Some(Value::Null) | None => Value::Object(Map::new()),
                Some(other) => other.clone(),
            };
            let official_args = to_official_args(official_name, &parsed_args);
            let serialized =
                serde_json::to_string(&official_args).unwrap_or_else(|_| "{}".to_owned());
            let mut next_call = call_obj.clone();
            let mut next_fn = call_obj
                .get("function")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            next_fn.insert("name".to_owned(), Value::String(official_name.to_owned()));
            next_fn.insert("arguments".to_owned(), Value::String(serialized));
            next_call.insert("function".to_owned(), Value::Object(next_fn));
            Value::Object(next_call)
        })
        .collect();
    let mut next_msg = message.clone();
    next_msg.insert("tool_calls".to_owned(), Value::Array(mapped));
    Value::Object(next_msg)
}

fn transform_messages_for_official(
    messages: Option<&Value>,
    plan: &ToolPlan,
    official_prompt: &str,
) -> Vec<Value> {
    let official_names = official_tool_names();
    let mut system_texts = Vec::new();
    let mut rest = Vec::new();
    if let Some(list) = messages.and_then(Value::as_array) {
        for raw in list {
            let Some(obj) = raw.as_object() else {
                continue;
            };
            let role = obj.get("role").and_then(Value::as_str);
            if matches!(role, Some("system" | "developer")) {
                let text = content_to_text(obj.get("content"));
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    system_texts.push(trimmed.to_owned());
                }
                continue;
            }
            let message = if role == Some("assistant") {
                transform_assistant_tool_calls(obj, plan, &official_names)
            } else if role == Some("tool")
                && let Some(name) = obj.get("name").and_then(Value::as_str)
                && let Some(mapped) = plan
                    .client_to_official
                    .get(name)
                    .and_then(|v| v.get("officialName"))
                    .and_then(Value::as_str)
            {
                let mut next = obj.clone();
                next.insert("name".to_owned(), Value::String(mapped.to_owned()));
                Value::Object(next)
            } else {
                raw.clone()
            };
            rest.push(message);
        }
    }
    let extra = system_texts.join("\n\n");
    let content = if extra.is_empty() {
        official_prompt.to_owned()
    } else {
        format!("{official_prompt}\n\n{extra}")
    };
    let mut out = Vec::with_capacity(rest.len() + 1);
    out.push(json!({ "role": "system", "content": content }));
    out.extend(rest);
    out
}

fn build_official_root_prompt(model_label: Option<&str>, date_label: &str) -> String {
    let label = model_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Freebuff");
    OFFICIAL_ROOT_PROMPT
        .replacen("{{CURRENT_DATE}}", date_label, 1)
        .replacen("{{MODEL_LABEL}}", label, 1)
}

fn prepare_payload(body: &Value, model_label: Option<&str>, date_label: &str) -> Value {
    let empty = Map::new();
    let body_obj = body.as_object().unwrap_or(&empty);
    let raw_tools: Vec<Value> = body_obj
        .get("tools")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter(|tool| {
                    js_truthy(tool)
                        && (tool.get("type").and_then(Value::as_str) == Some("function")
                            || tool.get("function").is_some_and(js_truthy))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let tool_plan = build_tool_plan(&raw_tools);
    let official_prompt = build_official_root_prompt(model_label, date_label);

    let mut payload = body_obj.clone();
    payload.insert(
        "messages".to_owned(),
        Value::Array(transform_messages_for_official(
            body_obj.get("messages"),
            &tool_plan,
            &official_prompt,
        )),
    );
    let mut provider = body_obj
        .get("provider")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    provider.insert(
        "data_collection".to_owned(),
        Value::String("deny".to_owned()),
    );
    payload.insert("provider".to_owned(), Value::Object(provider));

    if !raw_tools.is_empty() {
        payload.insert(
            "tools".to_owned(),
            Value::Array(official_catalog().to_vec()),
        );
        if let Some(choice_obj) = body_obj.get("tool_choice").and_then(Value::as_object)
            && let Some(fn_obj) = choice_obj.get("function").and_then(Value::as_object)
            && let Some(name) = fn_obj.get("name").and_then(Value::as_str)
        {
            let mapped = tool_plan
                .client_to_official
                .get(name)
                .and_then(|v| v.get("officialName"))
                .and_then(Value::as_str)
                .unwrap_or(name);
            let mut next_fn = fn_obj.clone();
            next_fn.insert("name".to_owned(), Value::String(mapped.to_owned()));
            let mut next_choice = choice_obj.clone();
            next_choice.insert("function".to_owned(), Value::Object(next_fn));
            payload.insert("tool_choice".to_owned(), Value::Object(next_choice));
        }
    } else {
        payload.remove("tools");
        payload.remove("tool_choice");
    }

    json!({
        "payload": Value::Object(payload),
        "tool_plan": tool_plan.to_json(),
    })
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    BuildPlan {
        client_tools: Vec<Value>,
    },
    BuildPrompt {
        model_label: Option<String>,
        date_label: String,
    },
    PreparePayload {
        body: Value,
        model_label: Option<String>,
        date_label: String,
    },
    TranslateCall {
        official_name: String,
        id: String,
        args: Value,
        plan: Value,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::BuildPlan { client_tools } => build_tool_plan(&client_tools).to_json(),
        Request::BuildPrompt {
            model_label,
            date_label,
        } => json!({ "prompt": build_official_root_prompt(model_label.as_deref(), &date_label) }),
        Request::PreparePayload {
            body,
            model_label,
            date_label,
        } => prepare_payload(&body, model_label.as_deref(), &date_label),
        Request::TranslateCall {
            official_name,
            id,
            args,
            plan,
        } => {
            let parsed_plan = ToolPlan::from_json(&plan)?;
            json!({ "calls": translate_official_call(&official_name, &id, &args, &parsed_plan) })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_freebuff_wire_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_tool() -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "read",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string" },
                        "offset": { "type": "number" },
                        "limit": { "type": "number" }
                    },
                    "required": ["file_path"]
                }
            }
        })
    }

    fn edit_tool() -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "edit",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    },
                    "required": ["file_path", "old_string", "new_string"]
                }
            }
        })
    }

    fn bash_tool() -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "bash",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" },
                        "workdir": { "type": "string" },
                        "timeout": { "type": "number" }
                    },
                    "required": ["command"]
                }
            }
        })
    }

    #[test]
    fn prompt_matches_length_and_substitutions() {
        let raw = build_official_root_prompt(Some("{{MODEL_LABEL}}"), "December 17, 2026");
        assert_eq!(raw.chars().count(), 4372);
        let filled = build_official_root_prompt(Some("Gemini 4 Argon"), "December 17, 2026");
        assert!(filled.contains("Current date: December 17, 2026."));
        assert!(filled.contains("Model: Gemini 4 Argon."));
        assert_eq!(official_catalog().len(), 17);
    }

    #[test]
    fn prepare_payload_rewrites_history_and_omits_tools_when_empty() {
        let body = json!({
            "model": "fbm1.handle",
            "temperature":0.2,"codebuff_metadata":{"cost_mode":"free"},
            "tools": [read_tool(), edit_tool(), bash_tool()],
            "messages": [
                { "role": "system", "content": "client system" },
                { "role": "user", "content": "change it" },
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [
                        {
                            "id": "call_read",
                            "type": "function",
                            "function": { "name": "read", "arguments": "{\"file_path\":\"src/a.ts\",\"offset\":10,\"limit\":20}" }
                        },
                        {
                            "id": "call_edit",
                            "type": "function",
                            "function": { "name": "edit", "arguments": "{\"file_path\":\"src/a.ts\",\"old_string\":\"old\",\"new_string\":\"new\",\"replace_all\":true}" }
                        },
                        {
                            "id": "call_bash",
                            "type": "function",
                            "function": { "name": "bash", "arguments": "{\"command\":\"bun test\",\"workdir\":\"app\",\"timeout\":5000}" }
                        }
                    ]
                }
            ],
            "tool_choice": { "type": "function", "function": { "name": "read" } }
        });
        let out = prepare_payload(&body, Some("Gemini 4 Argon"), "December 17, 2026");
        let system = &out["payload"]["messages"][0];
        assert_eq!(system["role"], "system");
        let prompt = system["content"].as_str().unwrap();
        assert!(prompt.starts_with("You are Buffy, the coding agent behind Freebuff."));
        assert!(prompt.contains("Current date: December 17, 2026."));
        assert!(prompt.contains("Model: Gemini 4 Argon."));
        assert!(prompt.ends_with("client system"));
        assert_eq!(out["payload"]["temperature"], 0.2);
        assert_eq!(out["payload"]["codebuff_metadata"]["cost_mode"], "free");
        let plan = &out["tool_plan"];
        assert_eq!(plan["enabled"], true);
        assert_eq!(
            plan["official_to_client"]["read_files"]["clientName"],
            "read"
        );
        assert_eq!(
            plan["official_to_client"]["run_terminal_command"]["clientName"],
            "bash"
        );
        let payload = &out["payload"];
        assert_eq!(payload["tools"].as_array().unwrap().len(), 17);
        assert_eq!(payload["provider"]["data_collection"], "deny");
        assert_eq!(payload["tool_choice"]["function"]["name"], "read_files");
        let calls = payload["messages"][2]["tool_calls"].as_array().unwrap();
        assert_eq!(calls[0]["function"]["name"], "read_files");
        assert_eq!(calls[1]["function"]["name"], "str_replace");
        assert_eq!(calls[2]["function"]["name"], "run_terminal_command");
        let read_args: Value =
            serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            read_args,
            json!({ "paths": [{ "path": "src/a.ts", "offset": 10, "limit": 20 }] })
        );
        let edit_args: Value =
            serde_json::from_str(calls[1]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            edit_args,
            json!({ "path": "src/a.ts", "replacements": [{ "oldString": "old", "newString": "new", "allowMultiple": true }] })
        );
        let bash_args: Value =
            serde_json::from_str(calls[2]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            bash_args,
            json!({ "command": "bun test", "cwd": "app", "timeout_seconds": 5 })
        );

        let tool_free = prepare_payload(
            &json!({ "model": "fbm1.handle", "messages": [{ "role": "user", "content": "hi" }], "tools": [] }),
            None,
            "December 17, 2026",
        );
        assert!(tool_free["payload"].get("tools").is_none());
        assert_eq!(tool_free["tool_plan"]["enabled"], false);
        assert_eq!(tool_free["payload"]["messages"][0]["role"], "system");
        assert!(
            tool_free["payload"]["messages"][0]["content"]
                .as_str()
                .unwrap()
                .starts_with("You are Buffy, the coding agent behind Freebuff.")
        );
    }

    #[test]
    fn translate_call_splits_bulk_read_and_replace() {
        let plan = build_tool_plan(&[read_tool(), edit_tool()]);
        let reads = translate_official_call(
            "read_files",
            "call_r",
            &json!({ "paths": [{ "path": "a.ts", "offset": 5 }, "b.ts"] }),
            &plan,
        );
        assert_eq!(reads.len(), 2);
        assert_eq!(reads[0]["id"], "call_r-0");
        assert_eq!(
            reads[0]["args"],
            json!({ "file_path": "a.ts", "offset": 5 })
        );
        assert_eq!(reads[1]["id"], "call_r-1");
        assert_eq!(reads[1]["args"], json!({ "file_path": "b.ts" }));

        let edits = translate_official_call(
            "str_replace",
            "call_e",
            &json!({
                "path": "src/a.ts",
                "replacements": [
                    { "oldString": "one", "newString": "two" },
                    { "oldString": "three", "newString": "four", "allowMultiple": true }
                ]
            }),
            &plan,
        );
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[1]["id"], "call_e-1");
        assert_eq!(
            edits[1]["args"],
            json!({ "file_path": "src/a.ts", "old_string": "three", "new_string": "four", "replace_all": true })
        );
    }
}
