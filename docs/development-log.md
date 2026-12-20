# 开发过程与技术结论（Development Log）

> **English Summary:** Engineering log of `catman` from initial engine selection through 4 implementation batches and icon design, documenting verified test/benchmark milestones, pitfalls resolved, and project conclusions.

---

## 阶段演进记录

### 阶段 0：技术选型（商业方案 402 闸 → 自建双引擎控制面）

在项目启动前，曾评估现成的免费版商业指纹浏览器客户端（如 Donut），实测发现其免费版存在接口/额度付费墙拦截（HTTP `402`），难以作为本地自动化工作流的长期底座。因此决定转向**完全本地开源技术栈**：

- 控制面采用 **Rust（`axum` + `tokio` + `clap`）**，提供高可靠进程管理、本地 REST API 与独立二进制 CLI；
- 浏览器引擎首期选定开源 **Camoucat（Firefox 内核）** 配合 Python 侧车；后期进一步引入 **`fingerprint-chromium`（Chrome 148 arm64 原生内核）** 形成双引擎能力。

### 批 1：Rust 核心守护进程 + Python 侧车 + CLI

- **交付架构**：单 crate `catman`（`config` / `models` / `storage` / `sidecar` / `server` / `cli`）+ `sidecar/catman_sidecar.py`。
- **关键实现**：
  - 仅监听 `127.0.0.1:41080`，`0600` Bearer Token 鉴权（401 空响应体）；
  - 同目录临时文件 + `fsync` + `rename` 原子写 `0600` 配置文件，列表容错跳过损坏 JSON 并返回 `warnings`；
  - 代理启动前 `fail-closed` 检查（`409 PROXY_UNREACHABLE`）；
  - 纯离线假侧车 `tests/fake_sidecar.sh` 驱动 5 项 Rust 集成测试全部通过；真机 `smoke_batch1.py` 验证两次启动指纹（UA/屏幕尺寸）完全一致。

### 批 2：Tauri 2 桌面 GUI

- **交付架构**：`gui/` 独立 Tauri 2 工程（未修改批 1 的单 crate 结构），前端采用纯静态 HTML/CSS/JS（零打包器、零外部 CDN）。
- **关键实现**：
  - Rust 后端作为薄壳 REST 代理，token 仅驻留内存注入请求头，`reqwest` 显式 `.no_proxy()`；
  - 2 秒状态轮询 + 快照对比防止打断弹窗输入；支持断连黄条一键拉起 daemon、代理检测、配置 CRUD 与端点复制。
- **构建产物**：macOS `.app` 包体积约 `11.23 MiB`（批 3/4 微调后约 `11.25 MiB`），实机截屏验证深/浅色渲染与轮询联动正常。

### 批 3：Cookie / 存储持久化 + 检测站对照

- **交付内容**：
  - daemon 新增 `/v1/profiles/{id}/storage-state`（`GET` / `PUT` / `DELETE`）及 CLI `profile state show/clear`，集成测试增至 **6 项全绿**；
  - 新增 `scripts/catman_session.py`（`open_session` 上下文管理器）自动采集与回写 `storage_state`；
  - 新增 `scripts/smoke_storage.py` 验证跨 `stop`/重启后 Cookie（`exp=v1`）与 `localStorage.k=v1` 保留；
  - 新增 `scripts/detector_check.py` 支持 8 个公开检测站 + `--compare` 两轮稳定性对比。
- **实测数据（开发机 Camoucat）**：`iphey = Trustworthy`、`sannysoft failed_count = 1 / 57`（仅 `Chrome (New)` 缺失）、两轮对比 `stable = true`。

### 批 4：`engine = "chrome"`（`fingerprint-chromium` 148 集成）

- **交付内容**：
  - `Profile` 兼容扩展 `engine`（默认 `"camoucat"`）与 `chrome_seed: Option<u32>`；
  - 纯函数 `build_chrome_launch_args` 组装跨 OS 平台版本号、出口国家→语言映射、代理、时区与 macOS 钥匙串绕过参数；
  - daemon 以 `process_group(0)` 直拉 Chromium，`.no_proxy()` 轮询 `/json/version`，`stop` 先向主 PID 发 `SIGTERM` 等待落盘；
  - `catman_session.py`、`detector_check.py` 与 Tauri GUI 全面兼容 `cdp` 分支。
