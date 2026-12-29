<div align="center">

<img src="assets/readme/hero.png" alt="Polygate: your models, one endpoint. The dashboard's Overview and Routing pages." width="100%">

<p>
  <a href="https://github.com/B3hnamR/Polygate/releases/latest"><img src="https://img.shields.io/github/v/release/B3hnamR/Polygate?color=5c8374&label=release" alt="Latest release"></a>
  <a href="https://github.com/B3hnamR/Polygate/releases"><img src="https://img.shields.io/github/downloads/B3hnamR/Polygate/total?color=183d3d&label=downloads" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-183d3d" alt="AGPL-3.0 license"></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20Docker-94a3b8" alt="Platforms: Windows, Linux, Docker">
</p>

<h3>One local AI endpoint. Unified routing, pooled accounts, and clean exits.</h3>

<p>
  Polygate sits between your apps (Cursor, Claude Code, Codex, OpenCode, scripts) and multiple AI backends.<br>
  Everything runs locally on <code>http://127.0.0.1:4317</code> — with built-in workspaces for
  <a href="https://github.com/B3hnamR/AutoZcoder"><strong>Z.ai (AutoZCoder)</strong></a>,
  <a href="https://github.com/B3hnamR/AutoDeepAI"><strong>DeepAI Code (AutoDeepAI)</strong></a>,
  <strong>QwenWork</strong>, <strong>WorkBuddy</strong>, and <strong>Freebuff</strong>.
</p>

<p>
  <a href="#try-080-beta">🧪 Try 0.8.0-beta.3</a> ·
  <a href="#quick-start">🚀 Quick Start</a> ·
  <a href="#showcase">🖼️ Showcase</a> ·
  <a href="#connect-your-client">🔌 Client API</a> ·
  <a href="#built-in-providers--workspaces">🧩 Providers</a> ·
  <a href="#routing-exits--relays">🗺️ Routing &amp; Exits</a> ·
  <a href="#more-features">✨ More Features</a> ·
  <a href="#development">🛠️ Development</a>
</p>

<br>

<table>
  <tr>
    <td align="center" width="640">
      <br>
      <sub><strong>💎 SPONSORED BY</strong></sub><br><br>
      <a href="https://nexamodel.app/">
        <picture>
          <source media="(prefers-color-scheme: dark)" srcset="assets/readme/nexamodel-dark.png">
          <source media="(prefers-color-scheme: light)" srcset="assets/readme/nexamodel-light.png">
          <img src="assets/readme/nexamodel-light.png" alt="NexaModel" width="280">
        </picture>
      </a><br><br>
      <sub>Unified OpenAI &amp; Anthropic API gateway for Claude, GPT, Gemini, Grok &amp; DeepSeek — <a href="https://nexamodel.app/"><strong>nexamodel.app</strong></a></sub>
      <br><br>
    </td>
  </tr>
</table>

</div>

---

## ✨ Highlights

<table>
  <tr>
    <td width="33%" valign="top">
      <strong>🔌 Drop-in Local API</strong><br>
      OpenAI Chat Completions, Responses, Anthropic Messages, and MCP over one localhost endpoint with <code>pg_</code> client keys and per-key budgets.
    </td>
    <td width="33%" valign="top">
      <strong>⚡ <a href="https://github.com/B3hnamR/AutoZcoder">AutoZCoder</a> (Z.ai)</strong><br>
      Pooled ZCode accounts, token renewal, radial GLM-5.4 / GLM-5.3-Flash quotas, suspension retirement, Cloudflare mail worker, and claims.
    </td>
    <td width="33%" valign="top">
      <strong>🧠 <a href="https://github.com/B3hnamR/AutoDeepAI">AutoDeepAI</a> (DeepAI)</strong><br>
      32 models, PKCE login &amp; desktop import, Total Theos meters, machine ID rotation, check-in nonces, and 17-source Clean Proxy Routing.
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <strong>🧩 Multi-Pool Workspaces</strong><br>
      Dedicated top provider dock with sorted pools for <strong>QwenWork</strong> (Chromium batch signup + Temp.tf / TempMail.lol), <strong>WorkBuddy</strong>, and <strong>Freebuff</strong>.
    </td>
    <td width="33%" valign="top">
      <strong>🗺️ Smart Routing &amp; Exits</strong><br>
      Fallback chains, backup routes, Direct-off mode, Cloudflare WARP, Psiphon regions, Surfshark WireGuard, Verified Proxy Pool, and edge relays.
    </td>
    <td width="33%" valign="top">
      <strong>🤖 Agent &amp; 🔒 Security</strong><br>
      Embedded OpenCode 2.3.0 workspace with folder sessions &amp; one-click Undo, backed by an encrypted vault (<code>settings.vault</code>) and zero telemetry.
    </td>
  </tr>
</table>

