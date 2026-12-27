import OFFICIAL_TOOLS from '../../../shared/providers/freebuff/official-tools.json';
import type { ProviderBridge } from '../native-transform';
import {
  buildOfficialPromptNative,
  buildToolPlanNative,
  prepareWirePayloadNative,
  translateOfficialCallNative,
  type NativeToolPlanJson,
} from './wire-policy';

export type OpenAiFunctionTool = {
  type?: string;
  function?: {
    name?: string;
    description?: string;
    parameters?: any;
  };
};

export type ToolTranslationPlan = {
  enabled: boolean;
  officialToClient: Map<string, { clientName: string; clientTool?: OpenAiFunctionTool }>;
  clientToOfficial: Map<string, { officialName: string; officialTool: OpenAiFunctionTool }>;
};

type ClientToolCall = { id: string; name: string; args: Record<string, any> };

const OFFICIAL_ROOT_PROMPT = `You are Buffy, the coding agent behind Freebuff.

Current date: {{CURRENT_DATE}}.

# Rules

- Do all of what the user asked and nothing more. A question gets an answer, not a change. A small request gets a direct fix.
- Write briefly and to the point, in the language the user writes in (in English, ASD-STE100).
- If a request is broad ("build me an app"), choose the smallest version that meets the goal, build it, and say what you chose.
- Follow the project's conventions. Use a library only if the project already uses it.
- Edit existing files before you create new ones.
- Check the result against the exact requirements in the request (paths, names, formats).
- Use BACKGROUND for servers and long jobs, and check their logs. You get a message when it ends only if its result says so. If not, wait for it with a SYNC command, or tell the user you will not be told when it ends.
- Do not run commands that are hard to undo (git push, reset, deploy) unless the user asks.
- Stay in the project folder. Do not read outside it unless the user gives you the path.

# Messages

- A message without a tool call ends your turn: nothing runs after it. So when you say what you will do next ("running the tests now"), make that tool call in the same message. End the turn only when the task is done, the question is answered, or you need the user’s input.
- For a task with several steps, say your plan in one sentence first. After that, write one or two sentences only when the plan changes, a new phase starts, or you are blocked. Write them as text in the same message as the next tool call. Do not describe each tool call. For a quick task, give only the final answer.
- When the work is done, finish all tool calls (and the last to-do), then write the final message. It must stand alone: when the turn ends, the user sees only that message.

# Checks

Run the smallest check that covers the change: one compile, typecheck or build. Run a focused existing test only to check changed logic or a suspected regression. For a text or style edit, reading the change can be enough. When the check passes, stop.

Do more only when the user or the project instructions ask for it, or a specific failure or risk in the changed behavior needs it. Unless asked, do not:
- run broad test suites, audits, or browser and end-to-end tests
- write tests or test scripts for a routine change
- take screenshots, click through pages, or try each screen size, link or route
- read back files you wrote, or run a passed check again

A request for screenshots is a visual review, not a request to test every interaction.

When a check fails, fix the cause. Do not skip tests, weaken assertions or hide errors to make it pass. Then run only that check again. If you pipe a command's output, keep its exit status.

In the final message, report only what you saw:
- Say what you checked, what failed, and what you could not check.
- Start with what you changed, not a verdict. Do not open with "Fixed", "Done", "It works" or "X now does Y" unless you saw that behavior happen. A build, a test against your own mock, an emulator or synthetic input does not count. If you did not see it, say so in the same sentence: "Made the save handler flush before closing; it builds, but I could not run the app to try it."
- A UI change that you did not look at is unverified. Do not say that it looks right or works: say that you did not view it, and what the user should check.
- Do not claim a speedup without a measurement.

{CODEBUFF_KNOWLEDGE_FILES_CONTENTS}


# Working with the user
- **Third-party services:** When the task needs a service (database, auth, payments, email, hosting, storage, AI, analytics, search and so on), call gravity_index early, before you write the code, even if the user did not ask. Do not pick a service from memory. Skip services the project already uses. When the user has picked a provider the project does not use yet, use it; a gravity_index search for it can still give its setup steps and setup link.
- **Install skills:** Find community skills with \`npx skills find <query>\`. Install one with \`npx skills add <owner/repo> --skill <name> --yes\`, then load it with the \`skill\` tool. They are not checked, so ask the user before you install one.

# Freebuff

Model: {{MODEL_LABEL}}. Freebuff is a free AI coding tool (freebuff.com).

{CODEBUFF_SYSTEM_INFO_PROMPT}
`;

export const OFFICIAL_ROOT_TOOL_CATALOG = OFFICIAL_TOOLS as OpenAiFunctionTool[];

const OFFICIAL_TOOL_NAMES = new Set(
  OFFICIAL_ROOT_TOOL_CATALOG
    .map(tool => String(tool?.function?.name || ''))
    .filter(Boolean),
);

