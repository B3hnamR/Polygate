# Using Polygate with Claude Code and Claude Desktop

Polygate serves the **Anthropic Messages API** (`/v1/messages`) and the **OpenAI API** on its main gateway listener. Claude Code can use Polygate directly as its model backend with `ANTHROPIC_BASE_URL`. Claude Desktop can either use Polygate as a third-party inference gateway (Claude Desktop on 3P) or connect to Polygate's MCP hub for tools.

This guide matches Polygate's actual routes and conversion behavior.

## 1. Find the right base URL

Clients talk to Polygate's **main gateway port**, not to edge relay URLs, WARP proxy ports, or the internal OpenCode bridge. The dashboard and the model API share one listener.

| How Polygate runs | Base origin for Anthropic clients (`ANTHROPIC_BASE_URL`) | Notes |
| :--- | :--- | :--- |
| Default local / source run (`npm start` or `bun backend/main.ts`) | `http://127.0.0.1:4317` | Default port `4317` (`POLYGATE_PORT` overrides it). |
| Windows portable desktop app | `http://127.0.0.1:<port>` shown in **Overview** | Preferred port is `4317`, but if it is busy the desktop app picks a free port and saves it. Always copy the port from **Overview** or **Client configuration**. |
| Docker Compose (default) | `http://127.0.0.1:${POLYGATE_PANEL_PORT:-4317}` from the Docker host | Default Compose publishes only to `127.0.0.1`. Remote clients need a published port and `POLYGATE_ALLOWED_HOSTS` configured. |
| Linux server (`install.sh`) | `http://<host>:<port>` | Fresh installs pick a random free port in `20000–49999` (or use `--port` / `POLYGATE_PORT`) and default to dashboard path `/polygate`. The model API answers at **both** `/v1/...` and `/polygate/v1/...`, so point `ANTHROPIC_BASE_URL` at the bare origin (no `/polygate`, no `/v1`) or use `<origin>/polygate` (no trailing slash). |
| HTTPS-enabled server | `https://your-domain.example` | Use the external HTTPS origin clients actually reach. |

**Anthropic base URL rules:**

- Give `ANTHROPIC_BASE_URL` the **origin root without `/v1`** and **without a trailing slash** — for example `http://127.0.0.1:4317`, **not** `http://127.0.0.1:4317/v1`. Claude Code appends `/v1/messages` itself; a trailing `/v1` produces `/v1/v1/messages` (404).
- OpenAI-compatible SDKs and clients, by contrast, use the URL **with `/v1`**: `http://127.0.0.1:4317/v1`.
- Paths are matched exactly: `/v1/messages` works (including query strings such as `/v1/messages?beta=true`), while `/v1/messages/` with a trailing slash returns 404.

## 2. Client API keys and authentication

1. Open **Overview** or **Keys** in Polygate and copy a client API key (`pg_...`), or create one there.
2. Polygate accepts **either** header on every `/v1/*` model endpoint:
   - `Authorization: Bearer pg_...`
   - `x-api-key: pg_...`
