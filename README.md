# VANTA Agent

A local autonomous development workspace for Windows 11 x64 built with **Rust**, **Tauri 2**, **TypeScript/Vite**, and **WebView2**.

VANTA Agent (internal crate name `giga-harness`) combines an interactive desktop agent UI (`giga-harness`) with a headless worker runtime (`giga-worker`) for safe, audited software engineering workflows, multi-provider LLM orchestration, computer/browser automation, and extensible plugins, hooks, and workflows.

---

## Key Features

- **Four Execution Modes:**
  - **Agent:** Autonomous file reading, patching, creation, git operations, and confirmed check/command execution.
  - **Plan & Review:** Read-only analysis, planning, and code inspection modes.
  - **Chat:** Pure conversational mode with file tools disabled.
- **Workspace Safety & Undo Journal:**
  - Strict workspace path boundary enforcement (blocks path escapes, Windows junctions, outside hard links, and sensitive filenames).
  - Transactional undo journal for file modifications, moves, and trash recovery.
  - Explicit confirmation gates for terminal check recipes and process-tree cancellation.
- **Multi-Provider AI Catalog:**
  - Supports **AI Studio**, **Developers (GigaChat)**, configurable **OpenAI-compatible** endpoints, and a built-in **local test provider** for offline UI verification.
  - Isolated per-profile API keys and chat history stored securely (no plaintext key persistence in task logs).
- **Computer Use, Vision & Browser Automation:**
  - Local window/monitor selection, screenshot capture, UI Automation (UIA) element inspection, and keyboard/mouse control.
  - Browser automation integration (requires Node.js in `PATH`).
- **Extensibility & Orchestration:**
  - Built-in support for **MCP** servers, **Plugins**, **Hooks**, **Workflows**, and sub-agent budget isolation.
  - Persistent SQLite store (`rusqlite`) with full history search and per-workspace project memory.
  - Customizable native themes (including VANTA Obsidian, Frost, Ceramic, Amber, and Core).

---

## Architecture

```text
VANTA-Agent/
├── src/                  # TypeScript + Vite frontend (UI, themes, orchestrator, provider catalog, command palette)
├── src-tauri/
│   ├── src/
│   │   ├── main.rs       # Tauri 2 desktop application entry point (giga-harness)
│   │   ├── bin/
│   │   │   └── giga-worker.rs  # Headless worker CLI/runtime (giga-worker)
│   │   ├── agent/        # Autonomous agent loop, budgets, and tool dispatch
│   │   ├── workspace/    # File I/O, undo journal, git views, path/junction guards
│   │   ├── provider/     # AI Studio, Developers, OpenAI-compatible & fixture providers
│   │   ├── store/        # SQLite persistence, profiles, history search, project memory
│   │   ├── computer/     # Windows UIA, screen capture, input automation
│   │   ├── extensions/   # Plugins, hooks, and workflow runtime
│   │   ├── browser.rs    # Browser automation bridge
│   │   ├── mcp.rs        # Model Context Protocol integration
│   │   └── vision.rs     # Image normalization and vision payload handling
│   └── tests/            # Rust integration & runtime test suites
├── docs/                 # Architecture, Security, User Guide, Worker API, Browser & Extensions docs
├── tests/                # Playwright end-to-end UI tests
└── tools/                # Desktop acceptance and performance measurement scripts
```

---

## Technology Stack

- **Desktop & Backend:** Rust (2021 edition), Tauri 2, Tokio, Reqwest, Serde, Rusqlite (bundled SQLite), `windows` / `windows-sys` (Win32 & UIA).
- **Frontend:** TypeScript 5.9, Vite 7, `@tauri-apps/api`, Inter & JetBrains Mono variable fonts.
- **Testing:** `cargo test` (140+ Rust unit/integration/runtime tests), Playwright (`@playwright/test`).

---

## System Requirements

- **OS:** Windows 11 x64 (WebView2 runtime installed).
- **Build Toolchain:**
  - Node.js 22+
  - Rust toolchain (`x86_64-pc-windows-msvc`)
  - Visual Studio Build Tools with C++ desktop development workload
  - Optional: Node.js in `PATH` for Browser Use features

---

## Installation & Build

Clone the repository and run the following commands in PowerShell from the repository root:

```powershell
# 1. Install frontend dependencies
npm.cmd ci

# 2. Type-check and build the frontend bundle
npm.cmd run build

# 3. Run the full Rust test suite
cargo test --locked --manifest-path src-tauri/Cargo.toml

# 4. Build the Windows NSIS installer and desktop binary
npm.cmd run tauri build -- --bundles nsis
```

### Running in Development

```powershell
npm.cmd run tauri dev
```

For isolated testing without touching your default profile (`%LOCALAPPDATA%\Giga Harness`), set `GIGA_HARNESS_PROFILE` to a custom absolute directory path before launching.

---

## AI Provider Configuration

1. Launch `giga-harness.exe` (or run `npm.cmd run tauri dev`).
2. Open **Settings → Providers**.
3. Choose one of the supported providers:
   - **AI Studio** or **Developers** (paste your API key and click **Connect**; models are fetched from the provider catalog).
   - **OpenAI-compatible** (configure base URL, API key, and model ID).
   - **Test Provider** (connects locally with deterministic responses — no API key required).
4. Select a project folder and choose **Agent**, **Plan**, **Review**, or **Chat** mode.

---

## Usage Examples

- **Autonomous Bug Fix:** Open a repository in **Agent** mode, describe the bug, and allow VANTA Agent to inspect files, apply minimal patches, and run project checks with confirmation.
- **Safe Code Review:** Switch to **Review** or **Plan** mode to analyze architecture or audit changes with zero write permissions.
- **Headless Worker:** Run `giga-worker.exe` for external/automated task execution (see [docs/WORKER.md](docs/WORKER.md)).

---

## Testing

```powershell
# Frontend typecheck & production build
npm.cmd run build

# Rust unit, runtime, and Phase 5 integration tests
cargo test --locked --manifest-path src-tauri/Cargo.toml

# Playwright browser UI tests (install Chromium first if needed)
npm.cmd exec -- playwright install chromium
npm.cmd test
```

---

## Roadmap & Known Limitations

- **Current Version:** `0.9.0-rc.1` (Release Candidate).
- **Platform Support:** Currently targets **Windows 11 x64** only due to native Win32/UIA and WebView2 integration.
- **Internal Crate Name:** The Cargo package and binary names currently remain `giga-harness` / `giga-worker` for backward compatibility with existing profiles and upgrade paths.
- See [ROADMAP.md](ROADMAP.md) and [CHANGELOG.md](CHANGELOG.md) for detailed release history and upcoming milestones.

---

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Security Model](docs/SECURITY.md)
- [User Guide](docs/USER.md)
- [Worker API](docs/WORKER.md)
- [Browser Use](docs/BROWSER.md)
- [Extensions, Plugins & Hooks](docs/EXTENSIONS.md)

---

## License

Licensed under the **Apache License, Version 2.0**. See [LICENSE](LICENSE) for details.