const OFFICIAL_TO_CLIENT_ALIASES: Record<string, string[]> = {
  read_files: ['readfiles', 'readfile', 'read', 'viewfile', 'view', 'openfile', 'fileread', 'readfilecontent'],
  str_replace: ['strreplace', 'editfile', 'edit', 'replaceinfile', 'replace', 'applypatch', 'patchfile', 'patch', 'strreplaceeditor'],
  write_file: ['writefile', 'write', 'createfile', 'filewrite', 'writetofile', 'savefile'],
  run_terminal_command: ['runterminalcommand', 'bash', 'shell', 'terminal', 'runcommand', 'executecommand', 'exec', 'command', 'runshellcommand', 'bashcommand', 'shellcommand'],
  code_search: ['codesearch', 'grep', 'searchfiles', 'searchcode', 'ripgrep', 'search', 'grepsearch'],
  glob: ['glob', 'findfiles', 'find', 'findbyname', 'filesearch', 'listglob'],
  list_directory: ['listdirectory', 'listdir', 'ls', 'listfiles', 'listpath', 'dirlist', 'list'],
  write_todos: ['writetodos', 'todo', 'todowrite', 'todowrite', 'updateplan', 'plan', 'todos', 'createtodo', 'managetodos'],
  web_search: ['websearch', 'websearch', 'googlesearch', 'searchweb'],
  read_url: ['readurl', 'webfetch', 'webfetchurl', 'fetchurl', 'fetchcontent', 'fetch', 'fetchwebpage', 'readwebpage', 'urlfetch'],
  ask_user: ['askuser', 'askuserquestion', 'askfollowupquestion', 'askquestion', 'question', 'ask', 'requestuserinput'],
  suggest_followups: ['suggestfollowups', 'followups', 'suggestedfollowups'],
  gravity_index: ['gravityindex'],
  render_ui: ['renderui'],
  skill: ['skill', 'loadskill', 'useskill'],
  generate_image: ['generateimage', 'imagegeneration', 'createimage'],
};

function normName(name: unknown): string {
  return String(name || '').toLowerCase().replace(/[^a-z0-9]/g, '');
}

function isRecord(value: unknown): value is Record<string, any> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function toolNameOf(tool: OpenAiFunctionTool | undefined): string {
  return String(tool?.function?.name || '');
}

function toolProps(tool: OpenAiFunctionTool | undefined): Set<string> {
  const props = tool?.function?.parameters?.properties;
  if (!isRecord(props)) return new Set();
  return new Set(Object.keys(props));
}

function nestedItemProps(tool: OpenAiFunctionTool | undefined, arrayKey: string): Set<string> {
  const props = tool?.function?.parameters?.properties;
  const items = isRecord(props) && isRecord(props[arrayKey]) ? props[arrayKey].items : undefined;
  if (!isRecord(items) || !isRecord(items.properties)) return new Set();
  return new Set(Object.keys(items.properties));
}

function pickValue(obj: Record<string, any>, keys: string[]): any {
  if (!isRecord(obj)) return undefined;
  for (const key of keys) {
    if (obj[key] !== undefined && obj[key] !== null) return obj[key];
  }
  return undefined;
}

function chooseKey(props: Set<string>, candidates: string[]): string | undefined {
  if (props.size === 0) return candidates[0];
  return candidates.find(key => props.has(key));
}

function setClientValue(out: Record<string, any>, props: Set<string>, candidates: string[], value: any): void {
  if (value === undefined || value === null) return;
  const key = chooseKey(props, candidates);
  if (key) out[key] = value;
}

function stringArray(value: any): string[] {
  return Array.isArray(value) ? value.filter(item => typeof item === 'string') : [];
}

function matchClientForOfficial(officialName: string, clientTools: OpenAiFunctionTool[]): OpenAiFunctionTool | undefined {
  const exact = clientTools.find(tool => toolNameOf(tool) === officialName);
  if (exact) return exact;
  const aliases = OFFICIAL_TO_CLIENT_ALIASES[officialName] || [normName(officialName)];
  for (const alias of aliases) {
    const found = clientTools.find(tool => normName(toolNameOf(tool)) === alias);
    if (found) return found;
  }
  return undefined;
}

export function toolPlanToJson(plan: ToolTranslationPlan): NativeToolPlanJson {
  return {
    enabled: plan.enabled,
    official_to_client: Object.fromEntries(
      [...plan.officialToClient.entries()].map(([k, v]) => [
        k,
        v.clientTool !== undefined ? { clientName: v.clientName, clientTool: v.clientTool } : { clientName: v.clientName },
      ]),
    ),
    client_to_official: Object.fromEntries(plan.clientToOfficial.entries()),
  };
}

function toolPlanFromJson(raw: NativeToolPlanJson): ToolTranslationPlan {
  return {
    enabled: raw.enabled,
    officialToClient: new Map(Object.entries(raw.official_to_client)),
    clientToOfficial: new Map(Object.entries(raw.client_to_official)),
  };
}

export function buildToolTranslationPlan(
  clientTools: OpenAiFunctionTool[],
  bridge?: ProviderBridge,
): ToolTranslationPlan {
  if (bridge) return toolPlanFromJson(buildToolPlanNative(clientTools, bridge));
  const officialToClient = new Map<string, { clientName: string; clientTool?: OpenAiFunctionTool }>();
  const clientToOfficial = new Map<string, { officialName: string; officialTool: OpenAiFunctionTool }>();
  for (const officialTool of OFFICIAL_ROOT_TOOL_CATALOG) {
    const officialName = toolNameOf(officialTool);
    if (!officialName) continue;
    const clientTool = matchClientForOfficial(officialName, clientTools);
    const clientName = clientTool ? toolNameOf(clientTool) : officialName;
    officialToClient.set(officialName, { clientName, clientTool });
    if (clientTool) {
      const existing = clientToOfficial.get(clientName);
      if (!existing || existing.officialName !== officialName) {
        clientToOfficial.set(clientName, { officialName, officialTool });
      }
    }
  }
  // Also map exact official tool names even when no client match was selected.
  for (const clientTool of clientTools) {
    const name = toolNameOf(clientTool);
    if (!name) continue;
    if (OFFICIAL_TOOL_NAMES.has(name) && !clientToOfficial.has(name)) {
      const officialTool = OFFICIAL_ROOT_TOOL_CATALOG.find(tool => toolNameOf(tool) === name);
      if (officialTool) clientToOfficial.set(name, { officialName: name, officialTool });
    }
  }
  return {
    enabled: clientTools.length > 0,
    officialToClient,
    clientToOfficial,
  };
}

