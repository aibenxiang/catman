# Security Policy

## 本地安全模型（Local Security Model）

`catman` 设计为**单机本地使用的工具**，默认安全边界如下：

1. **仅监听回环地址（Loopback Only）**：`catman serve` 固定绑定在 `127.0.0.1:<port>`（默认 `41080`），不对外网或局域网网卡监听。请勿通过反向代理将未加密的本地端口直接暴露给不可信网络。
2. **Bearer Token 鉴权与最小权限落盘**：除 `GET /v1/health` 外，所有 `/v1/*` 接口均强制校验 `Authorization: Bearer <token>`（使用常量时间比较，缺失或错误返回 `401` 空响应体）。Token 由 32 字节随机熵生成，以 `0600` 权限保存在 `~/.config/catman/token`（可通过 `CATMAN_TOKEN_FILE` 覆盖），且永不打印到 stdout 或日志。
3. **配置文件与会话状态权限**：Profile JSON、启动临时配置、`storage-state` 与 `.run` 标记均采用同目录临时文件 + `fsync` + `rename` 原子写入，并强制设为 `0600` 权限。
4. **代理 Fail-Closed 策略**：配置了 `proxy_url` 的 profile 在每次 `launch` 前都会执行出口连通性探测；探测失败时直接返回 `409 PROXY_UNREACHABLE` 并拒绝启动浏览器，防止在代理断开时以本机直连 IP 发起请求。
5. **GUI 密钥隔离**：Tauri GUI 仅在 Rust 后端内存中读取 Token 并注入本地 HTTP 请求头，绝不将 Token 暴露给前端页面脚本或日志；`reqwest::Client` 显式启用 `.no_proxy()` 防止本地流量被系统代理劫持。

## 报告漏洞（Reporting a Vulnerability）

如果你发现了安全问题（例如权限设置错误、路径穿越、命令注入、Token 泄露风险等）：

- 请在仓库中**新建 Issue** 简要描述问题与最小复现步骤；
- **切勿在 Issue、日志截图或 PR 中粘贴你的 `~/.config/catman/token`、代理账号密码、个人 Cookies 或真实出口 IP**；
- 若涉及高危本地提权或敏感细节，可先开一个不包含 exploit 载荷的占位 Issue 请求联系维护者。

## 合规与使用边界

请仅将 `catman` 用于管理自有账号的隔离环境或经过明确授权的自动化测试。详见 `README.md` 中的安全与合法使用声明。
