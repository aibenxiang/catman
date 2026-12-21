# catman

> Languages: [English](README.en.md) · [中文](README.md) · [Esperanto](README.eo.md)

A local dual-engine fingerprint browser profile manager for macOS (arm64): a Rust daemon, REST API, CLI, Playwright/CDP session persistence, and a Tauri 2 desktop GUI, built on **Camoucat (Firefox)** and **fingerprint-chromium (Chrome)**.

`catman` is local-first and built for agent-friendly automation. It exposes a `127.0.0.1` Bearer-authenticated REST API, CLI commands, Playwright/CDP session helpers with automatic storage persistence, and a lightweight Tauri 2 desktop GUI.

> 🎬 Video (AI 本相 EP18, Chinese): [自动化接口要付费？我们用 Agent 做了一个开源浏览器管理器](https://www.youtube.com/watch?v=q9vNCID8rrw)

---

## Features

- **Unified dual-engine management**: each profile selects its engine with the `engine` field:
  - `camoucat` (default, Firefox/Camoucat-based): samples and persists fingerprint presets through a Python sidecar and exposes a Playwright WebSocket (`ws://127.0.0.1:<port>/camoucat`).
  - `chrome` (`fingerprint-chromium` 148 arm64): launched directly by the Rust daemon in an isolated process group, with a deterministic `chrome_seed` and a CDP endpoint (`http://127.0.0.1:<port>`).
- **Local REST API + CLI**: `catman serve` listens on `127.0.0.1:41080` and serves `/v1/*`; the token is stored at `~/.config/catman/token` with `0600` permissions. Both CLI and GUI are thin clients.
- **Proxy fail-closed**: profiles with a proxy run `proxy-check` before `launch` to verify connectivity and geo metadata; an unreachable proxy returns `409 PROXY_UNREACHABLE` and never falls back to a direct connection.
- **Session persistence across restarts**:
  - The `camoucat` engine saves and restores cookies/`localStorage` through `GET/PUT/DELETE /v1/profiles/{id}/storage-state` and `scripts/catman_session.py`.
  - The `chrome` engine uses an isolated `<data_dir>/chrome-profiles/<id>/` user directory and graceful `SIGTERM` shutdown so Chromium flushes native cookies/`localStorage`.
- **Detector comparison and stability checks**: `scripts/detector_check.py` visits multiple detector sites and supports a two-round `--compare` stability check.
- **Lightweight Tauri 2 desktop GUI**: no frontend bundler (plain HTML/CSS/JS), with profile CRUD, proxy checks, start/stop, one-click endpoint copy, and storage clearing.

---

## Architecture

```text
Automation client / user
  ├─ CLI:        catman profile new / launch / stop / status ...
  ├─ Tauri GUI:  catman-gui.app (static frontend + thin Rust proxy)
  └─ Playwright:
        ├─ engine=camoucat → playwright.firefox.connect(ws://127.0.0.1:<port>/camoucat)
        └─ engine=chrome   → playwright.chromium.connect_over_cdp(http://127.0.0.1:<port>)
                                ▲
                                │ HTTP (127.0.0.1:41080, Bearer token)
                                ▼
                    catman serve (Rust / axum)
                      ├─ engine=camoucat → spawn $CATMAN_PYTHON sidecar/catman_sidecar.py
                      └─ engine=chrome   → spawn Chromium-148 (process_group=0, poll /json/version)
```

---

## Prerequisites

- **Operating system**: macOS arm64 (Apple Silicon)
- **Rust**: Cargo ≥ 1.78 (`Cargo.lock` uses format 4; a higher MSRV has not been separately verified)
- **Python**: ≥ 3.11 (the locked set was verified on macOS arm64 / CPython 3.14). `requirements.lock` pins Camoucat 0.5.12, camoucore 0.8.3, Playwright 1.62.0 and their transitive dependencies; choose the interpreter with `CATMAN_PYTHON` (`catman` defaults to `python3`)
- **Node.js**: ≥ 18 (**only needed to build the Tauri GUI from source**; not required for CLI/daemon/Playwright)
- **curl**: system `curl` (used by the sidecar `proxy-check` and GeoIP exit lookup)

---

## Quick Start

Build `catman`, prepare at least one engine (Camoucat via Python venv or the `fingerprint-chromium` binary), start the daemon with `catman serve`, create a profile, launch it, then connect with Playwright or the Tauri GUI.

### 1. Build the core binary and run offline checks

```bash
cargo build --release
cargo test
```

### 2. Prepare a browser engine (one or both)

#### Engine A: Camoucat (default)

Use a dedicated Python venv to avoid polluting system Python:

```bash
python3 -m venv .venv
source .venv/bin/activate
pip install -U pip
pip install -r requirements.lock
camoucat fetch

export CATMAN_PYTHON="$(pwd)/.venv/bin/python"
```

#### Engine B: Chrome (`fingerprint-chromium` 148)

> This repository **does not distribute** any browser binaries. Download them from upstream.

1. Go to [`adryfish/fingerprint-chromium` Releases](https://github.com/adryfish/fingerprint-chromium/releases) and download the macOS arm64 package for **`148.0.7778.215`** (`148.0.7778.215-1.1_macos.dmg`).
2. Verify the SHA-256 checksum (expected):
   ```text
   b72f091e2e1a7583eed389c4b8e3534ed355e568af8c8bbf8fc30a25e23ca679
   ```
   ```bash
   shasum -a 256 148.0.7778.215-1.1_macos.dmg
   ```
3. Mount the `.dmg` and copy `Chromium.app` to any default search location (keep executable permission on `Contents/MacOS/Chromium`):
   - Recommended inside the repository: `engines/Chromium-148.app`
   - Or global location: `$HOME/.local/share/catman/engines/Chromium-148.app`
   - Or set explicitly: `export CATMAN_CHROME_BIN="/path/to/Chromium-148.app/Contents/MacOS/Chromium"`

   `catman` searches in this order (if `CATMAN_CHROME_BIN` is set but missing, it fails with `500 ENGINE_NOT_FOUND` and never silently falls back):
   1. `$CATMAN_CHROME_BIN`
   2. `<exe_dir>/../engines/Chromium-148.app/Contents/MacOS/Chromium`
   3. `<exe_dir>/../../engines/Chromium-148.app/Contents/MacOS/Chromium`
   4. `$HOME/.local/share/catman/engines/Chromium-148.app/Contents/MacOS/Chromium`

> **Why Chrome needs `--use-mock-keychain --password-store=basic`**: on macOS, Chromium accesses the system keychain entry `Chromium Safe Storage` to encrypt cookies and credentials. Launching an isolated `--user-data-dir` non-interactively triggers a modal system dialog and blocks the browser. Passing both flags avoids the keychain dialog, while graceful shutdown (`SIGTERM`) flushes local cookies.

### 3. Start the daemon and create profiles

Start the daemon in terminal 1 (if using Camoucat, export `CATMAN_PYTHON` in this terminal):

```bash
export CATMAN_PYTHON="/path/to/venv/bin/python"
./target/release/catman serve --port 41080
```

Use the CLI in terminal 2 (replace the proxy with your own; placeholders are used below):

```bash
# Status
./target/release/catman status

# Create a Camoucat profile
./target/release/catman profile new --name work-ff --engine camoucat --os macos --proxy socks5://127.0.0.1:1080

# Create a Chrome profile
./target/release/catman profile new --name work-chrome --engine chrome --os macos --proxy socks5://127.0.0.1:1080

# Launch a profile (returns ws or cdp endpoint)
./target/release/catman launch <profile_id>
```

### 4. Connect with Playwright

Use the built-in session helper (handles `ws`/`cdp` and saves `storage_state` on exit):

```bash
$CATMAN_PYTHON scripts/catman_session.py <profile_id> --url https://example.com --stop-on-exit
```

Or reuse `open_session` directly in Python:

```python
from scripts.catman_session import open_session

with open_session("<profile_id>", url="https://example.com", stop_on_exit=True) as sess:
    print(sess.engine, sess.page.title())
```

### 5. Build and open the Tauri GUI (optional)

```bash
cd gui
npm ci
npx tauri build
open src-tauri/target/release/bundle/macos/catman-gui.app
```

`catman-gui.app` is a **thin client**: it does not bundle the daemon, Python sidecar, or browser binaries. Before starting it, make `catman` available via `CATMAN_BIN`, `~/.local/bin`, or `PATH`; the daemon still needs to locate the Camoucat sidecar through `CATMAN_PYTHON` / `CATMAN_SIDECAR` (or the executable’s neighboring directories). `CATMAN_DEV_ROOT` can be set to the repository root only when developing inside a source checkout. If the daemon is not found, the GUI shows a clear startup error; you can also run `catman serve --port 41080` manually.

---

## Known Limitations

- **Engine capabilities differ**:
  - `camoucat` (Firefox): persists cookies and `localStorage` via `storage_state`; the preset summary returned by `GET /v1/profiles/{id}/fingerprint` may differ slightly from runtime values after injection.
  - `chrome` (Chromium): relies on an isolated `user-data-dir` for native persistence; it does not support Camoucat’s Firefox preset format, and `GET /v1/profiles/{id}/fingerprint` returns `chrome_seed` plus explanatory text.
- **WebGL metadata cannot be spoofed on macOS**: on Apple Silicon macOS, `fingerprint-chromium` still exposes the host GPU renderer (such as `Google Inc. (Apple)` / `ANGLE Metal Renderer: Apple M2`).
- **Chromium pinned to 148**: `fingerprint-chromium` 150 has no macOS build; the project is pinned to `148.0.7778.215`.
- **ad-hoc signature, not notarized**: downloaded `Chromium-148.app` and locally built `catman-gui.app` are ad-hoc signed and not Apple Developer notarized; handle Gatekeeper prompts or re-sign locally as needed.
- **Single-user local tool**: no cloud sync, multi-user auth, or team collaboration.
- **state snapshots are not native browser data**: `DELETE /storage-state` only deletes the Camoucat JSON snapshot and advances its revision (a stale session’s `If-Match` write returns `412`); it does not close a running browser or clear Chrome’s native `chrome-profiles/<id>/`.
- **Scope of `start_urls`**: Chrome opens the configured `start_urls` at `launch` (an explicit request `url` takes precedence); raw Camoucat WebSocket clients must navigate themselves, while `scripts/catman_session.py` opens these URLs for a fresh context.
- **GUI distribution**: GUI builds do not bundle the daemon/sidecar/engine; when distributing or moving `.app`, provide those dependencies and configure paths.
- **Detector script exit codes**: `detector_check.py` returns `0` when samples are complete and identical across rounds, `2` when complete but changed, and `3` when required samples or detector sites fail and the result is `inconclusive`.

---

## Legal & Responsible Use

- Use this tool **only** to manage isolated profiles for accounts you legally own, or for testing and research for which you have explicit written authorization.
- This project makes no promise of “passing every risk-control system” or “bypassing anti-bot/anti-crawler systems”; detector results only describe fingerprint consistency observed at a particular time and environment.
- Users bear all legal and compliance responsibility for their use of this tool.

---

## Documentation

| Document | Contents |
|---|---|
| [docs/overview.md](docs/overview.md) | Positioning, dual-engine model, and core design principles |
| [docs/architecture.md](docs/architecture.md) | Ports/token/data directories, environment variables, and engine argument tables |
| [docs/cli-api.md](docs/cli-api.md) | Complete CLI and REST API (`/v1/*`) reference |
| [docs/cookbook.md](docs/cookbook.md) | `open_session`, CDP connections, proxy fail-closed, and detector comparisons |
| [docs/limits.md](docs/limits.md) | Measured detector baselines, expected failures, and engineering limits |
| [docs/development-log.md](docs/development-log.md) | Development process, technology choices, pitfalls, and milestones |
| [CHANGELOG.md](CHANGELOG.md) | Release history |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Test gates and contribution guide |
| [SECURITY.md](SECURITY.md) | Security architecture and vulnerability reporting |

---

## License

Repository source code is licensed under the [MIT License](LICENSE) (Copyright (c) 2026 catman contributors).  
Third-party components and separately downloaded browser engines remain under their original licenses; see [NOTICE](NOTICE).