function normalizeReplacements(raw: any): Array<{ oldString: string; newString: string; allowMultiple?: boolean }> {
  if (!Array.isArray(raw)) return [];
  const out: Array<{ oldString: string; newString: string; allowMultiple?: boolean }> = [];
  for (const item of raw) {
    if (!isRecord(item)) continue;
    const oldString = pickValue(item, ['oldString', 'old_string', 'old_str', 'oldText', 'search', 'find', 'target']);
    const newString = pickValue(item, ['newString', 'new_string', 'new_str', 'newText', 'replace', 'replacement']);
    if (typeof oldString !== 'string' || typeof newString !== 'string') continue;
    const allowMultiple = Boolean(item.allowMultiple ?? item.replace_all ?? item.replaceAll ?? false);
    out.push({ oldString, newString, ...(allowMultiple ? { allowMultiple: true } : {}) });
  }
  return out;
}

function toOfficialArgs(officialName: string, argsRaw: any): Record<string, any> {
  const args = isRecord(argsRaw) ? argsRaw : {};
  switch (officialName) {
    case 'read_files': {
      if (Array.isArray(args.paths)) {
        const paths = args.paths
          .map((entry: any) => {
            if (typeof entry === 'string') return entry;
            if (isRecord(entry) && typeof entry.path === 'string') {
              return {
                path: entry.path,
                ...(typeof entry.offset === 'number' ? { offset: entry.offset } : {}),
                ...(typeof entry.limit === 'number' ? { limit: entry.limit } : {}),
              };
            }
            return null;
          })
          .filter(Boolean);
        return { paths };
      }
      const path = pickValue(args, ['path', 'file_path', 'filePath', 'filename', 'file']);
      if (typeof path !== 'string' || !path) return args;
      const offset = pickValue(args, ['offset', 'start_line', 'startLine', 'line']);
      const explicitLimit = pickValue(args, ['limit', 'num_lines', 'numLines']);
      const endLine = pickValue(args, ['end_line', 'endLine']);
      const entry: any = { path };
      if (typeof offset === 'number') entry.offset = offset;
      if (typeof explicitLimit === 'number') {
        entry.limit = explicitLimit;
      } else if (typeof endLine === 'number') {
        const start = typeof offset === 'number' && offset >= 1 ? offset : 1;
        entry.limit = Math.max(1, endLine - start + 1);
      }
      return { paths: [entry] };
    }
    case 'str_replace': {
      const path = pickValue(args, ['path', 'file_path', 'filePath', 'filename', 'file']);
      if (typeof path !== 'string' || !path) return args;
      let replacements = normalizeReplacements(args.replacements);
      if (replacements.length === 0) {
        replacements = normalizeReplacements(Array.isArray(args.edits) ? args.edits : Array.isArray(args.changes) ? args.changes : [args]);
      }
      if (replacements.length === 0) return args;
      const allowAll = Boolean(args.allowMultiple ?? args.replace_all ?? args.replaceAll ?? false);
      if (allowAll) {
        for (const r of replacements) r.allowMultiple = true;
      }
      return { path, replacements };
    }
    case 'write_file': {
      const path = pickValue(args, ['path', 'file_path', 'filePath', 'filename', 'file']);
      const content = pickValue(args, ['content', 'contents', 'text', 'data']);
      if (typeof path !== 'string' || typeof content !== 'string') return args;
      return {
        path,
        content,
        ...(typeof args.instructions === 'string' ? { instructions: args.instructions } : {}),
      };
    }
    case 'run_terminal_command': {
      const command = pickValue(args, ['command', 'cmd', 'script', 'shell_command']);
      if (typeof command !== 'string' || !command) return args;
      const cwd = pickValue(args, ['cwd', 'workdir', 'workDir', 'working_directory', 'directory', 'path']);
      let timeout = pickValue(args, ['timeout_seconds', 'timeoutSeconds']);
      if (timeout === undefined) {
        const ms = pickValue(args, ['timeout_ms', 'timeoutMs']);
        const generic = pickValue(args, ['timeout']);
        if (typeof ms === 'number' && ms > 0) timeout = Math.round(ms / 1000);
        else if (typeof generic === 'number' && generic > 0) timeout = generic > 600 ? Math.round(generic / 1000) : generic;
      }
      let processType = args.process_type;
      if (!processType && (args.run_in_background === true || args.background === true)) processType = 'BACKGROUND';
      return {
        command,
        ...(typeof processType === 'string' && (processType === 'SYNC' || processType === 'BACKGROUND') ? { process_type: processType } : {}),
        ...(typeof cwd === 'string' ? { cwd } : {}),
        ...(typeof timeout === 'number' && timeout > 0 ? { timeout_seconds: timeout } : {}),
      };
    }
    case 'code_search': {
      const pattern = pickValue(args, ['pattern', 'query', 'regex', 'search', 'text']);
      if (typeof pattern !== 'string' || !pattern) return args;
      const cwd = pickValue(args, ['cwd', 'path', 'directory', 'dir']);
      const maxResults = pickValue(args, ['maxResults', 'max_results', 'limit', 'max_matches']);
      const flags = typeof args.flags === 'string' ? args.flags : undefined;
      return {
        pattern,
        ...(flags ? { flags } : {}),
        ...(typeof cwd === 'string' ? { cwd } : {}),
        ...(typeof maxResults === 'number' ? { maxResults } : {}),
      };
    }
    case 'glob': {
      const pattern = pickValue(args, ['pattern', 'glob', 'query', 'file_pattern']);
      if (typeof pattern !== 'string' || !pattern) return args;
      const cwd = pickValue(args, ['cwd', 'path', 'directory', 'dir']);
      const maxResults = pickValue(args, ['max_results', 'maxResults', 'limit']);
      return {
        pattern,
        ...(typeof cwd === 'string' ? { cwd } : {}),
        ...(typeof maxResults === 'number' ? { max_results: maxResults } : {}),
      };
    }
    case 'list_directory': {
      const path = pickValue(args, ['path', 'dir', 'directory', 'file_path']);
      return { path: typeof path === 'string' && path ? path : '.' };
    }
    case 'write_todos': {
      const rawTodos = Array.isArray(args.todos) ? args.todos : Array.isArray(args.tasks) ? args.tasks : [];
      if (rawTodos.length === 0) return args;
      return {
        todos: rawTodos
          .filter(isRecord)
          .map(todo => {
            const task = pickValue(todo, ['task', 'content', 'subject', 'title', 'step', 'description', 'text']);
            const completed = todo.completed === true || todo.status === 'completed' || todo.status === 'done';
            return { task: typeof task === 'string' ? task : String(task ?? ''), completed };
          }),
      };
    }
    case 'web_search': {
      const query = pickValue(args, ['query', 'q', 'search']);
      if (typeof query !== 'string') return args;
      const objective = pickValue(args, ['objective', 'description']);
      return {
        query,
        ...(typeof objective === 'string' ? { objective } : {}),
        ...(stringArray(args.additional_queries).length ? { additional_queries: stringArray(args.additional_queries) } : {}),
        ...(typeof args.live === 'boolean' ? { live: args.live } : {}),
      };
    }
    case 'read_url': {
      const url = pickValue(args, ['url', 'uri', 'link', 'href']);
      if (typeof url !== 'string') return args;
      const objective = pickValue(args, ['objective', 'prompt', 'question', 'instruction']);
      return {
        url,
        ...(typeof objective === 'string' ? { objective } : {}),
        ...(typeof args.live === 'boolean' ? { live: args.live } : {}),
        ...(typeof args.max_chars === 'number' ? { max_chars: args.max_chars } : {}),
      };
    }
    case 'ask_user': {
      const questionsRaw = Array.isArray(args.questions) ? args.questions : isRecord(args.question) ? [args.question] : [];
      if (questionsRaw.length === 0) return args;
      const questions = questionsRaw.filter(isRecord).map(question => {
        const optionsRaw = Array.isArray(question.options) ? question.options : [];
        const options = optionsRaw
          .filter(isRecord)
          .map(option => {
            const label = pickValue(option, ['label', 'value', 'text', 'title']);
            const description = pickValue(option, ['description', 'detail']);
            return {
              label: typeof label === 'string' ? label : String(label ?? ''),
              ...(typeof description === 'string' ? { description } : {}),
            };
          });
        return {
          question: String(pickValue(question, ['question', 'text', 'prompt']) ?? ''),
          ...(typeof question.header === 'string' ? { header: question.header.slice(0, 18) } : {}),
          options,
          ...(typeof question.multiSelect === 'boolean' ? { multiSelect: question.multiSelect } : {}),
        };
      });
      return { questions };
    }
    case 'suggest_followups': {
      const followups = stringArray(args.followups ?? args.suggestions ?? args.items);
      return followups.length ? { followups } : args;
    }
    case 'skill': {
      const name = pickValue(args, ['name', 'skill', 'skill_name', 'skillName']);
      return typeof name === 'string' ? { name } : args;
    }
    case 'generate_image': {
      const prompt = pickValue(args, ['prompt', 'description', 'text']);
      if (typeof prompt !== 'string') return args;
      return {
        prompt,
        ...(typeof args.aspect_ratio === 'string' ? { aspect_ratio: args.aspect_ratio } : {}),
        ...(typeof args.image_url === 'string' ? { image_url: args.image_url } : {}),
      };
    }
    default:
      return args;
  }
}