> [!NOTE]
> Free tiers on OpenCode and Kilo are for evaluation and low-volume personal use. Add your own **Z.ai**, **DeepAI Code**, **QwenWork**, **WorkBuddy**, **Freebuff**, or **NexaModel** accounts — Polygate routes across them transparently.

<p align="center">
  <img src="assets/readme/flow.png" alt="Requests from your client flow through Polygate's model router and your chosen exit route to OpenCode, Kilo, Z.ai, DeepAI Code, QwenWork, WorkBuddy, or your own providers." width="100%">
</p>

---

<a id="showcase"></a>
## 🖼️ Showcase

<div align="center">
  <img src="assets/screenshots/showcase-overview.png" alt="Polygate Overview Dashboard" width="100%">
  <br><sub><b>Overview</b> — Base URL, default client key, live pool counters, 24h telemetry, and provider health</sub>
</div>

<br>

<details>
<summary><b>📸 More workspace screenshots (Z.ai, DeepAI, Routing Map, Coding Agent)</b></summary>

<br>
<table>
  <tr>
    <td width="50%" valign="top" align="center">
      <img src="assets/screenshots/showcase-zai.png" alt="Z.ai Workspace ported from AutoZCoder" width="100%"><br>
      <sub><b>Z.ai Workspace (<a href="https://github.com/B3hnamR/AutoZcoder">AutoZCoder</a>)</b> — Radial GLM-5.4 &amp; GLM-5.3-Flash meters, pool strategies, Mail Worker, and Doctor</sub>
    </td>
    <td width="50%" valign="top" align="center">
      <img src="assets/screenshots/showcase-deepai.png" alt="DeepAI Code Workspace ported from AutoDeepAI" width="100%"><br>
      <sub><b>DeepAI Code (<a href="https://github.com/B3hnamR/AutoDeepAI">AutoDeepAI</a>)</b> — Total Theos balance, Clean Proxy Routing, PKCE sign-in, and machine IDs</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top" align="center">
      <img src="assets/screenshots/showcase-routing.png" alt="Interactive Routing Map" width="100%"><br>
      <sub><b>Routing Map</b> — Visual pipeline linking clients, providers, shared routes, WARP, Surfshark, Psiphon, and proxy pools</sub>
    </td>
    <td width="50%" valign="top" align="center">
      <img src="assets/screenshots/showcase-agent.png" alt="Built-in Coding Agent" width="100%"><br>
      <sub><b>Coding Agent</b> — Workspace sessions, Ask-first / Full-access modes, model picker, and turn Undo</sub>
    </td>
  </tr>
</table>

</details>

---

<a id="quick-start"></a>
## 🚀 Quick Start

Pick your platform — everything binds locally by default on **`http://127.0.0.1:4317`**.