3. **If both headers are sent, `Authorization: Bearer` wins.** If a stale `Authorization` token accompanies a valid `x-api-key`, authentication fails. (Claude Code's `apiKeyHelper` sends both headers with the same value, which is fine.)
4. Dashboard passwords and dashboard session cookies **do not** authenticate `/v1/*` calls. Use `pg_` keys only.
5. Keys can have per-key model allowlists, token budgets, expiry times, RPM/TPM caps and concurrency limits. `auto` and `auto:*` bypass per-key model allowlists. Repeated key-guessing (30 failures per 5 minutes per IP) returns `429`.

## 3. Polygate endpoints used by Anthropic and OpenAI clients

| Endpoint | Method | Auth | What Polygate returns / does |
| :--- | :--- | :--- | :--- |
| `/v1/messages` | POST | `Bearer` or `x-api-key` | Anthropic Messages API. Works with `stream: true` (Anthropic SSE) and `stream: false` (Anthropic JSON). Supports system prompts, text/image blocks, `tools`, `tool_choice` and `max_tokens`. |
| `/v1/messages/count_tokens` | POST | `Bearer` or `x-api-key` | Returns `{ "input_tokens": N, "estimated": true }`, estimated from request JSON size (`length / 4`), not Anthropic's tokenizer. Never billable. |
| `/v1/models` | GET | `Bearer` or `x-api-key` | OpenAI-style list `{ "object": "list", "data": [...] }` containing `auto`, enabled chain names (`owned_by: "polygate-chain"`) and available enabled-provider models allowed for that key. |
| `/v1/chat/completions` | POST | `Bearer` or `x-api-key` | OpenAI Chat Completions. |
| `/v1/completions` | POST | `Bearer` or `x-api-key` | Legacy OpenAI prompt completions. |
| `/v1/responses` | POST | `Bearer` or `x-api-key` | OpenAI Responses API. **Does not support `previous_response_id`** (400); send the full conversation in `input`. |
| `/mcp` and `/mcp/<name>` | POST/DELETE (plus `OPTIONS` preflight; `GET` returns 405) | `pg_` key | Polygate's MCP hub. `/mcp` exposes every enabled hub server's tools (named `server__tool`) plus Polygate's own tools; `/mcp/<name>` exposes one upstream server. |

Inference responses also include routing headers you can inspect with `curl -i` or in logs:

- `x-polygate-model` — the actual Polygate model ID that served the request
- `x-polygate-chain` — present when a named chain handled the request
- `x-polygate-skipped` — URL-encoded list of chain/routing candidates skipped before the chosen model

For browser-based clients calling `/v1/*`, Polygate allows cross-origin requests (`Access-Control-Allow-Origin: *`) with `authorization`, `content-type`, `x-api-key`, `anthropic-version` and `anthropic-beta`, and answers CORS preflight `OPTIONS` with `204`.

## 4. Model names to put in `model` (`ANTHROPIC_MODEL`)

Polygate routes by **its own model IDs**, and does **not** automatically map Anthropic's built-in names such as `claude-sonnet-4-6` to a provider model. If you leave Claude Code's default model name unchanged and Polygate does not have a model with that exact ID, Polygate returns **`404` (`model_not_found`)**. Always point `model` / `ANTHROPIC_MODEL` at one of these:

- **Provider-prefixed model ID** from `GET /v1/models`:
  - WorkBuddy: `workbuddy/global:<model>` for Global accounts or `workbuddy/cn:<model>` for China accounts. The region prefix selects which accounts are eligible; Polygate sends only the bare model name after `:` to WorkBuddy.
  - Other providers: e.g. `zai/...`, `deepai/...`, `qwenwork/<model>`, `kilo/...`, `freebuff/...` or your custom provider prefix. Copy exact IDs from `GET /v1/models` or **Models** in the dashboard rather than guessing.
- **`auto` / `auto:smart` / `auto:fast`** — Polygate picks among currently usable models (`auto` best usable, `auto:smart` reasoning/larger, `auto:fast` fastest), with automatic failover across candidates.
- **A named chain's `name`** — create chains on the **Chains** page (a short lowercase name matching `[a-z0-9][a-z0-9._-]*`, up to **8** ordered model/alias steps). Clients pass **the chain name itself** (for example `"model": "my-coding"`) — not a comma-separated list of models. Polygate tries chain steps in order and reports the serving model in `x-polygate-model`.
- **Bare upstream model ID** (unprefixed, e.g. an upstream ID unique across enabled providers) also resolves, but a provider-prefixed ID or chain name is less ambiguous and recommended.

Tip for per-key model allowlists and for Claude Code's model picker: if you want a chain to appear in Claude Code's gateway model discovery, give the chain a name containing `claude` (for example `claude-polygate`) — see the discovery filter note below.

## 5. Connect Claude Code (CLI and IDE terminal)

Polygate's gateway already serves `/v1/messages` natively — **no external proxy or protocol bridge is required**.

### Option A: Use the dashboard generator

1. Open **Overview → Client configuration** (or **Keys**) and click the **Claude Code** tab.
2. Choose a model, a client key (`pg_...`) and your terminal (**PowerShell**, **CMD** or **macOS / Linux**).
3. Copy and run the generated commands. They set `ANTHROPIC_BASE_URL` (with `/v1` stripped), `ANTHROPIC_AUTH_TOKEN` and `ANTHROPIC_MODEL`, then start `claude`.
4. Optionally click **Test connection** in the dialog first: it sends a short `POST /v1/messages` request (`max_tokens: 16`) and may use provider credits.

### Option B: Set environment variables manually

Use `ANTHROPIC_AUTH_TOKEN` (recommended, and what Polygate's generator emits): Claude Code sends it as `Authorization: Bearer pg_...` and it replaces a saved claude.ai login immediately.

**macOS / Linux (bash or zsh):**

```bash
export ANTHROPIC_BASE_URL='http://127.0.0.1:4317'
export ANTHROPIC_AUTH_TOKEN='pg_your_client_key'
export ANTHROPIC_MODEL='workbuddy/global:example'   # or auto, or your chain name
# Optional: pin background/title tasks to a model Polygate serves:
# export ANTHROPIC_DEFAULT_HAIKU_MODEL='workbuddy/global:example'
claude
```

**Windows PowerShell:**

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:4317"
$env:ANTHROPIC_AUTH_TOKEN = "pg_your_client_key"
$env:ANTHROPIC_MODEL = "workbuddy/global:example"
claude
```

**Windows CMD:**

```bat
set "ANTHROPIC_BASE_URL=http://127.0.0.1:4317"
set "ANTHROPIC_AUTH_TOKEN=pg_your_client_key"
set "ANTHROPIC_MODEL=workbuddy/global:example"
claude
```

Shell exports apply only to that terminal and processes started from it (such as `code` launched from that terminal). For persistent settings or the VS Code extension:

- **Persistent user settings (`~/.claude/settings.json`, or `%USERPROFILE%\.claude\settings.json` on Windows)** — merge into the `env` block:

  ```json
  {
    "env": {
      "ANTHROPIC_BASE_URL": "http://127.0.0.1:4317",
      "ANTHROPIC_AUTH_TOKEN": "pg_your_client_key",
      "ANTHROPIC_MODEL": "workbuddy/global:example"
    }
  }
  ```

  > [!WARNING]
  > Never put your `pg_` key in a project's `.claude/settings.json` — that file is committed and shared with everyone who clones the repository. Use `~/.claude/settings.json`, `.claude/settings.local.json` (only if ignored by git), or shell exports. When both a shell export and a settings-file `env` block set the same variable, the **settings-file value wins**.

- **VS Code extension** — in VS Code user settings JSON (`Preferences: Open User Settings (JSON)`), add:

  ```json
  {
    "claudeCode.environmentVariables": [
      { "name": "ANTHROPIC_BASE_URL", "value": "http://127.0.0.1:4317" },
      { "name": "ANTHROPIC_AUTH_TOKEN", "value": "pg_your_client_key" },
      { "name": "ANTHROPIC_MODEL", "value": "workbuddy/global:example" }
    ]
  }
  ```

`ANTHROPIC_API_KEY` also works with Polygate (Claude Code sends it as `x-api-key`, which Polygate accepts), but Claude Code requires one-time approval for a custom API key in interactive sessions (`/config` → **Use custom API key**) and a saved claude.ai login takes precedence until approved. If both `ANTHROPIC_AUTH_TOKEN` and `ANTHROPIC_API_KEY` are set with different values, `Authorization: Bearer` reaches Polygate first and takes precedence.

### Verify before blaming Claude Code

Test the gateway directly with the same base URL and key. Replace the model with an ID from `GET /v1/models`:

```bash
curl -sS -i "$ANTHROPIC_BASE_URL/v1/messages" \
  -H "Authorization: Bearer $ANTHROPIC_AUTH_TOKEN" \
  -H "anthropic-version: 2023-06-01" \
  -H "Content-Type: application/json" \
  -d '{"model":"workbuddy/global:example","max_tokens":16,"messages":[{"role":"user","content":"Reply OK"}]}'
```

PowerShell equivalent:

```powershell
Invoke-RestMethod -Method Post -Uri "$env:ANTHROPIC_BASE_URL/v1/messages" `
  -Headers @{ "Authorization" = "Bearer $env:ANTHROPIC_AUTH_TOKEN"; "anthropic-version" = "2023-06-01" } `
  -ContentType "application/json" `
  -Body '{"model":"workbuddy/global:example","max_tokens":16,"messages":[{"role":"user","content":"Reply OK"}]}'
```

Success is a JSON object with `"type": "message"` and a non-empty `"content"` array (and header `x-polygate-model` naming the serving model). Then start `claude`, run **`/status`**, and check:

- **Anthropic base URL** shows your Polygate origin.
- **Auth token** names `ANTHROPIC_AUTH_TOKEN` (rather than `Login method` naming a claude.ai account).

### Model picker discovery (`CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY`)

You can optionally set `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1` so Claude Code calls Polygate's `GET /v1/models?limit=1000` at startup. Two Polygate-specific notes:

- Polygate serves `/v1/models` directly without redirects and authenticates with your `pg_` Bearer token, which satisfies discovery's requirements.
- **Claude Code's picker discovery only keeps model IDs containing `claude` or `anthropic` (case-insensitive).** IDs such as `workbuddy/global:example` or `auto` are filtered out of the picker by Claude Code, not by Polygate. Either set `ANTHROPIC_MODEL` directly (which has no such filter) or use a named Polygate chain whose name contains `claude` (for example `claude-polygate`), which appears in `/v1/models` and passes the filter.

### How Polygate handles Claude Code requests on WorkBuddy

When a client calls `POST /v1/messages` targeting a WorkBuddy model (`workbuddy/global:...` or `workbuddy/cn:...`), Polygate:

1. Converts the Anthropic body (`system`, `messages`, images, tool results, `max_tokens`, `temperature`, `top_p`, up to 4 `stop_sequences`, `tools`, `tool_choice`) into the internal chat shape, with extra OpenCode manifest injection disabled.
2. Sends the request to WorkBuddy's `/v2/chat/completions` with a **fixed upstream header set** (`authorization`, `content-type`, `accept: text/event-stream`, `x-domain`). Client headers such as `x-anthropic-billing-header`, `x-api-key`, `anthropic-beta` and `anthropic-version` are **not forwarded** to WorkBuddy. WorkBuddy's billing-header rejection (`code 11128`) therefore does not trigger, with no external shim or environment variable needed. This non-leakage is covered by an automated regression test.
3. Converts WorkBuddy's streaming chat response back to Anthropic SSE (or Anthropic JSON when `stream` is `false`), so streaming and tool calls arrive in the shape Claude Code expects. Polygate itself sends `stream: true` upstream even when the client asked for `stream: false`, and buffers/converts the reply for non-streaming clients.

## 6. Troubleshooting Claude Code with Polygate

| Symptom | Likely cause | Fix |
| :--- | :--- | :--- |
| `404` / `model_not_found` (often right after `curl` to `/v1/messages` works with a different model) | Claude Code sent its default `claude-...` model ID, or `ANTHROPIC_BASE_URL` included `/v1` (producing `/v1/v1/messages`) | Set `ANTHROPIC_MODEL` to an exact ID from `GET /v1/models`, `auto`, or a chain name; remove `/v1` from `ANTHROPIC_BASE_URL`. Check `x-polygate-model` when a request succeeds. |
| `401` invalid or unrecognized token | Dashboard password used instead of `pg_` key, wrong key, or both `Authorization` and `x-api-key` sent with different values | Use a `pg_` key from **Overview / Keys** in `ANTHROPIC_AUTH_TOKEN`; unset conflicting credentials; `/logout` in Claude Code if a saved login conflicts, then restart. |
| `403` model not allowed by key | The `pg_` key has a model allowlist that excludes the requested ID | Allow that model ID on the key in **Keys**, or use `auto` / `auto:smart` / `auto:fast` (allowlists do not restrict `auto:*`), or widen the key's models. |
| `503` `gateway_paused` | Gateway paused from dashboard/tray | Resume the gateway in the dashboard or tray. |
| `429` with `Retry-After` | Key RPM/TPM cap, provider rate limit, or model cooldown (`model_paused`) | Check the key limits in **Keys** and the provider route/cooldowns in Polygate; configure a chain or `auto` to fail over. |
| `Connection refused` / `ECONNREFUSED` | Wrong port (desktop port fallback or Linux `install.sh` random port), or remote host cannot reach `127.0.0.1` | Copy the exact base URL from Polygate **Overview**; for remote clients use the machine's reachable host/IP or HTTPS domain. |
| `400` context/token limit or context compaction issues | Claude Code assumes a large (default 1M on recent versions) context window for model IDs it does not recognize, while upstream models may have smaller windows | Pick a model with a larger context window, run `/compact` or `/clear` earlier, and set `CLAUDE_CODE_AUTO_COMPACT_WINDOW` (minimum `100000` tokens, for models with at least that window) and `CLAUDE_CODE_MAX_OUTPUT_TOKENS` to match the model's output limit. |
| `count_tokens` shows approximate numbers | Polygate's `/v1/messages/count_tokens` returns a character-based estimate (`estimated: true`) | Expected; context usage readout is approximate and never spends credits. |

## 7. Claude Desktop

There are two different ways to connect **Claude Desktop**, depending on what you want Desktop to use.

### A. Use Polygate as Desktop's inference gateway (Claude Desktop on 3P)

Recent Claude Desktop builds include a third-party inference ("3P") configuration where the **Claude** and **Code** tabs send model requests to a gateway implementing the Anthropic Messages API (`POST /v1/messages`, streaming and tool use — all served by Polygate). Desktop sessions do **not** read `ANTHROPIC_BASE_URL` from your shell or `~/.claude/settings.json`; you must configure Desktop's own gateway form (or an administrator-managed profile).

1. Make sure Polygate is running and reachable at the URL Desktop will use. Note: if Desktop and Polygate run on different machines, `http://127.0.0.1:4317` on Desktop's machine does **not** reach Polygate — use Polygate's reachable host/IP and configure `POLYGATE_HOST` / `POLYGATE_ALLOWED_HOSTS` accordingly.
2. In Claude Desktop, open **Help → Troubleshooting → Enable Developer Mode** (the app restarts with a **Developer** menu). If your organization manages this setting, the form may be read-only.
3. Open **Developer → Configure Third-Party Inference…**. Under **Connection**:
   - **Inference provider**: **Gateway**
   - **Credential kind**: **Static API key**
   - **Gateway base URL**: `http://127.0.0.1:4317` — leave off `/v1` at the end (Desktop adds `/v1/messages`)
   - **Gateway API key**: your `pg_...` client key
   - **Gateway auth scheme**: **Bearer** (sends `Authorization: Bearer pg_...`); `x-api-key` also works if you prefer `x-api-key`
4. Click **Test connection** in the form. If it passes, click **Apply Changes** and then **Save & Restart**.
5. Send a test message in the **Claude** tab and in the **Code** tab. In the Code tab, Desktop runs Claude Code against `inferenceGatewayBaseUrl` and `inferenceGatewayApiKey`.

**Models and picker behavior on Desktop:**

- When `inferenceModels` is not set, Desktop queries `GET /v1/models` and **shows only models whose IDs are recognizably Claude** in the picker. Most Polygate model IDs (`workbuddy/global:...`, `zai/...`, `auto`, custom chain names without `claude`) are therefore not listed by automatic discovery.
- Instead, list the Polygate model IDs you want explicitly in Desktop's model list (`inferenceModels` in the third-party inference configuration), using the exact Polygate `model` string Polygate expects (for example `workbuddy/global:example` or a chain name). For gateway routing aliases, Desktop also supports mapping an alias to a Claude model with `behavesAs` (Desktop 4.29.0+) — see Anthropic's official [model configuration](https://claude.com/docs/third-party/claude-desktop/models.md) and [gateway docs](https://claude.com/docs/third-party/claude-desktop/gateway) for the exact `inferenceModels` schema of your Desktop version.
- Equivalent managed configuration keys if you deploy a profile rather than using the form: `inferenceProvider: "gateway"`, `inferenceGatewayBaseUrl: "http://127.0.0.1:4317"`, `inferenceGatewayApiKey: "pg_..."`, `inferenceGatewayAuthScheme: "bearer"`.

**Limitations to expect with non-Anthropic upstream models behind Polygate:**

- Polygate routes to whatever upstream models you choose (WorkBuddy, Z.ai, QwenWork, `auto`, etc.) — they are **not Claude models**. Desktop's system prompts and feature assumptions are designed for Claude, so behavior, tool-use reliability, effort/thinking controls and context windows depend on the upstream model you pick. Keep the model's context window and output limits in mind (same context guidance as in section 6).
- **Server-side Auto mode safety checks**: upstreams behind Polygate's chat translation do not return Anthropic's `safeguard_results` review fields. If Desktop sessions pause on Auto mode checks, turn off server-side Auto mode checks for the device or use **Manual** approval mode where Desktop prompts you directly.
- **Remote Control** and features requiring a claude.ai identity are unavailable on non-Anthropic gateway sessions. For **SSH sessions** from Desktop, the remote machine connects to the gateway URL itself — `127.0.0.1` then refers to the remote machine, and SSH allowlist/version requirements apply.
- `GET /api/oauth/usage` (Desktop's usage-limit display) is not implemented by Polygate; it is optional and ignored for static API keys.

### B. Use regular Claude Desktop with Polygate's MCP hub (tools, not model backend)

If you use the standard Claude Desktop app signed in to your claude.ai account and want **Anthropic's Claude model to stay the model**, Polygate integrates as an **MCP tool server**, not as a replacement chat endpoint.

Polygate runs an authenticated **MCP hub** on the same port as the dashboard at `/mcp`. It exposes the tools of MCP servers you add/import into Polygate (named `server__tool`), plus Polygate's own tools.

1. In Polygate's dashboard, open **MCP**, turn on the **MCP hub** toggle, and select a `pg_` client key in **Connect your AI client**.
2. Copy the **Claude Desktop** snippet from that panel, or add this to `claude_desktop_config.json` (requires Node.js/`npx` installed):
   - macOS path: `~/Library/Application Support/Claude/claude_desktop_config.json`
   - Windows path: `%APPDATA%\Claude\claude_desktop_config.json`

   ```json
   {
     "mcpServers": {
       "polygate": {
         "command": "npx",
         "args": [
           "-y",
           "mcp-remote",
           "http://127.0.0.1:4317/mcp",
           "--header",
           "Authorization:Bearer pg_your_client_key"
         ]
       }
     }
   }
   ```

   (`--header` value `Authorization:Bearer <key>` without a space after the colon is the exact format Polygate's own MCP connect panel generates, and is accepted by `mcp-remote`.) Replace the port if your Polygate **Overview** shows a different port, and use a reachable non-loopback URL if Desktop is on another machine. You can also point at one hub server only via `.../mcp/NAME`.
3. Restart Claude Desktop completely so it reloads `mcpServers`. Polygate's tools then appear in Desktop's tools menu.
4. For Claude Code MCP, the equivalent command is:

   ```bash
   claude mcp add --transport http polygate http://127.0.0.1:4317/mcp --header "Authorization: Bearer pg_your_client_key"
   ```
