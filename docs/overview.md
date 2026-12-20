# 项目概览（Overview）

> **English Summary:** `catman` is a single-machine, local-first multi-profile fingerprint browser manager. It unifies profile metadata, fail-closed proxy enforcement, fingerprint initialization, Playwright/CDP endpoint lifecycle, and session storage persistence behind a single Rust daemon (`127.0.0.1:41080`), CLI, and Tauri 2 GUI.

## 为什么做 `catman`

在本地自动化测试与多账号隔离场景中，直接脚本化管理浏览器通常面临四类碎片化问题：

1. **内核与协议割裂**：Firefox 系反指纹内核（如 Camoucat）通常提供定制的 Playwright WebSocket 启动器，而 Chromium 系（如 `fingerprint-chromium`）通过 CLI flags 与 CDP 暴露调试端口，调用方往往需要写两套启动与进程守护逻辑。
2. **代理断连风险**：若代理配置失效或临时不可达，普通浏览器启动器可能回退为本机直连 IP 发出请求，破坏隔离环境。
3. **跨重启状态易丢失**：临时上下文在浏览器进程退出后即销毁，Cookie 与 `localStorage` 需要稳定的落盘与回注机制。
4. **缺少轻量可观测入口**：既需要供脚本/AI Agent 编程调用的 REST API 与 CLI，也需要人手点击查看状态、测试代理与复制端点的轻量桌面壳。

`catman` 通过一个轻量 Rust 守护进程将上述能力收口为统一的本地控制面。

## 核心设计原则

- **单机回环 + 最小权限**：只监听 `127.0.0.1`，所有受保护接口校验 `0600` Bearer Token；配置与状态文件采用原子写（临时文件 + `fsync` + `rename`）与 `0600` 权限。
- **代理 Fail-Closed**：配置了 `proxy_url` 的配置在每次 `launch` 前必须通过出口连通性校验；不通则直接返回 `409 PROXY_UNREACHABLE`，绝不启动浏览器。
- **双引擎抽象一致**：无论是 `camoucat`（Python sidecar + `ws://`）还是 `chrome`（Rust 直拉 `Chromium-148` + `cdp`），对外都复用同一套 `profile`、`launch`、`stop`、`status`、`catman_session.open_session` 与 `detector_check.py` 工作流。
- **薄客户端分层**：CLI 与 Tauri GUI 不直接操作浏览器文件或进程，统一通过本地 REST API 与 daemon 通信，保证状态唯一真实源（Single Source of Truth）。

## 适用与不适用边界

- **适合**：单机自动化工作流、需要切换 Firefox/Chromium 内核的指纹一致性回归测试、带独立代理与持久登录态的本地浏览器环境管理。
- **不适合**：跨机器团队同步、无授权的数据抓取/绕过风控诉求、或高并发云端浏览器集群调度。
