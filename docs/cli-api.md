# CLI 与 REST API 参考手册

> **English Summary:** Complete reference for `catman` CLI commands and the local REST API (`/v1/*` on `127.0.0.1:41080`). Every endpoint except `GET /v1/health` requires `Authorization: Bearer <token>`.

---

## CLI 命令全表

可通过 `catman --help` 或各子命令 `--help` 查看实时帮助；CLI 默认连接 `$CATMAN_URL`（缺省 `http://127.0.0.1:41080`）并读取 `$CATMAN_TOKEN_FILE`（缺省 `~/.config/catman/token`）。

| 命令 | 参数与选项 | 说明 |
|---|---|---|
| `catman serve` | `[--port <PORT>]`（默认 `41080`） | 在前台启动守护进程，监听 `127.0.0.1:<port>` |
| `catman status` | 无 | 查询 `/v1/health`，打印版本号与运行中配置数 |
| `catman profile list` | `[--json]` | 列出全部配置（含 `engine`、`os`、`proxy`、运行状态、`ws`/`cdp`） |
| `catman profile new` | `--name <NAME>` `[--engine camoucat\|chrome]` `[--chrome-seed <N>]` `[--os macos\|windows\|linux]` `[--proxy <URL>]` `[--headless]` `[--spoof-timezone-lang]` `[--notes <TEXT>]` | 新建配置；`camoucat` 自动抽样 preset，`chrome` 自动抽取非零 `chrome_seed`；`spoof_timezone_lang` 默认 `false` |
| `catman profile show` | `<ID>` `[--json]` | 查看单个配置详情、存储状态与指纹摘要 |
| `catman profile edit` | `<ID>` `[--name ...]` `[--engine ...]` `[--chrome-seed ...]` `[--os ...]` `[--proxy ...]` `[--clear-proxy]` `[--headless true\|false]` `[--spoof-timezone-lang true\|false]` `[--notes ...]` `[--start-url <URL>]...` `[--clear-start-urls]` | 修改配置字段（运行中不可改 `engine` / `os` / `chrome_seed` / `proxy_url` / `spoof_timezone_lang`）；`--clear-start-urls` 与 `--start-url` 互斥 |
| `catman profile rm` | `<ID>` `[--force]` | 删除配置及其 `storage-state` / `chrome-profiles`；`--force` 先停后删 |
| `catman profile redraw` | `<ID>` | 重抽指纹（`camoucat` 重抽 preset；`chrome` 重抽 `chrome_seed`），运行中拒绝 |
| `catman profile state show` | `<ID>` | 输出已保存的 `storage_state` JSON |
| `catman profile state clear` | `<ID>` | 删除已保存的 `storage_state` 文件 |
| `catman launch` | `<ID>` `[--url <URL>]` `[--headless]` | 启动指定配置浏览器（带代理时先过 `proxy-check`） |
| `catman stop` | `<ID>` | 停止运行中的配置浏览器 |
| `catman proxy check` | `<URL>` | 检测代理连通性与出口 IP/国家/城市/时区/ASN/延迟；返回 `ok:false` 时 CLI 非零退出 |

---

## REST API 规范（`/v1/*`）

### 鉴权与错误格式

- **公开端点**：仅 `GET /v1/health` 无需鉴权。
- **受保护端点**：需携带请求头 `Authorization: Bearer <token>`；缺失或无效返回 **`401 Unauthorized` 且响应体为空**。
- **标准错误响应体**（非 401 的 4xx/5xx）：
  ```json
  {
    "error": {
      "code": "ERROR_CODE",
      "message": "human-readable details"
    }
  }
  ```

### 端点全表