- **门禁与实测（开发机 Chrome）**：
  - Rust 离线集成测试从 5 → 6 → **9 项全绿**；
  - `smoke_chrome.py` 验证 UA（`Chrome/148.0.0.0`）、UA-CH（`platformVersion = "15.2.0"`）、`navigator.webdriver = false` 以及 Cookie/localStorage 跨重启保留；
  - `detector_check.py --compare` 实测 `iphey = Trustworthy`、`sannysoft failed_count = 0 / 57`、`stable = true`。

### 审计整改轮：生命周期一致性、脚本可靠性与发布卫生

- **生命周期**：launch / stop / patch / redraw / delete 与 storage-state 读写按 profile 串行化；启动中的 profile 不能被删除或改为漂移代理；daemon 关闭会阻止新操作、等待已接纳 launch 并停止。
- **进程与清理**：Camoucat 使用独立进程组，`draw-preset` / `proxy-check` 超时统一 kill + wait；停止无法确认退出时返回 `STOP_FAILED`；运行标记带 PID + generation，只清理匹配项。删除 profile 遇到派生目录清理失败会保留可重试状态。
- **会话与报告**：storage-state 增加单调 revision 与 `ETag`/`If-Match`；清除快照后旧会话回写得到 412。`catman_session.py` 的保存、close、stop 分别执行，保留主体异常；`detector_check.py` 把缺失/报错采样判为 `inconclusive`（退出 3），报告以 `0600` 写入并对代理 userinfo 脱敏。
- **GUI / 输入 / 分发**：GUI 丢弃切换 profile 后的旧详情回调、清除快照前二次确认、去除非运行期可见的编译期仓库路径回退并优先查找 `~/.local/bin/catman`；Chrome 启动传全部 `start_urls`，会话助手在新建 context 打开它们；`gui/package-lock.json` 指向官方 npm registry。
- **验证基线**：新增生命周期竞态、关闭 in-flight、marker 代次、storage-state 412、超时进程组回收与 CLI 等 Rust 用例，离线集成测试 **17 项**；新增 Python mock 单测 **7 项**；均不依赖真实浏览器或外网。发布元数据补齐 `requirements.lock`、Cargo ≥1.78 / lockfile v4 说明与 `NOTICE` 许可范围。

### Chrome 指纹一致性修正

- Chrome 启动参数现在使用宿主真实 macOS 版本、逻辑 CPU 核数，并传入 `--fingerprint-brand-version=148.0.7778.215`；同时加 `--disable-spoofing=gpu`，避免 seed 把 `Apple M4 Pro` 改成 `Apple M4`。
- `navigator.deviceMemory` 在 Chrome 148 由 seed 决定；测试 profile 选用产生 32 GB 档位的 seed 后，实测 `hardwareConcurrency=14`、`deviceMemory=32`、GPU `Apple M4 Pro`、`platformVersion=27.3.0`、UA-CH 完整版本 `148.0.7778.215`，并在同一视频上连续播放超过 30 秒。
- 新建 Chrome profile 与 `redraw` 不再随机抽 seed，而是读取宿主物理内存并按 `seed % 3` 选择 `{8,16,32}` 对应档位；实测新建 profile 自动得到 `deviceMemory=32`、且 `hardwareConcurrency=14`、GPU 与 UA-CH 保持一致。
- 新增 per-profile `spoof_timezone_lang`（默认 `false`）：默认不传 `--timezone`/`--lang`/`--accept-lang` 并清理上次 `--lang` 持久化的 `intl.accept_languages`/`selected_languages`，实测既有 profile 在 60 秒测试中连续播放不报错；`true` 时恢复代理时区/语言模拟（fp148 上 YouTube 约 45–50 秒仍会触发 `ump.spsrejectfailure`）。

### 图标设计（Candidate A 方案）

- 采用「经典旋转弧外圈 + 白间隔环 + 中心双半脑（左暖珊瑚有机脑回 / 右冷青蓝机械电路）」的 **Candidate A** 构图；
- 通过 `scripts/build_app_icon.py` 生成带 macOS Squircle 透明圆角的 `icon/final/master_1024.png`、`icon/final/catman.icns` 及 Tauri 全套多尺寸图标。

---

## 踩坑清单（Lessons Learned）

1. **Playwright `launchServer` 在 macOS 默认监听 IPv6 `::1`**
   - 不显式指定 `host` 时，`ws://127.0.0.1:<port>` 连接会报 `ECONNREFUSED`。通过在侧车传入 `host="127.0.0.1"` 解决。
2. **Camoucat `geoip=True` 配 SOCKS5 代理会触发 SSL EOF**
   - `camoucat` 内部使用 `requests-socks` 探测出口 IP 时易出现 SSL 握手失败。改为由侧车先通过 `curl -x socks5h://... https://ipinfo.io/json` 获取出口 IP 字符串，再作为 `geoip=<ip>` 传入 `launch_server`。
