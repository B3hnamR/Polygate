# WorkBuddy in PolyGate

PolyGate implements a TypeScript provider and a React management page. It uses the public HTTP interface of [misakano7545/workbuddy2api-panel](https://github.com/misakano7545/workbuddy2api-panel). The panel runs separately. No Go source, executable, desktop account files or panel database are bundled.

## Connect

Use **Providers → WorkBuddy → Open WorkBuddy**, or find **WorkBuddy** in Ctrl+K. The header shortcut appears while the provider is enabled.

Enter the API base, such as `http://127.0.0.1:7863/v1`. The server root and a trailing `/panel/` also work. For a remote installation use its HTTPS address. On a server or in a container, localhost refers to the machine or container running the gateway. Use the panel's API key, distinct from a PolyGate client key. Saved provider keys use the existing settings vault.

**Load models** reads the panel catalog and account health without sending a model prompt. **Enable and import** saves the configuration, then refreshes the gateway catalog. **Disable WorkBuddy** stops new requests through the provider while retaining its settings. The panel remains independent.

## Feature inventory

The implementation follows the selected panel's public API in `internal/server/handler.go`. [PR #10](https://github.com/B3hnamR/Polygate/pull/10) at `dc1702b9` was reviewed for its catalog, provider and dashboard design. Its changes were not merged.

| Area | Available in PolyGate | Managed separately |
| --- | --- | --- |
| Models | Discover, search, filter CN and Global, import a selection, follow the catalog, inspect context limits, capabilities and reported prices | Panel aliases, hidden models, regional preference for bare names, promotion schedules and model-specific rules |
| Billing | Display reported multipliers, promotional labels, paid alternatives, and counts of low or empty accounts | Panel balance history, account-level allowances, reserves and credit tasks |
| Availability | Service readiness, healthy / total accounts, regional readiness, sign-in warnings, per-model capacity, gateway model checks and observed uptime | Panel login, account details, quota checks, pool selection, session affinity, concurrency, cooldowns and scheduling |
| Routing | PolyGate provider route selection, ordered routes, spreading, paused routes, chains and normal gateway fallback | The panel chooses the upstream account and its own outbound network connection |
| Conversation | PolyGate client protocols, streaming and buffered responses, model testing, Playground comparison and code examples | The panel applies its own prompt, reasoning and tool rules. PolyGate uses the chat completions adapter upstream |
| Monitoring | Requests, logs, token usage, latency and speed charts | Panel request history, operational alerts, account credit trends and optional Redis persistence |
| Other panel capabilities | No additional endpoints exposed by this adapter | Panel images, edits, video tasks, optional 3D, audio, embeddings, search, fetch and MCP remain separate |
| PR #10 differences | Regional model IDs, prices and explicitly selectable paid alternatives | Direct account enrollment, account bundles, automatic free-to-credit chain creation and image requests from the PR are outside this connector |

## Model selection and costs

`cn:example` and `global:example` are distinct upstream IDs. PolyGate adds its normal provider prefix. If an older custom provider already owns `workbuddy`, use the actual prefix shown on Models. Do not infer price from the model name or region. An unknown price does not mean free. The panel is authoritative for billing and promotions.

**Follow panel catalog** skips image/video generation entries and explicitly marked paid variants. Selecting a paid alternative changes to a fixed model selection. Ordinary catalog entries may also consume credits. Capacity checks read availability without sending a prompt. Playground, model checks and normal client requests can incur charges.

## API mapping

| Panel endpoint | Use |
| --- | --- |
| `GET /v1/models` | Read chat metadata, preserve exact IDs and refresh the selected catalog |
| `GET /healthz` | Read aggregate, allowlisted health fields. A 503 may still contain useful account counts |
| `GET /v1/capacity?model=…` | Inspect eligible and available accounts for one model |
| `POST /v1/chat/completions` | Send a chat completion through the normal PolyGate transport |

A malformed or empty catalog fails discovery before the last usable list is replaced. If health is unavailable, check the panel address and its health endpoint. A reverse proxy may expose only the API paths. When the panel is local the connection stays on loopback. Assigning a PolyGate route does not change how that panel itself reaches external services.