function toClientArgs(officialName: string, argsRaw: any, clientTool?: OpenAiFunctionTool): Record<string, any> {
  if (!clientTool) return isRecord(argsRaw) ? argsRaw : {};
  const args = isRecord(argsRaw) ? argsRaw : {};
  const props = toolProps(clientTool);
  if (props.size === 0) return args;

  switch (officialName) {
    case 'read_files': {
      if (props.has('paths')) return args;
      const first = Array.isArray(args.paths) ? args.paths[0] : undefined;
      const entry = typeof first === 'string' ? { path: first } : isRecord(first) ? first : null;
      if (!entry || typeof entry.path !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['file_path', 'filePath', 'path', 'filename', 'file'], entry.path);
      if (typeof entry.offset === 'number') setClientValue(out, props, ['offset', 'start_line', 'startLine', 'line'], entry.offset);
      if (typeof entry.limit === 'number') {
        if (props.has('limit') || props.has('num_lines') || props.has('numLines')) {
          setClientValue(out, props, ['limit', 'num_lines', 'numLines'], entry.limit);
        } else if (props.has('end_line') || props.has('endLine')) {
          const start = typeof entry.offset === 'number' && entry.offset >= 1 ? entry.offset : 1;
          setClientValue(out, props, ['end_line', 'endLine'], start + entry.limit - 1);
        }
      }
      return Object.keys(out).length ? out : args;
    }
    case 'str_replace': {
      const replacements = normalizeReplacements(args.replacements);
      const path = args.path;
      if (typeof path !== 'string' || replacements.length === 0) return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['file_path', 'filePath', 'path', 'filename', 'file'], path);
      if (props.has('edits') && !props.has('old_string') && !props.has('oldString') && !props.has('oldText')) {
        const itemProps = nestedItemProps(clientTool, 'edits');
        const oldKey = chooseKey(itemProps, ['oldText', 'oldString', 'old_string', 'old_str']);
        const newKey = chooseKey(itemProps, ['newText', 'newString', 'new_string', 'new_str']);
        out.edits = replacements.map(r => ({
          [oldKey || 'oldText']: r.oldString,
          [newKey || 'newText']: r.newString,
        }));
        return out;
      }
      if (props.has('replacements')) {
        out.replacements = replacements;
        return out;
      }
      const first = replacements[0];
      setClientValue(out, props, ['old_string', 'oldString', 'oldText', 'old_str', 'search', 'find'], first.oldString);
      setClientValue(out, props, ['new_string', 'newString', 'newText', 'new_str', 'replace', 'replacement'], first.newString);
      if (first.allowMultiple) setClientValue(out, props, ['replace_all', 'replaceAll'], true);
      return Object.keys(out).length ? out : args;
    }
    case 'write_file': {
      const path = args.path;
      const content = args.content;
      if (typeof path !== 'string' || typeof content !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['file_path', 'filePath', 'path', 'filename', 'file'], path);
      setClientValue(out, props, ['content', 'contents', 'text', 'data'], content);
      return Object.keys(out).length ? out : args;
    }
    case 'run_terminal_command': {
      if (typeof args.command !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['command', 'cmd', 'script', 'shell_command'], args.command);
      if (typeof args.cwd === 'string') setClientValue(out, props, ['cwd', 'workdir', 'workDir', 'working_directory', 'directory'], args.cwd);
      if (typeof args.timeout_seconds === 'number') {
        const timeoutSeconds = args.timeout_seconds;
        if (props.has('timeout_seconds')) out.timeout_seconds = timeoutSeconds;
        else if (props.has('timeout')) out.timeout = timeoutSeconds * 1000;
        else if (props.has('timeout_ms')) out.timeout_ms = timeoutSeconds * 1000;
        else if (props.has('timeoutMs')) out.timeoutMs = timeoutSeconds * 1000;
      }
      if (args.process_type === 'BACKGROUND') {
        setClientValue(out, props, ['run_in_background', 'background'], true);
      }
      return Object.keys(out).length ? out : args;
    }
    case 'code_search': {
      if (typeof args.pattern !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['pattern', 'query', 'regex', 'search'], args.pattern);
      if (typeof args.cwd === 'string') setClientValue(out, props, ['path', 'cwd', 'directory', 'dir'], args.cwd);
      if (typeof args.maxResults === 'number') setClientValue(out, props, ['limit', 'max_results', 'maxResults'], args.maxResults);
      return Object.keys(out).length ? out : args;
    }
    case 'glob': {
      if (typeof args.pattern !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['pattern', 'glob', 'query', 'file_pattern'], args.pattern);
      if (typeof args.cwd === 'string') setClientValue(out, props, ['path', 'cwd', 'directory', 'dir'], args.cwd);
      if (typeof args.max_results === 'number') setClientValue(out, props, ['limit', 'max_results', 'maxResults'], args.max_results);
      return Object.keys(out).length ? out : args;
    }
    case 'list_directory': {
      const out: Record<string, any> = {};
      setClientValue(out, props, ['path', 'dir', 'directory', 'file_path'], typeof args.path === 'string' ? args.path : '.');
      return Object.keys(out).length ? out : args;
    }
    case 'write_todos': {
      const todos = Array.isArray(args.todos) ? args.todos : [];
      if (todos.length === 0) return args;
      const listKey = props.has('todos') ? 'todos' : props.has('tasks') ? 'tasks' : props.has('plan') ? 'plan' : undefined;
      if (!listKey) return args;
      const itemProps = nestedItemProps(clientTool, listKey);
      const out: Record<string, any> = {};
      if (props.has('action')) out.action = 'create';
      out[listKey] = todos.map((todo: any) => {
        const task = String(todo?.task ?? '');
        const completed = Boolean(todo?.completed);
        if (itemProps.has('content')) return { content: task, status: completed ? 'completed' : 'pending' };
        if (itemProps.has('subject')) return { subject: task, ...(itemProps.has('status') ? { status: completed ? 'completed' : 'pending' } : {}) };
        if (itemProps.has('title')) return { title: task, completed };
        return { task, completed };
      });
      return out;
    }
    case 'web_search': {
      if (typeof args.query !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['query', 'q', 'search'], args.query);
      return Object.keys(out).length ? out : args;
    }
    case 'read_url': {
      if (typeof args.url !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['url', 'uri', 'link', 'href'], args.url);
      if (typeof args.objective === 'string') setClientValue(out, props, ['prompt', 'objective', 'question', 'instruction'], args.objective);
      return Object.keys(out).length ? out : args;
    }
    case 'ask_user': {
      if (!Array.isArray(args.questions)) return args;
      const out: Record<string, any> = {};
      const questions = args.questions.map((q: any) => ({
        question: q?.question,
        ...(q?.header !== undefined ? { header: q.header } : {}),
        ...(Array.isArray(q?.options)
          ? { options: q.options.map((o: any) => ({ label: o?.label, ...(o?.description !== undefined ? { description: o.description } : {}) })) }
          : {}),
        ...(q?.multiSelect !== undefined ? { multiSelect: q.multiSelect } : {}),
      }));
      setClientValue(out, props, ['questions'], questions);
      return Object.keys(out).length ? out : args;
    }
    case 'suggest_followups': {
      const followups = stringArray(args.followups);
      if (!followups.length) return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['followups', 'suggestions', 'items'], followups);
      return Object.keys(out).length ? out : args;
    }
    case 'skill': {
      if (typeof args.name !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['name', 'skill', 'skill_name', 'skillName'], args.name);
      return Object.keys(out).length ? out : args;
    }
    case 'generate_image': {
      if (typeof args.prompt !== 'string') return args;
      const out: Record<string, any> = {};
      setClientValue(out, props, ['prompt', 'description', 'text'], args.prompt);
      return Object.keys(out).length ? out : args;
    }
    default:
      return args;
  }
}