3. **`storage_state` 需要由自动化连接方主动写回**
   - Camoucat 的 `launch_server` 模式下，浏览器关闭并不会自动将 Playwright context 状态落盘到 daemon；必须通过 `catman_session.open_session`（或在退出前调用 `context.storage_state()` 并 `PUT /storage-state`）才能实现跨重启持久化。
4. **macOS 上 Chromium 首次无交互启动会弹出系统钥匙串授权框**
   - 使用独立 `--user-data-dir` 时，Chromium 默认尝试读取/写入系统 «Chromium Safe Storage»，在无人值守场景下会弹出模态窗口阻塞进程。必须同时传入 `--use-mock-keychain --password-store=basic`。
5. **Chrome `stop` 直接杀整个进程组会丢失 Cookie**
   - 若直接向整个进程组发 `SIGTERM` 或 `SIGKILL`，Chromium Network Service 尚未把 SQLite Cookie 刷盘即被终止。改为先向主浏览器 PID 发 `SIGTERM`，等待最多 5 秒优雅退出后再兜底进程组 `SIGKILL`。
6. **`GET /v1/profiles/{id}/fingerprint` 摘要 ≠ 完整运行时指纹**
   - 该接口返回的是配置静态摘要（Camoucat 从 preset 提取关键字段，Chrome 返回 `chrome_seed` 与提示）；实际浏览器运行时的完整环境值（如代理注入后的时区/语言、macOS 宿主 WebGL 等）应以运行时探针或 `detector_check.py` 实测为准。
7. **生命周期只锁“已登记 running”会漏掉启动窗口**
   - 子进程从 spawn 到 READY 最长等待 90 秒；期间若只查 running map，删除/修改/再次启动可能交错并让旧启动回写复活已删 profile。写操作必须用 per-profile 生命周期锁覆盖整个启动/变更/停止过程，并在获得锁后重新读取配置；关闭时先阻塞新操作，再等待已接纳启动。
8. **比较两轮空结果不等于“稳定”**
   - 若两轮都因检测站超时或字段缺失返回空值，直接比较相等会误报 `stable: true`。先判定必需字段有效且检测站无错误，否则输出 `inconclusive` 并非零退出；报告写盘用私有权限并对代理凭据脱敏。
9. **快照清除后旧会话仍可能写回**
   - 清除 `storage-state` 不会关闭运行中的会话；若会话退出时无条件 PUT，会复活已清除的 Cookie。用 revision ETag + `If-Match` 做条件写回，冲突返回 `412 STALE`，让旧会话明确失败而非默默覆盖。

---

## 结论（Conclusions）

### 这个项目证明了什么
1. 用 **Rust 单二进制守护进程 + 薄壳客户端（CLI / Tauri GUI / Python Helper）** 完全可以稳定统管架构迥异的 Firefox（sidecar/WebSocket）与 Chromium（原生进程组/CDP）双引擎。
2. 通过 `proxy-check` fail-closed 机制、确定性种子/预设落盘以及优雅停止流程，单机环境可以实现跨重启高一致性的指纹与会话状态持久化（两轮对比 `stable = true`）。
3. 借助纯离线假侧车与假进程脚本（`tests/fake_sidecar.sh` + `CATMAN_CHROME_BIN`），可以在不分发数百 MB 浏览器二进制的前提下保持核心逻辑的高覆盖自动化测试。

### 适合谁用 / 不适合什么场景
- **适合**：需要本地化、可编程（REST/Playwright/CLI）且兼顾桌面可视化管理的多配置浏览器用户、QA 自动化工程师与独立开发者。
- **不适合**：需要云端多节点编排、团队账号共享与权限审计、在 macOS 上强求伪装非 Apple WebGL 硬件指纹的场景，以及任何期望“开箱绕过商业风控”的用途。

### 下一步路线（Roadmap）
- **macOS arm64 自编/定制 Chrome 内核**：在 `fingerprint-chromium` 或 Chromium 源码层面研究 macOS Metal/WebGL 元数据覆盖与版本升级（跟进 150+ macOS 构建）。
- **更多引擎适配**：利用现有 `engine` 字段扩展更多浏览器内核或无头运行时。
- **macOS 应用签名与公证**：为 `catman` CLI 与 `catman-gui.app` 增加 Apple Developer 签名与 Notarization 流水线，消除 Gatekeeper 拦截。
- **可选的加密导出与团队同步**：在不破坏单机零依赖原则的前提下，探索加密 Profile 导入/导出包格式。
