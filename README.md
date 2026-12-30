<div align="center">

<img src="assets/rust-hero.png" width="100%" alt="Polygate · Rust Edition — Your models. One local endpoint.">

**v2.0.0-beta.1** &nbsp; · &nbsp; Rust + Tauri &nbsp; · &nbsp; Windows desktop &nbsp; · &nbsp; Linux headless

[Quick start](#quick-start) &nbsp; / &nbsp; [Connect your client](#connect-your-client) &nbsp; / &nbsp; [Routing](#routing) &nbsp; / &nbsp; [Development](#development)

</div>

Polygate gives your editor, terminal and scripts one local API for multiple AI providers. Set up your client once, then switch models, compare responses and inspect requests in the dashboard.

> **Source beta** · There’s no v2 installer yet. The [original Electron edition](https://github.com/B3hnamR/Polygate/tree/main) remains available on `main`. The Windows source build uses a separate profile and port, so you can try it alongside your existing installation.

## Quick start

### Windows · PowerShell

**First run** — Open PowerShell in the folder where you want to keep the project. This command creates a new `Polygate-Rust` folder, builds the dashboard, runs storage checks and starts the desktop app.

<details>
<summary><strong>Build tools to install first</strong></summary>

- Git for Windows and Node.js 22.12+ with npm
- Stable Rust via rustup with the x64 MSVC toolchain
- Visual Studio 2022 Build Tools with **Desktop development with C++** and a Windows SDK
- CMake, Ninja, NASM, LLVM with libclang, and Perl
- Microsoft Edge WebView2 Runtime

Reopen PowerShell after installation. If Visual Studio is in a custom location, use its x64 Developer PowerShell. The first compilation downloads dependencies and takes longer than subsequent launches.

</details>

```powershell
git clone -b rust-v2 --single-branch https://github.com/B3hnamR/Polygate.git Polygate-Rust; if ($LASTEXITCODE -eq 0) { powershell -NoProfile -ExecutionPolicy Bypass -File .\Polygate-Rust\run.ps1 }
```

**Already cloned?** Run this from the project folder containing [run.ps1](run.ps1).

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\run.ps1
```

<details>
<summary><strong>Linux · Run the headless gateway</strong></summary>

Install Git, Node.js 22.12+ with npm, stable Rust, a C/C++ toolchain, pkg-config, CMake, Ninja, Perl, Clang and libclang. From a fresh directory, run the following in Bash.

```bash
git clone -b rust-v2 --single-branch https://github.com/B3hnamR/Polygate.git Polygate-Rust &&
cd Polygate-Rust &&
npm ci --ignore-scripts &&
npm run build:ui &&
POLYGATE_PROFILE="$HOME/.local/state/polygate-rust" cargo run --locked --manifest-path native/Cargo.toml --no-default-features -- serve
```

Open [the dashboard](http://127.0.0.1:14317) on the same machine. The gateway creates a private profile directory. If it already exists, it must belong to your user and have mode `0700`. Press Ctrl+C to stop.

</details>

## Connect your client

1. **Providers** — Enable a provider and sign in or add its credentials.
2. **Overview** — Select **Refresh models**. Choose an available model in **Playground** and send a short message. This makes a real provider request and may use quota.
3. **Your editor** — Copy the base URL and a Polygate client key from **Overview**. Use the exact model ID shown in **Models**, including its prefix.

| Client setting | Source build |
| :--- | :--- |
| OpenAI-compatible base URL | `http://127.0.0.1:14317/v1` |
| API key | Your Polygate client key |
| Models | `GET /v1/models` |
| OpenAI requests | `POST /v1/chat/completions` or `POST /v1/responses` |
| Anthropic requests | `POST /v1/messages` with the key in `x-api-key` |

<details>
<summary><strong>Troubleshooting the first connection</strong></summary>

- **No accounts after switching from Electron?** The Windows source profile lives in `%LOCALAPPDATA%\PolyGate-v2`. It starts separately from the original app. Leave your original profile in place.
- **The editor connects to the wrong version?** Check for port `14317`. If your client adds `/v1` automatically, enter only `http://127.0.0.1:14317`.
- **Empty model list?** Check the provider’s status and the client key’s allowed models. Refresh the catalog and inspect **Doctor**.
- **The build stops before the window opens?** Look for the first error in PowerShell. Check the build tools above and run [the startup script](run.ps1) again.

</details>

## Routing

<img src="assets/rust-routing.png" width="100%" alt="A request travels from your app through Polygate and the selected network route to a provider.">

Start with **Direct**. To give one provider a different network path, configure an exit in **Routing** and select it for that provider. Check **Requests** to see how a call was handled. Your editor keeps the same local URL.

| Where | What you can do |
| :--- | :--- |
| **Provider workspaces** | Manage accounts for Z.ai, DeepAI, QwenWork, WorkBuddy and Freebuff. |
| **Providers** | Configure OpenCode Free, Kilo Free or a custom compatible endpoint. |
| **Models & Chains** | Check model availability and set the order of fallback models. |
| **Playground** | Compare two models side by side or preview routing before sending. |
| **Routing** | Choose direct connections, proxies, relays or supported VPN exits. |
| **Usage & Requests** | Inspect latency, token usage and individual failures. |
| **MCP** | Connect tool servers and manage access. |

The gateway runs locally. Prompts still travel to your chosen upstream provider, and a relay can see the requests it forwards. Use routes you trust and keep client keys private.

## Development

The [Rust gateway](native/src/gateway/mod.rs) handles requests and routing. [Tauri](native/src/desktop/mod.rs) hosts the Windows desktop app. The [React dashboard](src/App.tsx) is compiled into static assets and embedded at build time. Normal gateway operation runs without a local Bun backend.

From the project root, check the dashboard and run the native contracts without opening the desktop app.

```sh
npm ci --ignore-scripts
npm run check:dashboard
npm run build:ui
cargo test --locked --manifest-path native/Cargo.toml --no-default-features --test native_contracts
```

---

<div align="center">

Sponsored by **[NexaModel](https://nexamodel.app/)**

[AGPL-3.0](LICENSE) &nbsp; · &nbsp; [Third-party notices](THIRD_PARTY_NOTICES.md) &nbsp; · &nbsp; [Report an issue](https://github.com/B3hnamR/Polygate/issues)

</div>