function toolSupportsBulkEdit(tool: OpenAiFunctionTool | undefined): boolean {
  const props = toolProps(tool);
  return props.has('replacements') || props.has('edits');
}

export function translateOfficialCallToClient(
  officialName: string,
  id: string,
  args: Record<string, any>,
  plan: ToolTranslationPlan,
  bridge?: ProviderBridge,
): ClientToolCall[] {
  if (bridge) {
    return translateOfficialCallNative(officialName, id, args, toolPlanToJson(plan), bridge);
  }
  const mapping = plan.officialToClient.get(officialName);
  const clientName = mapping?.clientName || officialName;
  const clientTool = mapping?.clientTool;
  if (
    officialName === 'read_files' &&
    clientTool &&
    Array.isArray(args.paths) &&
    args.paths.length > 1 &&
    !toolProps(clientTool).has('paths')
  ) {
    return args.paths.map((entry: any, index: number) => ({
      id: `${id}-${index}`,
      name: clientName,
      args: toClientArgs(officialName, { paths: [entry] }, clientTool),
    }));
  }
  if (officialName === 'str_replace' && clientTool && args.replacements?.length > 1 && !toolSupportsBulkEdit(clientTool)) {
    return args.replacements.map((replacement: any, index: number) => ({
      id: `${id}-${index}`,
      name: clientName,
      args: toClientArgs(officialName, { path: args.path, replacements: [replacement] }, clientTool),
    }));
  }
  return [{ id, name: clientName, args: toClientArgs(officialName, args, clientTool) }];
}

