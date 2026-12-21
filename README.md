# catman

> 语言 / Languages: [中文](README.md) · [English](README.en.md) · [Esperanto](README.eo.md)

> 基于 **Camoucat (Firefox)** 与 **fingerprint-chromium (Chrome)** 双引擎的本地指纹浏览器配置管理器 —— 集 Rust 守护进程、REST API、CLI、Playwright/CDP 会话持久化与 Tauri 2 桌面 GUI 于一体。
>
> **English Summary:** `catman` is a local-first dual-engine fingerprint browser profile manager for macOS (arm64), written in Rust with a Python sidecar (`camoucat`) and native `fingerprint-chromium` support. It exposes a `127.0.0.1` Bearer-authenticated REST API, CLI, Playwright/CDP session helpers with automatic storage persistence, and a lightweight Tauri 2 desktop GUI.

> 🎬 视频介绍（AI 本相 EP18）：[自动化接口要付费？我们用 Agent 做了一个开源浏览器管理器](https://www.youtube.com/watch?v=q9vNCID8rrw)

---

## 核心特性（Features）

- **双引擎统一管理**：每个配置通过 `engine` 字段选择内核：
  - `camoucat`（默认，基于 Firefox / Camoucat）：通过 Python 侧车抽样并持久化指纹预设，暴露 Playwright WebSocket（`ws://127.0.0.1:<port>/camoucat`）。
  - `chrome`（基于 `fingerprint-chromium` 148 arm64）：由 Rust daemon 以独立进程组直接拉起，支持确定性 `chrome_seed` 与 CDP 端点（`http://127.0.0.1:<port>`）。
- **本地 REST API + CLI**：`catman serve` 在 `127.0.0.1:41080` 提供 `/v1/*` 接口，Token 以 `0600` 权限落盘于 `~/.config/catman/token`。CLI 与 GUI 均为薄客户端。
- **代理 Fail-Closed**：带代理的配置在 `launch` 前强制检测出口连通性与地域元数据（`proxy-check`）；代理不可达时返回 `409 PROXY_UNREACHABLE`，绝不回退直连启动。
- **跨重启会话持久化**：
  - `camoucat` 引擎通过 `GET/PUT/DELETE /v1/profiles/{id}/storage-state` 与 `scripts/catman_session.py` 自动保存并恢复 Cookie / `localStorage`。
  - `chrome` 引擎使用独立的 `<data_dir>/chrome-profiles/<id>/` 用户目录，结合优雅 `SIGTERM` 关闭实现原生 Cookie / `localStorage` 落盘。
- **检测站对照与稳定性回归**：内置 `scripts/detector_check.py`，支持一次性拉起多站点检测并执行两轮 `--compare` 稳定性比对。
- **轻量 Tauri 2 桌面 GUI**：零前端打包器（纯 HTML/CSS/JS），支持配置 CRUD、代理测速、启停控制、端点一键复制与存储清除。

---

## 架构概览（Architecture）

```text
自动化客户端 / 用户
  ├─ CLI:        catman profile new / launch / stop / status ...
  ├─ Tauri GUI:  catman-gui.app (纯静态前端 + Rust 薄代理)
  └─ Playwright:
        ├─ engine=camoucat → playwright.firefox.connect(ws://127.0.0.1:<port>/camoucat)
        └─ engine=chrome   → playwright.chromium.connect_over_cdp(http://127.0.0.1:<port>)
                                ▲
                                │ HTTP (127.0.0.1:41080, Bearer token)
                                ▼
                    catman serve (Rust / axum)
                      ├─ engine=camoucat → spawn $CATMAN_PYTHON sidecar/catman_sidecar.py
                      └─ engine=chrome   → spawn Chromium-148 (process_group=0, 轮询 /json/version)
```

---

## 前置依赖（Prerequisites）

- **操作系统**：macOS arm64（Apple Silicon）
- **Rust**：Cargo ≥ 1.78（`Cargo.lock` 使用格式 4；更高 MSRV 未单独验证）
- **Python**：≥ 3.11（锁定集在 macOS arm64 / CPython 3.14 上验证）。仓库的 `requirements.lock` 固定了 Camoucat 0.5.12、camoucore 0.8.3、Playwright 1.62.0 及其传递依赖；通过 `CATMAN_PYTHON` 指定解释器（`catman` 默认调用 `python3`）
- **Node.js**：≥ 18（**仅在从源码编译 Tauri GUI 时需要**，只使用 CLI / daemon / Playwright 时无需安装）
- **curl**：系统自带 `curl`（侧车 `proxy-check` 与 GeoIP 出口解析依赖）

---

## 快速开始（Quick Start）

> **English Summary:** Build `catman`, prepare at least one browser engine (Camoucat via Python venv or `fingerprint-chromium` binary), start the daemon with `catman serve`, create a profile, launch it, and connect via Playwright or the Tauri GUI.

### 1. 构建核心二进制与离线自检

```bash
cargo build --release
cargo test
```

### 2. 准备浏览器引擎（按需二选一或全装）

#### 引擎 A：Camoucat（默认引擎）

推荐创建独立 Python venv，避免污染系统 Python：

```bash
python3 -m venv .venv
source .venv/bin/activate
pip install -U pip
pip install -r requirements.lock
camoucat fetch

export CATMAN_PYTHON="$(pwd)/.venv/bin/python"
```

#### 引擎 B：Chrome（`fingerprint-chromium` 148）

> 本仓库**不分发**任何浏览器二进制文件，需从上游自行下载。

1. 前往 [`adryfish/fingerprint-chromium` Releases](https://github.com/adryfish/fingerprint-chromium/releases) 下载 **`148.0.7778.215`** 对应的 macOS arm64 安装包（`148.0.7778.215-1.1_macos.dmg`）。
2. 校验安装包 SHA-256（应为）：
   ```text
   b72f091e2e1a7583eed389c4b8e3534ed355e568af8c8bbf8fc30a25e23ca679
   ```
   ```bash
   shasum -a 256 148.0.7778.215-1.1_macos.dmg
   ```
3. 挂载 `.dmg`，将 `Chromium.app` 复制到以下任一默认搜索位置（保留 `Contents/MacOS/Chromium` 可执行权限）：
   - 推荐放入仓库根目录：`engines/Chromium-148.app`
   - 或全局目录：`$HOME/.local/share/catman/engines/Chromium-148.app`
   - 或通过环境变量显式指定：`export CATMAN_CHROME_BIN="/path/to/Chromium-148.app/Contents/MacOS/Chromium"`

   `catman` 按以下顺序查找 Chrome 内核（设置 `CATMAN_CHROME_BIN` 且文件不存在时直接报错 `500 ENGINE_NOT_FOUND`，不会静默回退）：
   1. `$CATMAN_CHROME_BIN`
   2. `<exe_dir>/../engines/Chromium-148.app/Contents/MacOS/Chromium`
   3. `<exe_dir>/../../engines/Chromium-148.app/Contents/MacOS/Chromium`
   4. `$HOME/.local/share/catman/engines/Chromium-148.app/Contents/MacOS/Chromium`

> **为什么 Chrome 启动参数必须包含 `--use-mock-keychain --password-store=basic`？**  
> 在 macOS 上，Chromium 默认会访问系统钥匙串中的 `Chromium Safe Storage` 来加密 Cookie 和凭据。以独立 `--user-data-dir` 无交互拉起多开实例时，会触发系统模态授权弹窗导致浏览器进程卡死。同时传入这两个参数可绕过系统钥匙串弹窗，配合优雅关闭（`SIGTERM`）正常落盘本地 Cookie。

### 3. 启动守护进程并创建配置

在终端 1 启动 daemon（若使用 `camoucat` 引擎，请确保同一终端已导出 `CATMAN_PYTHON`）：

```bash
export CATMAN_PYTHON="/path/to/venv/bin/python"
./target/release/catman serve --port 41080
```

在终端 2 操作 CLI（代理地址请替换为你的真实代理，以下使用占位符）：

```bash
# 查看状态
./target/release/catman status

# 新建 Camoucat 配置
./target/release/catman profile new --name work-ff --engine camoucat --os macos --proxy socks5://127.0.0.1:1080

# 新建 Chrome 配置
./target/release/catman profile new --name work-chrome --engine chrome --os macos --proxy socks5://127.0.0.1:1080

# 启动配置（返回 ws 或 cdp 连接地址）
./target/release/catman launch <profile_id>
```

### 4. 使用 Playwright 连接

使用内置会话助手（自动适配 `ws` / `cdp` 并在退出时保存 `storage_state`）：

```bash
$CATMAN_PYTHON scripts/catman_session.py <profile_id> --url https://example.com --stop-on-exit
```

或在 Python 脚本中直接复用 `open_session`：

```python
from scripts.catman_session import open_session

with open_session("<profile_id>", url="https://example.com", stop_on_exit=True) as sess:
    print(sess.engine, sess.page.title())
```

### 5. 编译与打开 Tauri GUI（可选）

```bash
cd gui
npm ci
npx tauri build
open src-tauri/target/release/bundle/macos/catman-gui.app
```

`catman-gui.app` 是**薄客户端，不打包 daemon、Python 侧车或浏览器内核**。启动前需让 `catman` 可通过 `CATMAN_BIN`、`~/.local/bin` 或 `PATH` 找到；daemon 仍需能按 `CATMAN_PYTHON` / `CATMAN_SIDECAR`（或其可执行文件邻近目录）定位 Camoucat 侧车。只在源码树内开发时才可额外设置 `CATMAN_DEV_ROOT` 指向仓库根。若未找到 daemon，GUI 会显示明确的启动错误，也可在终端手动运行 `catman serve --port 41080`。

---

## 已知限制（Known Limitations）

- **双引擎能力差异**：
  - `camoucat`（Firefox 内核）：通过 `storage_state` 持久化 Cookie 与 `localStorage`；`GET /v1/profiles/{id}/fingerprint` 返回的预设摘要可能与注入后的运行时值存在细微差异。
  - `chrome`（Chromium 内核）：依赖独立 `user-data-dir` 原生持久化；不支持 `camoucat` 的 Firefox preset 结构，`GET /v1/profiles/{id}/fingerprint` 返回 `chrome_seed` 与说明文本。
- **macOS WebGL 元数据不可伪造**：在 Apple Silicon macOS 上，`fingerprint-chromium` 仍会暴露宿主真实 GPU 渲染器信息（如 `Google Inc. (Apple)` / `ANGLE Metal Renderer: Apple M2`）。
- **Chromium 版本锁定 148**：`fingerprint-chromium` 的 150 版本未提供 macOS 构建包，当前锁定使用 `148.0.7778.215`。
- **ad-hoc 签名未公证**：自行下载的 `Chromium-148.app` 与本地编译的 `catman-gui.app` 默认采用 ad-hoc 签名，未经 Apple Developer 公证；若遇 Gatekeeper 拦截，需由用户按需自行处理或本地重签。
- **单机自用定位**：仅面向本地单机使用，不提供云同步、多用户鉴权或团队协作功能。
- **state 快照与原生浏览器数据不是同一份**：`DELETE /storage-state` 只删除 Camoucat 的 JSON 快照并推进版本（旧会话的 `If-Match` 回写会收到 `412`）；不会关闭运行中的浏览器，也不清除 Chrome 原生 `chrome-profiles/<id>/`。
- **start_urls 的生效范围**：Chrome 在 `launch` 时打开配置的 `start_urls`（显式请求 `url` 优先）；Camoucat 的原始 WebSocket 客户端需自行导航，`scripts/catman_session.py` 在新 context 上会打开这些起始 URL。
- **GUI 分发**：GUI 构建产物不自包含 daemon/sidecar/内核；分发或搬移 `.app` 时须同时提供这些外部依赖并配置路径。
- **检测脚本退出码**：`detector_check.py` 采样完整且一致为 `0`，完整采样但两轮有变化为 `2`，必需采样/检测站失败导致无法结论为 `3`（并标 `inconclusive`）。

---

## 安全与合法使用声明（Legal & Responsible Use）

> **English Summary:** `catman` is intended solely for isolated personal account management, browser compatibility testing, and authorized security/QA automation. It makes no guarantees regarding bypassing third-party anti-bot or risk-control systems. Users are solely responsible for complying with applicable laws and target website terms of service.

- 请**仅**将本工具用于管理您本人合法持有的账号隔离环境，或用于已获得明确书面授权的测试与研究。
- 本项目不提供任何“百分百过风控”或“绕过反作弊/反爬虫系统”的承诺；检测站结果仅反映特定时间点与特定环境下的指纹一致性观测。
- 使用本工具产生的任何法律责任与合规风险均由使用者自行承担。

---

## 文档索引（Documentation）

| 文档 | 内容说明 |
|---|---|
| [docs/overview.md](docs/overview.md) | 项目定位、双引擎模型与核心设计原则 |
| [docs/architecture.md](docs/architecture.md) | 端口/Token/数据目录、环境变量与双引擎参数全表 |
| [docs/cli-api.md](docs/cli-api.md) | CLI 命令与 REST API（`/v1/*`）完整参考手册 |
| [docs/cookbook.md](docs/cookbook.md) | `open_session`、CDP 连接、代理 fail-closed 与检测站对照实战 |
| [docs/limits.md](docs/limits.md) | 检测站实测基线数据、预期失败项与工程限制说明 |
| [docs/development-log.md](docs/development-log.md) | 开发过程、技术选型、踩坑记录与阶段总结 |
| [CHANGELOG.md](CHANGELOG.md) | 版本变更日志 |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 测试门禁与贡献指南 |
| [SECURITY.md](SECURITY.md) | 安全架构说明与漏洞报告方式 |

---

## 开源许可（License）

本仓库源代码采用 [MIT License](LICENSE) 开源（Copyright (c) 2026 catman contributors）。  
第三方集成组件及独立下载的浏览器引擎各自遵循其原始许可协议，详见 [NOTICE](NOTICE)。