| Platform | Install / Run | Notes |
| :--- | :--- | :--- |
| **🪟 Windows** | Download `Polygate-<version>-Windows-x64.exe` (or **`-Full.exe`**) from [Releases](https://github.com/B3hnamR/Polygate/releases/latest) | Portable desktop app + tray + Compact view (`Ctrl+Shift+M`); **Full** bundles Agent, Python &amp; Chromium |
| **🐧 Linux** | `curl -fsSL https://raw.githubusercontent.com/B3hnamR/Polygate/main/install.sh -o install.sh && sudo bash install.sh` | systemd service, interactive `polygate` CLI manager, HTTPS setup |
| **🐳 Docker** | `git clone https://github.com/B3hnamR/Polygate.git && cd Polygate && docker compose up -d --build` | Persistent `/data` volume, Chromium + Playwright ready |

<a id="try-080-beta"></a>
### 🧪 Try `0.8.0-beta.3` from source (Windows PowerShell)

Test the latest beta right away **without losing your existing accounts, keys, or settings**:

**First-time run** *(clone, fetch pinned Bun `1.4.4`, install dependencies, build UI &amp; launch desktop)*:

```powershell
git clone https://github.com/B3hnamR/Polygate.git; cd Polygate; python scripts/fetch-bun.py; & "build/runtime/1.4.4/windows-x64/bun.exe" install; & "build/runtime/1.4.4/windows-x64/bun.exe" run build:ui; & "build/runtime/1.4.4/windows-x64/bun.exe" run desktop
```

**Update &amp; relaunch later** *(run inside your `Polygate` folder)*:

```powershell
git pull; & "build/runtime/1.4.4/windows-x64/bun.exe" run build:ui; & "build/runtime/1.4.4/windows-x64/bun.exe" run desktop
```

> [!TIP]
> Exit any running Polygate tray app first. Desktop mode automatically reuses your existing `%APPDATA%\polygate\state` vault, accounts, and client keys (requires **Git** and **Python 3**).

<details>
<summary><b>🪟 Windows: Portable exe variants, SmartScreen note &amp; data paths</b></summary>

1. Choose **Standard** (`Polygate-<version>-Windows-x64.exe`, lightweight) or **Full Bundled** (`Polygate-<version>-Windows-x64-Full.exe`, includes OpenCode 2.3.0 Agent engine, portable Python 3.12 with all 9 generator packages, and Playwright Chromium ready offline) from [Releases](https://github.com/B3hnamR/Polygate/releases/latest).
2. Open the EXE. The launcher shows extraction progress on first use and checks the cached files on later starts. Full needs about 2 GB for the extracted application in addition to the download. Keep the downloaded EXE for launching and repairing the app.
3. Follow **Welcome to Polygate** to choose a provider, discover models, test a request and connect your client. Press **Ctrl+K** to find pages, actions and settings or reopen **Setup wizard**. Press **Ctrl+/** for keyboard shortcuts. Choose **Comfortable**, **Compact** or **Dense** under **Settings** to adjust spacing. The tray shows gateway health and lets you pause or resume the gateway. Switch between full and compact windows from the tray or with **Ctrl+Shift+M**.
4. Open **Overview → Client configuration** and choose Claude Code, Cursor / OpenAI, OpenCode, Codex or cURL. Select a model, client key and terminal. The preview masks the key. Copied commands may contain the real key, so keep them private. For OpenCode and Codex, merge the configuration into your existing file and run the separate key command in the terminal that launches the client. **Test connection** sends a short gateway request and may use credits. It does not install or configure a client for you.

**Switching providers** — Select the provider name at the top of its sidebar. Desktop shortcuts **Ctrl+1** through **Ctrl+5** always open Z.ai, DeepAI, QwenWork, WorkBuddy and Freebuff in that order, even when the dock reorders itself. **Back to Polygate** returns to the original gateway page. On smaller screens, open **Provider menu** first.

**Managing accounts** — Filter by status or sort by quota, then use **Select accounts** to review and update several accounts. Select all applies to visible matches. Review the names and IDs before removing accounts. For a failed request, open **Requests → Recent errors** to check the provider, routing or a new message in Playground.

5. If startup stalls, check the tray and %LOCALAPPDATA%\Polygate\portable\startup.log. Exit Polygate from the tray before repairing. Hold **Shift** while opening the EXE, or run the EXE with --repair from PowerShell. A repair needs room for a second copy while files are verified. If the download itself is damaged, download it again.
6. The versioned cache lives in %LOCALAPPDATA%\Polygate\portable. Older builds used %LOCALAPPDATA%\Polygate\app. Your keys and settings are separate in %APPDATA%\Polygate\state (vault.key and settings.vault). Repair replaces application files only.
7. To launch at sign-in, open **Settings → Desktop app**, enable **Start with Windows**, and confirm. Optionally select **Start minimized** to start in the system tray at sign-in. Both options are off by default. Manual launches open the dashboard. If you move the portable EXE, disable startup first and enable it again from the new location.

> **Unsigned executable:** Windows SmartScreen may prompt before running. Every release publishes a `.sha256` file so you can verify the download checksum before running it.

</details>

<details>
<summary><b>🐧 Linux: Installer flags, v0.6.5 manual upgrade &amp; directories</b></summary>

- **Inspect first or automate:** run `sudo bash install.sh --check` to preview without changing anything, or `sudo bash install.sh --yes --https <domain|ip|proxy|custom|local|http>` for non-interactive setup.
- **Supported targets:** systemd + glibc Linux on x86-64 (Ubuntu 24.04/22.04, Debian 12, Fedora, Arch). ARM64 release tarballs are built per release, though hardware runtime verification on ARM64 has not been run yet.
- **Paths created:**
  - `/opt/polygate` — release files, binaries, sidecars
  - `/etc/polygate` — environment configuration (`polygate.env`)
  - `/var/lib/polygate` — encrypted vault, logs, `admin-password.txt`, and persistent Playwright Chromium cache (`ms-playwright`)
  - `/var/log/polygate-install.log` — installer diagnostics (with sensitive tokens redacted)

**Upgrading from v0.6.5?** The `update` command in v0.6.5 had a tarball extraction mismatch. Upgrade once using the installer (`--update`), which preserves all data, settings, and certificates, and `sudo polygate update` works normally afterwards:

```bash
curl -fsSL https://raw.githubusercontent.com/B3hnamR/Polygate/main/install.sh -o install.sh
sudo bash install.sh --update
```

</details>

<details>
<summary><b>🐳 Docker: Admin password &amp; HTTPS reverse proxy</b></summary>

1. Read the generated admin password inside the container:

   ```bash
   docker compose exec polygate cat /data/admin-password.txt
   ```

   Or set `POLYGATE_ADMIN_PASSWORD` in your environment before starting.
2. Put Polygate behind automatic TLS with `docker-compose.https.yml`:

   ```bash
   docker compose -f docker-compose.yml -f docker-compose.https.yml up -d
   ```

   Note: `PLAYWRIGHT_BROWSERS_PATH=/data/ms-playwright` is configured by default for Z.ai CAPTCHA/browser workflows.

</details>

---

<a id="connect-your-client"></a>
## 🔌 Connect Your Client

Open **Overview** (or **Keys**) to copy your Base URL and default `pg_` client key, then configure any OpenAI- or Anthropic-compatible client.

| Endpoint | Auth Header | Compatible Clients |
| :--- | :--- | :--- |
| `POST /v1/chat/completions` | `Authorization: Bearer pg_...` | Cursor, Continue, Open WebUI, OpenAI SDK |
| `POST /v1/responses` | `Authorization: Bearer pg_...` | Codex, OpenAI Responses SDKs *(no `previous_response_id`)* |
| `POST /v1/messages` | `x-api-key: pg_...` or `Bearer` | Claude Code, Anthropic SDKs |
| `POST /v1/messages/count_tokens` | `x-api-key: pg_...` or `Bearer` | Claude Code / Anthropic clients *(estimated `input_tokens`)* |
| `GET /v1/models` | `Authorization: Bearer pg_...` | Any client listing available model IDs |

Using **Claude Code** (CLI, VS Code or settings files) or **Claude Desktop** (third-party gateway or MCP hub)? See the step-by-step guide in **[docs/CLAUDE-CLIENTS.md](docs/CLAUDE-CLIENTS.md)**.

```bash
curl http://127.0.0.1:4317/v1/chat/completions \
  -H "Authorization: Bearer pg_your_key" \
  -H "Content-Type: application/json" \
  -d '{"model": "auto", "messages": [{"role": "user", "content": "Say hello"}]}'
```

<details>
<summary><b>📦 Model names, fallback chains, Python SDK &amp; per-key controls</b></summary>

- **Model IDs:**
  - `auto` / `auto:smart` / `auto:fast` — routes automatically across working models
  - Named fallback chains — chains of up to 8 ordered steps configured on the **Chains** page; pass the chain's **name** as `model` (not a comma-separated list) for automatic failover (`x-polygate-model`, `x-polygate-chain`, `x-polygate-skipped` response headers)
  - Provider-prefixed — `zai/glm-5.4`, `deepai/deepseek-v4.1-flash`, `qwenwork/<model>`, `workbuddy/global:<model>` or `workbuddy/cn:<model>`, `freebuff/<model>`, `kilo/kilo-auto/free`, `opencode/<name>`
- **Python SDK snippet:**

  ```python
  from openai import OpenAI

  client = OpenAI(base_url="http://127.0.0.1:4317/v1", api_key="pg_your_key")
  print(client.chat.completions.create(
      model="auto",
      messages=[{"role": "user", "content": "Say hello"}],
  ).choices[0].message.content)
  ```

- **Per-key limits &amp; testing:** Keys can enforce token budgets, RPM/TPM caps, expirations, and model allowlists. Use **Routing Preview** in the dashboard to inspect chain order without burning quota. See [docs/API.md](docs/API.md) *(present when generated locally)* or `GET /v1/models` for live model lists.

</details>

---

<a id="built-in-providers--workspaces"></a>
## 🧩 Built-in Providers & Workspaces

| Provider | What's Built In | Auth / Account Pool |
| :--- | :--- | :--- |
| **⚡ Z.ai (ZCode)** | Ported from [**AutoZCoder**](https://github.com/B3hnamR/AutoZcoder) — `GLM-5.4`, `GLM-5.3-Flash`, token_v2, mail &amp; claim pipeline | OAuth, `~/.zcode` import, `autozcoder-account` bundles, pooled rotation |
| **🧠 DeepAI Code** | Ported from [**AutoDeepAI**](https://github.com/B3hnamR/AutoDeepAI) — 32 models, Theos meters, Clean Proxy Routing | PKCE sign-in, DeepAI Code App import, API keys, Machine IDs |
| **☁️ QwenWork** | Native TypeScript pool, Chat &amp; Messages routing, batch Chromium signup &amp; isolated mail inbox | Browser PKCE login, Cloudflare Mail / Temp.tf / TempMail.lol, quota scheduling |
| **💼 WorkBuddy** | Native regional model discovery, credit tracking, daily check-in claim, and routed chat ([guide](docs/WORKBUDDY.md)) | Browser region auth, encrypted vault, weighted / round-robin / sequential / LRU pool (zero-credit accounts still serve `x0.00` models) |
| **🗂️ Freebuff** | Dynamic model catalog, Ed25519 device signing, hosted tools, Workspace Agent &amp; Device Worker v3 | Native browser CLI OAuth, Bearer PATs, Web Cookies, Freebucks &amp; streak tracking |
| **🆓 OpenCode Free** | Free endpoint with automatic tool-list trim fallback (`x-polygate-tools-trimmed`) | Per-IP daily allowance + verified proxy failover |
| **💸 Kilo Free** | Free endpoint (30m rate window, 2m single-model cooldown) + optional Kilo API key | Anonymous per-IP or optional API key |
| **💎 NexaModel (Sponsored)** | Preconfigured OpenAI &amp; Anthropic gateway ([nexamodel.app](https://nexamodel.app/)) for Claude, GPT, Gemini, Grok &amp; DeepSeek | One or more `nxm_` API keys (multi-key group support) |
| **🔑 Custom OpenAI** | Any OpenAI-compatible API (`/v1/chat/completions` or `/v1/responses`) | Bearer API key + custom base URL |
| **🖥️ OpenCode Server** | Local `opencode serve` process bridged into Polygate's router | Local server bridge |

<details>
<summary><b>⚡ Z.ai (ZCode) — Complete AutoZCoder Feature Set</b></summary>

Ported from **[AutoZCoder](https://github.com/B3hnamR/AutoZcoder)** with Polygate's pooled routing and live quota diagnostics:

- **Account pool &amp; rotation:** Multiple accounts via OAuth browser sign-in, local ZCode desktop (`~/.zcode` / `ZCODE_HOME`), or `autozcoder-account` bundles. Strategies: `drain_first`, `quota_aware`, `least_in_flight`, `lru`, and `round_robin` — plus **Single active** mode and model-weighted **Usable** selection.
- **Quotas &amp; radial meters:** Dedicated **Total `GLM-5.4` &amp; `GLM-5.3-Flash`** token counters across accounts plus per-account radial `<QuotaRing>` meters.
- **Session durability &amp; ban handling:** `token_v2` signup/refresh renewal, rotation of grants across plan check and claims, and confirmed Start Plan suspension retirement (excluded from pools and targeted by **Purge**, kept distinct from cooldowns or edge errors).
- **GLM-5.4 Reasoning &amp; Stream Resilience:** Optional per-gateway `glm54Reasoning` policy (`maxEffort`, `thinkingHistory`, independent `discussBeforeDiverging` &amp; `executionPacing` prompts — leaving `GLM-5.3-Flash` untouched), idle-read timeout (`upstreamReadTimeoutMs`), cancellation-safe retries, and client-gated OpenAI usage chunks.
- **Signup, Mail Worker &amp; Claims:** Manual signup, Auto Generate, pure Cloudflare REST Mail Worker deployment (preflight, account selector, 3-host MX delivery proof, safe delete confirmation, catch-all verification, custom domains), batch claims with Aliyun `captcha-mint` handling, Z.ai Signup Proxy Filter, and **Doctor** checks (`genenv`, Playwright Chromium, `xvfb`, Kilo sync).

</details>

<details>
<summary><b>🧠 DeepAI Code — Complete AutoDeepAI Feature Set</b></summary>

Ported from **[AutoDeepAI](https://github.com/B3hnamR/AutoDeepAI)** to serve DeepAI Code natively across Polygate routes:

- **32 curated models:** `deepseek-v4.1-flash`, `qwen-3.8`, `glm-5.3-flash`, `glm-5.4`, Claude/GPT/Muse tiers — served through Chat Completions, Responses, and Anthropic Messages with automatic desktop-shape fallback, context compaction (`192 KiB` default), and `X-DeepAI-Code-Proof`.
- **Auth &amp; Theos balances:** Browser PKCE OAuth (with manual callback paste), local DeepAI Code App import, or manual API keys. Header **Total Theos** readout, per-account radial Theos meters, and per-account **Machine ID** generation.
- **Protocol fidelity &amp; retries:** `/deepai_code` check-in with `X-DeepAI-Code-Check-In` nonce echo and transient 5xx retry on the same account.
- **DeepAI Clean Proxy Routing (`Fix Routing`):** Dedicated 2-stage validator fetching 17 public proxy sources — Stage 1 probes `/deepai_code/theos` (accepting non-proxy 400/404/429 responses properly), Stage 2 verifies a real chat turn before saving clean proxies.
- **Extension endpoints:** `/v1/audio/transcriptions`, `/v1/deepai/web_search`, `/v1/deepai/find_service`, `/v1/deepai/theos`, and `/v1/deepai/usage`.

</details>

<details>
<summary><b>☁️ QwenWork — Native Pool, Batch Signup &amp; Mail Providers</b></summary>

- **Auth &amp; scheduling:** Browser PKCE login with encrypted vault storage, sticky or round-robin failover, automatic cooldowns, and `qwenwork/*` model aliases across Chat &amp; Messages protocols.
- **Supervised batch signup:** Opens isolated fingerprinted Chromium windows (matched to reserved Direct, Proxy Pool, Psiphon, or Surfshark exits) with automatic email/code prefill and zero captcha bypass.
- **Isolated inbox providers:** Dedicated QwenWork inbox supporting Cloudflare Mail Worker, **Temp.tf**, and **TempMail.lol** (`v2`).
- **Credit-gated import:** Skips `0`-credit signups automatically before importing finished accounts into the active pool. See [docs/QWENWORK.md](docs/QWENWORK.md).

</details>

<details>
<summary><b>💼 WorkBuddy — Regional Accounts &amp; Scheduling</b></summary>

- **Regional browser sign-in:** Native TypeScript provider supporting regional discovery, encrypted account storage, and routed chat with no Python bridge.
- **Usage &amp; balances:** Tracks account quotas, credit history, and model availability with 30-day usage reporting.
- **Pool routing:** Supports weighted, round-robin, sequential and least-recently-used (LRU) scheduling alongside per-provider exit bindings. See [docs/WORKBUDDY.md](docs/WORKBUDDY.md).

</details>

<details>
<summary><b>🗂️ Freebuff — Native CLI Protocol, Catalog &amp; Device Worker</b></summary>

- **CLI protocol &amp; signing:** Native browser OAuth login with loopback proof server, Ed25519 device-bound request signatures, gzip request compression, and server-driven `GET /api/v1/freebuff/models` catalog rotation.
- **Economy &amp; hosted tools:** Live Freebucks (daily, wallet, monthly allowance), streak tracking, cloud-turn telemetry, read-only ads policy inspection, and hosted tool routes (`/v1/freebuff/tools/*`).
- **Device Worker v3 &amp; Workspace Agent:** Deterministic folder bindings, crash-safe receipt journals, `read_only` inspection tools, opt-in `full_tools`, and desktop workspace turns.

</details>

<details>
<summary><b>📋 Model Catalog, Live Probes &amp; Startup Behavior</b></summary>

- **Zero startup surprise:** Providers with verified public models load without external network calls on launch; live model discovery runs on demand when you refresh.
- **OpenCode Free fallback:** Some requests with large client tool schemas fail upstream; if retried with trimmed schema, Polygate adds `x-polygate-tools-trimmed: true` so you know why.

</details>

---

<a id="routing-exits--relays"></a>
## 🗺️ Routing, Exits & Relays

Open **Routing** to bind providers to individual or shared exits, set ordered backup routes, or disable **Direct connection** when your local IP is exhausted or blocked.

| Exit Route | How It Works | Platform Support |
| :--- | :--- | :--- |
| **🏠 Direct connection** | Uses your machine's IP (can be turned off cleanly per route) | All |
| **🧪 Verified proxy pool** | Two-stage scanner: fast HTTPS reachability -> live model test (DeepAI / OpenCode / Z.ai) | All |
| **🧼 DeepAI Clean Proxies** | Dedicated 17-source probe built specifically for `api2.deepai.org` | All |
| **☁️ Cloudflare WARP** | Local MASQUE HTTP/2 proxy (`usque`, port `40000+`, `8.8.8.8`/`9.9.9.9` DNS, handshake split) | Windows, Linux, Docker |
| **🌀 Psiphon** | Multi-country SOCKS tunnels (*Take turns* / *Stay on one*) | Windows, Linux x86-64 |
| **🦈 Surfshark WireGuard** | Uses your own WireGuard keys (`wireproxy 1.1.3`) across Surfshark locations | Windows x64, Linux amd64/arm64 |
| **🌐 Edge Relays** | Self-hosted relay functions on Vercel, Netlify, or Cloudflare Workers | All |

<details>
<summary><b>🧪 Verified Proxy Pool &amp; Multi-Provider Testing</b></summary>

1. **Find alive proxies** scans public lists or custom proxy feeds/links and checks general HTTPS reachability &amp; latency.
2. **Test alive pool** validates the surviving proxies against **DeepAI Code**, **OpenCode Free**, or **Z.ai** using an actual upstream request before attaching them to a provider route or standby pool.
3. Supports HTTP, HTTPS, SOCKS4, and SOCKS5 proxies without sending invalid plaintext HTTP to explicit TLS-to-proxy ports.

</details>

<details>
<summary><b>🛡️ WARP, Psiphon &amp; Surfshark Notes</b></summary>

- **Cloudflare WARP (`usque`, MIT):** Connects via MASQUE without changing your OS-wide network routes; only Polygate requests bound to WARP leave through it.
- **Psiphon (GPL-3.0):** Bundled for Windows and Linux x86-64 (not included on Linux ARM64). Can switch countries per request (*Take turns*) or hold one region (*Stay on one*).
- **Surfshark (`wireproxy 1.1.3`, ISC):** Requires your own Surfshark WireGuard credentials and outbound UDP port `51820`. Available on Windows x64 and Linux amd64/arm64.

</details>

<details>
<summary><b>🌐 Edge Relays Comparison (Vercel vs. Netlify vs. Cloudflare)</b></summary>

| Host | Streaming | Cold Pool Recycling | Best Used For |
| :--- | :--- | :--- | :--- |
| **Vercel** (Bun runtime) | Full SSE streaming | Fastest | OpenCode Free &amp; general streaming relays |
| **Netlify** | Buffered (`~30s` cap) | Moderate | Lightweight backup endpoints |
| **Cloudflare Workers** | Partial | Fast | Kilo Free &amp; custom backends *(cannot complete OpenCode's upstream TLS handshake)* |

Deploy any relay folder under **Relays**, paste its URL and secret into Polygate, and test before attaching it to a route.

</details>

---

<a id="more-features"></a>
## ✨ More Features

<details>
<summary><b>🤖 Built-in Coding Agent (OpenCode 2.3.0 Engine)</b></summary>

Run agentic coding sessions directly inside Polygate against any routed model (including `auto`, `Z.ai`, `DeepAI Code`, `QwenWork`, `WorkBuddy`, or `Freebuff`):

- **Pinned engine:** Verifies `@opencode-ai/core` / `opencode-ai` npm SHA hashes (pinned `2.3.0`, update only when intended).
- **Workspaces &amp; permissions:** Pick any local project folder per session, toggle between **Ask first** (approve edits/commands) and **Full access**, inspect live diffs in **Changes**, and track multi-step work in **Plan**.
- **Safety &amp; Undo:** Automatic pre-edit backups let you revert any turn cleanly without losing earlier context.

</details>

<details>
<summary><b>🔌 MCP Hub &amp; Local Tools</b></summary>

- **Server endpoint:** Point MCP clients to `http://127.0.0.1:4317/mcp` (or `/mcp/<name>`).
- **Built-in `polygate__*` tools:** Let connected agents query models, routing health, and gateway status.
- **Local vs. remote commands:** Add remote HTTP/SSE MCP servers from the dashboard UI, or register local stdio servers from a root shell on Linux:

  ```bash
  sudo polygate mcp list
  sudo polygate mcp add-local <name> -- <command> [args...]
  sudo polygate mcp on|off|remove <name>
  ```

</details>

<details>
<summary><b>🖥️ Linux Server Manager CLI &amp; HTTPS Setup</b></summary>

Run `sudo polygate` for the interactive terminal UI, or invoke subcommands directly:

```bash
sudo polygate status          # service state & health
sudo polygate info            # URLs, admin password path, HTTPS status
sudo polygate doctor          # full Linux / runtime / Playwright / exit diagnostics
sudo polygate password        # rotate dashboard admin password
sudo polygate https <mode>    # domain, IP TLS, custom cert, reverse proxy, or local HTTP
sudo polygate update          # upgrade to the latest GitHub Release safely
sudo polygate uninstall --yes [--purge]
```

Supported HTTPS modes: `domain` (automatic Let's Encrypt certificate for a domain name), `ip` (public IP certificate), `custom` (`--cert` and `--key`), `proxy` (reverse-proxy forwarding with `POLYGATE_TRUST_PROXY=1`), and `local` / `http`.

</details>

<details>
<summary><b>⚙️ Environment Variables, Backups, Alerts &amp; Themes</b></summary>

| Variable | Purpose | Default |
| :--- | :--- | :--- |
| `POLYGATE_PORT` / `POLYGATE_HOST` | Gateway HTTP bind port &amp; host | `4317` / `127.0.0.1` |
| `POLYGATE_DASHBOARD_PATH` | URL path prefix for the admin dashboard | `/` |
| `POLYGATE_STATE` | State directory (`settings.vault`, SQLite DB) | OS app data / `/var/lib/polygate` |
| `POLYGATE_ADMIN_PASSWORD` | Override initial / container admin password | Auto-generated |
| `POLYGATE_ALLOWED_HOSTS` | Comma-separated hostnames allowed via reverse proxy | Local hosts |
| `POLYGATE_TRUST_PROXY` | Number of trusted proxy hops (`1`, `2`, …) behind Nginx/Caddy | `0` *(off)* |
| `POLYGATE_COOKIE_SECURE` | Require HTTPS for admin session cookies | `false` *(auto under HTTPS)* |
| `POLYGATE_HTTP_PORT` / `POLYGATE_HTTPS_PORT` | Reverse-proxy public ports | `80` / `443` |
| `POLYGATE_HTTPS_STAGING` | Use Let's Encrypt staging CA while testing | `false` |

- **Usage &amp; retention:** Detailed request logs retain 7 days by default; daily aggregate token/request summaries retain 400 days.
- **Live telemetry &amp; offline resilience:** 30-minute speed/latency charts, 24h observed uptime, and automatic draft preservation on reconnect without replaying failed requests.
- **Backups:** Encrypted full vault exports or credential-free shareable config exports.
- **Alerts:** Send route failure, quota depletion, or recovery webhooks to Discord, Slack, or any JSON webhook endpoint.
- **Appearance:** 6 built-in themes (*Night sea*, *Mono*, *Graphite*, *Sand*, *Violet*, *High contrast*) synced with OS light/dark mode and Electron native window styling.
- **In-app Updates:** Checks GitHub Releases without auto-updating behind your back; Linux uses `sudo polygate update` and Windows displays the release download.

</details>

<details>
<summary><b>🔐 Privacy &amp; Local Security</b></summary>

- **Zero external telemetry:** Polygate never phones home or sends analytics; requests only leave through the providers, exits, and relays you enable.
- **Encrypted local storage:** Credentials, Cloudflare keys, Surfshark WireGuard configs, `pg_` keys, and Z.ai/DeepAI secrets are stored in `settings.vault` encrypted with `vault.key`.
- **Hardened local endpoints:** Sensitive secret disclosures (such as Z.ai generated account passwords) require authenticated local admin access and reject forwarded proxy headers.

</details>

---

## 🩺 Troubleshooting

<details>
<summary><b>⚠️ A model fails or keeps hitting rate limits</b></summary>

1. Open **Overview** -> **Recent failures** or **Logs** to see the exact upstream HTTP code and exit used.
2. Check **Routing** to verify the provider isn't stuck on an exhausted Direct IP — attach **WARP**, **Surfshark**, **Verified proxy pool**, or a **Relay** as a backup route.
3. For Z.ai or DeepAI Code, check their workspace account tabs: accounts marked **Retired / Suspended** (Z.ai) or `0 Theos` (DeepAI) won't serve requests; run **Refresh** or **Fix Routing** (DeepAI).

</details>

<details>
<summary><b>🔧 OpenCode client shows tool-list or schema errors</b></summary>

Some IDE clients send large tool schemas rejected by OpenCode Free. Polygate automatically retries with a trimmed tool list and stamps `x-polygate-tools-trimmed: true` on the response. If a workflow requires full untruncated tools, route that chain through `zai/glm-5.4`, `deepai/deepseek-v4.1-flash`, or your own OpenAI-compatible key.

</details>

<details>
<summary><b>🐧 Linux service, Chromium, or port issues</b></summary>

Run `sudo polygate doctor` to check port `4317`, `systemd` unit status, permissions under `/var/lib/polygate`, Playwright browser libraries (`ms-playwright`), `xvfb-run` availability, and exit binary health. On headless Linux servers, verify `PLAYWRIGHT_BROWSERS_PATH` points to `/var/lib/polygate/ms-playwright` (or `/data/ms-playwright` in Docker).

</details>

---

<a id="development"></a>
## 🛠️ Development

Requires **Bun 1.4.4** (or Node + `scripts/fetch-bun.py` for the pinned binary) and **Python 3** for sidecar helper scripts.

```bash
npm install
python scripts/fetch-wireproxy.py all
bun run check          # TypeScript + checks
bun test tests         # Full test suite
bun run dev            # Backend + Vite dashboard dev server
```

<details>
<summary><b>📁 Repository layout &amp; Windows / Linux production builds</b></summary>

| Directory | Contents |
| :--- | :--- |
| `backend/` | Bun HTTP gateway, protocol translators, Z.ai / DeepAI / QwenWork / WorkBuddy / Freebuff / OpenCode / Kilo adapters, Temp.tf / TempMail.lol, routers, WARP/Psiphon/Surfshark managers |
| `src/` | React + Vite dashboard UI (top provider dock, `Overview`, `Z.ai`, `DeepAI`, `QwenWork`, `WorkBuddy`, `Freebuff`, `Routing`, `Proxies`, `Agent`, `MCP`, `Keys`, `Settings`) |
| `desktop/` | Windows portable Electron wrapper, tray controller, single-instance guard |
| `resources/generator/` | Vendored Python Z.ai generator, claim, invite, proxy-pool, and GeoIP scripts |
| `install/` &amp; `scripts/` | Linux systemd setup, `polygate` CLI manager, binary/runtime fetchers, build scripts |
| `relays/` | Deployable edge relay templates for Vercel, Netlify, and Cloudflare Workers |
| `tests/` | Unit, protocol, packaging, provenance, and integration test suites |

**Building executables locally:**

- **Windows portable `.exe`:** Fetch pinned Bun (`python scripts/fetch-bun.py`), set `POLYGATE_BUN_RUNTIME` to `build/runtime/1.4.4/windows-x64/bun.exe`, set `CSC_IDENTITY_AUTO_DISCOVERY=false`, and run `bun run dist` (or `bun run dist:full` for the Full Bundled executable) -> outputs to `release\Polygate-<version>-<timestamp>\`.
- **Linux release tarball:** Run `bash scripts/build-linux.sh amd64` (or `arm64`).

</details>

---

## 📜 Credits & License

- **Z.ai / ZCode workspace &amp; generator pipeline:** ported from [**AutoZCoder**](https://github.com/B3hnamR/AutoZcoder).
- **DeepAI Code workspace, Clean Proxy Routing &amp; protocol bridge:** ported from [**AutoDeepAI**](https://github.com/B3hnamR/AutoDeepAI).
- **Bundled third-party runtimes &amp; tools:** Bun, OpenCode 2.3.0, Electron, usque (Cloudflare WARP), Psiphon, wireproxy (Surfshark WireGuard), Playwright — see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

Licensed under the [**GNU AGPL-3.0 License**](LICENSE).