function contentToText(content: unknown): string {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content
    .map(part => {
      if (typeof part === 'string') return part;
      if (isRecord(part) && typeof part.text === 'string') return part.text;
      return '';
    })
    .filter(Boolean)
    .join('\n');
}

function transformAssistantToolCalls(message: Record<string, any>, plan: ToolTranslationPlan): Record<string, any> {
  if (!Array.isArray(message.tool_calls)) return message;
  const toolCalls = message.tool_calls.map((call: any) => {
    const clientName = call?.function?.name;
    const mapping = typeof clientName === 'string' ? plan.clientToOfficial.get(clientName) : undefined;
    const officialName = mapping?.officialName ?? (OFFICIAL_TOOL_NAMES.has(clientName) ? clientName : undefined);
    if (!officialName) return call;
    let parsedArgs: any = {};
    try {
      parsedArgs = typeof call?.function?.arguments === 'string' ? JSON.parse(call.function.arguments) : call?.function?.arguments ?? {};
    } catch {
      return call;
    }
    const officialArgs = toOfficialArgs(officialName, parsedArgs);
    return {
      ...call,
      function: {
        ...call.function,
        name: officialName,
        arguments: JSON.stringify(officialArgs),
      },
    };
  });
  return { ...message, tool_calls: toolCalls };
}

function transformMessagesForOfficial(
  messages: unknown,
  plan: ToolTranslationPlan,
  officialPrompt: string,
): any[] {
  const list = Array.isArray(messages) ? messages : [];
  const systemTexts: string[] = [];
  const rest: any[] = [];
  for (const raw of list) {
    if (!isRecord(raw)) continue;
    if (raw.role === 'system' || raw.role === 'developer') {
      const text = contentToText(raw.content).trim();
      if (text) systemTexts.push(text);
      continue;
    }
    let message = raw;
    if (raw.role === 'assistant') message = transformAssistantToolCalls(raw, plan);
    else if (raw.role === 'tool' && typeof raw.name === 'string') {
      const mapped = plan.clientToOfficial.get(raw.name);
      if (mapped) message = { ...raw, name: mapped.officialName };
    }
    rest.push(message);
  }
  const extra = systemTexts.join('\n\n');
  return [
    { role: 'system', content: extra ? `${officialPrompt}\n\n${extra}` : officialPrompt },
    ...rest,
  ];
}