| 方法与路径 | 请求体 | 成功响应 | 典型错误码 |
|---|---|---|---|
| `GET /v1/health` | — | `200` `{"version":"0.1.0","profiles_running":0}` | — |
| `GET /v1/profiles` | — | `200` `{"profiles":[...],"total":N,"warnings":[...]}` | `401` |
| `POST /v1/profiles` | `{"name","engine?","chrome_seed?","os?","proxy_url?","headless?","spoof_timezone_lang?","notes?","start_urls?"}` | `201` `Profile` JSON | `400 INVALID_NAME / INVALID_ENGINE / INVALID_OS / INVALID_CHROME_SEED` |
| `GET /v1/profiles/{id}` | — | `200` `Profile` 展开 + `has_storage_state` + `storage_state_updated_at` | `400 INVALID_ID`, `404 NOT_FOUND` |
| `PATCH /v1/profiles/{id}` | 部分更新字段 + `clear_proxy?: bool` | `200` 更新后的 `Profile` | `409 PROFILE_RUNNING`（运行中改 `engine`/`os`/`chrome_seed` 或改变 `proxy_url`/`spoof_timezone_lang`） |
| `DELETE /v1/profiles/{id}` | — | `204 No Content`（连带清理 state 与 chrome 目录） | `409 PROFILE_RUNNING`, `404 NOT_FOUND` |
| `GET /v1/profiles/{id}/fingerprint` | — | `200` Camoucat 返回 `{os,user_agent,platform,screen,webgl_renderer}`；Chrome 返回 `{engine,chrome_seed,note}` | `404 NOT_FOUND` |
| `POST /v1/profiles/{id}/preset/redraw` | — | `200` 重抽后的指纹摘要 | `409 PROFILE_RUNNING`, `500 SIDECAR_FAILED` |
| `POST /v1/profiles/{id}/launch` | 可选 `{}` 或 `{"url?","headless?"}` | `200` `{"ws":...,"cdp":...,"port":N,"pid":N,"attached":true?}`；无 `url` 时 Chrome 打开 `profile.start_urls`（显式 `url` 覆盖），Camoucat 将列表交给会话助手 | `400 INVALID_URL`, `409 PROXY_UNREACHABLE`, `500 ENGINE_NOT_FOUND / ENGINE_FAILED / SIDECAR_FAILED` |
| `POST /v1/profiles/{id}/stop` | — | `200` `{"stopped": true \| false}` | `404 NOT_FOUND`, `500 STOP_FAILED`（SIGKILL 后仍未确认退出） |
| `GET /v1/profiles/{id}/status` | — | `200` `{"running":bool,"ws":...,"cdp":...,"port":...,"pid":...,"last_error":...}` | `404 NOT_FOUND` |
| `GET /v1/profiles/{id}/storage-state` | — | `200` 原样 `application/json`，响应头 `ETag: "<revision>"`（404 也带当前 ETag） | `404 NO_STORAGE_STATE / NOT_FOUND` |
| `PUT /v1/profiles/{id}/storage-state` | `{"cookies":[...], ...}` JSON；可选 `If-Match: "<revision>"` | `204 No Content`；成功后 revision +1 | `400 INVALID_STORAGE_STATE`, `412 STORAGE_STATE_STALE`（旧会话快照已被清除/覆盖） |
| `DELETE /v1/profiles/{id}/storage-state` | — | `204 No Content`（幂等；推进 revision，旧 `If-Match` 回写将 412） | `404 NOT_FOUND` |
| `POST /v1/proxies/check` | `{"proxy_url":"socks5://..."}` | `200` `{"ok":bool,"exit_ip","country","region","city","timezone","org","latency_ms","error?"}` | `400 INVALID_PROXY_URL` |

### 关键响应示例

**启动 `camoucat` 配置（`POST /v1/profiles/{id}/launch`）**：
```json
{
  "ws": "ws://127.0.0.1:63941/camoucat",
  "port": 63941,
  "pid": 3491
}
```

**启动 `chrome` 配置（`POST /v1/profiles/{id}/launch`）**：
```json
{
  "ws": null,
  "cdp": "http://127.0.0.1:51717",
  "port": 51717,
  "pid": 16904
}
```

若配置已在运行，重复调用 `/launch` 直接附着并返回 `"attached": true`。写类生命周期操作（launch/stop/patch/redraw/delete 以及 storage-state 读写删）按 profile 串行化；进入关停阶段后新操作返回 `503 {"error":{"code":"SHUTTING_DOWN"}}`。

`catman_session.py` 读取 storage-state 时会保存 ETag 并在退出写回时发送 `If-Match`；若期间用户已清除或另一会话已更新快照，会收到 412，不会用旧会话覆盖新状态。该脚本保证保存、browser.close 与 stop 分别尝试执行，并用原始异常或首个清理异常报告失败。