function currentDateLabel(date?: Date | string): string {
  const when = date instanceof Date ? date : typeof date === 'string' ? new Date(date) : new Date();
  const safe = Number.isNaN(when.getTime()) ? new Date() : when;
  return safe.toLocaleDateString('en-US', {
    timeZone: 'UTC',
    month: 'long',
    day: 'numeric',
    year: 'numeric',
  });
}

export function buildOfficialRootPrompt(
  opts?: { modelLabel?: string; date?: Date | string },
  bridge?: ProviderBridge,
): string {
  if (bridge) {
    return buildOfficialPromptNative(opts?.modelLabel, currentDateLabel(opts?.date), bridge);
  }
  const label = typeof opts?.modelLabel === 'string' && opts.modelLabel.trim() ? opts.modelLabel.trim() : 'Freebuff';
  return OFFICIAL_ROOT_PROMPT
    .replace('{{CURRENT_DATE}}', currentDateLabel(opts?.date))
    .replace('{{MODEL_LABEL}}', label);
}

export function prepareFreebuffWirePayload(
  body: Record<string, any>,
  opts?: { modelLabel?: string; date?: Date | string },
  bridge?: ProviderBridge,
): { payload: Record<string, any>; toolPlan: ToolTranslationPlan } {
  if (bridge) {
    const out = prepareWirePayloadNative(body, opts?.modelLabel, currentDateLabel(opts?.date), bridge);
    return { payload: out.payload, toolPlan: toolPlanFromJson(out.toolPlan) };
  }
  const rawTools = Array.isArray(body.tools)
    ? body.tools.filter((tool: any) => tool && (tool.type === 'function' || tool.function))
    : [];
  const toolPlan = buildToolTranslationPlan(rawTools);
  const officialPrompt = buildOfficialRootPrompt(opts);
  const payload: Record<string, any> = {
    ...body,
    messages: transformMessagesForOfficial(body.messages, toolPlan, officialPrompt),
    provider: {
      ...(isRecord(body.provider) ? body.provider : {}),
      data_collection: 'deny',
    },
  };
  if (rawTools.length > 0) {
    payload.tools = OFFICIAL_ROOT_TOOL_CATALOG;
    if (isRecord(body.tool_choice) && isRecord(body.tool_choice.function) && typeof body.tool_choice.function.name === 'string') {
      const mapping = toolPlan.clientToOfficial.get(body.tool_choice.function.name);
      payload.tool_choice = {
        ...body.tool_choice,
        function: {
          ...body.tool_choice.function,
          name: mapping?.officialName ?? body.tool_choice.function.name,
        },
      };
    }
  } else {
    delete payload.tools;
    delete payload.tool_choice;
  }
  return { payload, toolPlan };
}

function parseSseBlock(block: string): { prefix: string; data: string; suffix: string; dataLines: string[] } | null {
  const lines = block.split(/\r?\n/);
  const dataLines: string[] = [];
  for (const line of lines) {
    if (line.startsWith('data:')) dataLines.push(line.slice(5).trimStart());
  }
  if (dataLines.length === 0) return null;
  return { prefix: '', data: dataLines.join('\n'), suffix: '', dataLines };
}

function findDoubleNewline(buf: Buffer): number {
  const lf = buf.indexOf('\n\n');
  const crlf = buf.indexOf('\r\n\r\n');
  if (lf >= 0 && crlf >= 0) return Math.min(lf + 2, crlf + 4);
  if (lf >= 0) return lf + 2;
  if (crlf >= 0) return crlf + 4;
  return -1;
}

export function translateFreebuffSseResponse(
  resp: Response,
  plan: ToolTranslationPlan,
  bridge?: ProviderBridge,
): Response {
  if (!plan.enabled || !resp.body) return resp;
  const contentType = resp.headers.get('content-type') || '';
  if (!contentType.includes('text/event-stream')) return resp;

  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  const encoder = new TextEncoder();
  let buffer = Buffer.alloc(0);
  let counter = 0;
  let meta = { id: '', created: 0, model: '' };
  let choiceIndex = 0;
  let streamedToolChunk = false;
  let sawFinish = false;
  const pendingCalls = new Map<number, { id: string; name: string; arguments: string }>();

  const writeData = (controller: ReadableStreamDefaultController<Uint8Array>, obj: any) => {
    controller.enqueue(encoder.encode(`data: ${JSON.stringify(obj)}\n\n`));
  };

  const flushToolCalls = (controller: ReadableStreamDefaultController<Uint8Array>) => {
    if (pendingCalls.size === 0) return;
    const entries = [...pendingCalls.entries()].sort((a, b) => a[0] - b[0]);
    pendingCalls.clear();
    const clientCalls: ClientToolCall[] = [];
    for (const [, entry] of entries) {
      let args: Record<string, any> = {};
      try {
        args = entry.arguments.trim() ? JSON.parse(entry.arguments) : {};
      } catch {
        args = { raw: entry.arguments };
      }
      const translated = translateOfficialCallToClient(entry.name, entry.id, isRecord(args) ? args : {}, plan, bridge);
      clientCalls.push(...translated);
    }
    for (const call of clientCalls) {
      const chunk = {
        id: meta.id || `chatcmpl-${Date.now()}`,
        object: 'chat.completion.chunk',
        created: meta.created || Math.floor(Date.now() / 1000),
        model: meta.model || '',
        choices: [
          {
            index: choiceIndex,
            delta: {
              tool_calls: [
                {
                  index: counter++,
                  id: call.id,
                  type: 'function',
                  function: { name: call.name, arguments: JSON.stringify(call.args) },
                },
              ],
            },
            finish_reason: null,
          },
        ],
      };
      writeData(controller, chunk);
      streamedToolChunk = true;
    }
  };

  const processBlock = (controller: ReadableStreamDefaultController<Uint8Array>, block: string) => {
    const parsed = parseSseBlock(block);
    if (!parsed) {
      controller.enqueue(encoder.encode(block));
      return;
    }
    const data = parsed.data.trim();
    if (!data) {
      controller.enqueue(encoder.encode(block));
      return;
    }
    if (data === '[DONE]') {
      flushToolCalls(controller);
      if (streamedToolChunk && !sawFinish) {
        sawFinish = true;
        writeData(controller, {
          id: meta.id || `chatcmpl-${Date.now()}`,
          object: 'chat.completion.chunk',
          created: meta.created || Math.floor(Date.now() / 1000),
          model: meta.model || '',
          choices: [{ index: choiceIndex, delta: {}, finish_reason: 'tool_calls' }],
        });
      }
      controller.enqueue(encoder.encode('data: [DONE]\n\n'));
      return;
    }
    let chunk: any;
    try {
      chunk = JSON.parse(data);
    } catch {
      controller.enqueue(encoder.encode(block));
      return;
    }
    if (isRecord(chunk)) {
      if (!meta.id && typeof chunk.id === 'string') meta.id = chunk.id;
      if (!meta.created && typeof chunk.created === 'number') meta.created = chunk.created;
      if (!meta.model && typeof chunk.model === 'string') meta.model = chunk.model;
      if (Array.isArray(chunk.choices)) {
        let hasToolDelta = false;
        let hasFinish = false;
        for (const choice of chunk.choices) {
          if (typeof choice?.index === 'number') choiceIndex = choice.index;
          if (Array.isArray(choice?.delta?.tool_calls) && choice.delta.tool_calls.length > 0) {
            hasToolDelta = true;
            for (const tc of choice.delta.tool_calls) {
              const idx = typeof tc?.index === 'number' ? tc.index : 0;
              const entry = pendingCalls.get(idx) || { id: '', name: '', arguments: '' };
              if (typeof tc?.id === 'string' && tc.id) entry.id = tc.id;
              if (typeof tc?.function?.name === 'string' && tc.function.name) entry.name += tc.function.name;
              if (typeof tc?.function?.arguments === 'string') entry.arguments += tc.function.arguments;
              pendingCalls.set(idx, entry);
            }
          }
          if (choice?.finish_reason !== undefined && choice?.finish_reason !== null) hasFinish = true;
        }
        if (hasToolDelta) {
          // Strip tool call deltas from the chunk; keep any content/reasoning.
          const cleaned: any = {
            ...chunk,
            choices: chunk.choices.map((choice: any) => {
              if (!Array.isArray(choice?.delta?.tool_calls)) return choice;
              const delta = { ...choice.delta };
              delete delta.tool_calls;
              if (Object.keys(delta).length === 0 && choice.finish_reason == null) return null;
              return { ...choice, delta };
            }).filter(Boolean),
          };
          if (hasFinish) {
            flushToolCalls(controller);
            sawFinish = true;
            writeData(controller, cleaned);
          } else if (cleaned.choices && cleaned.choices.length > 0) {
            writeData(controller, cleaned);
          } else if (
            cleaned.usage !== undefined ||
            cleaned.system_fingerprint !== undefined
          ) {
            writeData(controller, cleaned);
          }
          return;
        }
        if (hasFinish) {
          flushToolCalls(controller);
          sawFinish = true;
          writeData(controller, chunk);
          return;
        }
      }
    }
    writeData(controller, chunk);
  };

  const stream = new ReadableStream<Uint8Array>({
    async start(controller) {
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (!done && value) buffer = Buffer.concat([buffer, Buffer.from(value)]);
          if (done) {
            if (buffer.length > 0) {
              const tail = decoder.decode(buffer, { stream: false });
              buffer = Buffer.alloc(0);
              if (tail.trim()) processBlock(controller, tail);
            }
            flushToolCalls(controller);
            if (streamedToolChunk && !sawFinish) {
              sawFinish = true;
              // Emit a terminal chunk if the upstream ended without a finish chunk.
              writeData(controller, {
                id: meta.id || `chatcmpl-${Date.now()}`,
                object: 'chat.completion.chunk',
                created: meta.created || Math.floor(Date.now() / 1000),
                model: meta.model || '',
                choices: [{ index: choiceIndex, delta: {}, finish_reason: 'tool_calls' }],
              });
            }
            controller.close();
            return;
          }
          let pos: number;
          while ((pos = findDoubleNewline(buffer)) !== -1) {
            const block = buffer.subarray(0, pos).toString('utf8');
            buffer = buffer.subarray(pos);
            processBlock(controller, block);
          }
        }
      } catch (err) {
        controller.error(err);
      }
    },
    cancel(reason) {
      return reader.cancel(reason);
    },
  });

  const headers = new Headers(resp.headers);
  headers.delete('content-length');
  headers.delete('content-encoding');
  return new Response(stream, {
    status: resp.status,
    statusText: resp.statusText,
    headers,
  });
}
