# 使用手册（Cookbook）

> **English Summary:** Practical recipes for `catman_session.open_session`, connecting to Chrome via CDP, running multi-site fingerprint & `--compare` stability checks with `detector_check.py`, and verifying fail-closed proxy behavior.

---

## 1. 用 `catman_session.open_session` 自动持久化会话

`scripts/catman_session.py` 封装了完整的「按需启动 → 连接 Playwright（自动识别 `ws` 或 `cdp`）→ 注入/复用上下文 → 退出保存 `storage_state` → 可选停止进程」生命周期。

### Python 代码示例

```python
from scripts.catman_session import open_session

profile_id = "<your-profile-id>"

with open_session(profile_id, url="https://example.com", stop_on_exit=True) as session:
    print("engine:", session.engine)
    print("title:", session.page.title())
    # 在页面上执行操作，Cookie 与 localStorage 会在退出 with 块时自动保存
    session.page.evaluate("() => localStorage.setItem('demo', '1')")
```

### 直接通过命令行调用

```bash
$CATMAN_PYTHON scripts/catman_session.py <profile_id> \
  --url https://example.com \
  --stop-on-exit
```

> **注意**：`camoucat` 引擎若不通过 `open_session` 或手动调用 `PUT /v1/profiles/{id}/storage-state`，直接 `stop` 后不会自动留存临时 context 的 Cookie；`chrome` 引擎除 `storage_state` 同步外，还会由 `<data_dir>/chrome-profiles/<id>/` 原生保存浏览数据。

---

## 2. Chrome 引擎直接通过 CDP 连接

若你希望自己管理 Playwright 连接而不经过 `catman_session.py`：

1. 启动 Chrome 配置：
   ```bash
   ./target/release/catman launch <chrome_profile_id>
   # 输出示例：{"ws":null,"cdp":"http://127.0.0.1:51717","port":51717,"pid":16904}
   ```
2. 使用 `chromium.connect_over_cdp` 连接并复用默认上下文 `browser.contexts[0]`（这样才能直接继承 `--user-data-dir` 中的原生 Cookie 与存储）：
   ```python
   from playwright.sync_api import sync_playwright

   with sync_playwright() as pw:
       browser = pw.chromium.connect_over_cdp("http://127.0.0.1:51717")
       try:
           context = browser.contexts[0] if browser.contexts else browser.new_context()
           page = context.new_page()
           page.goto("https://example.com", wait_until="domcontentloaded")
           print(page.evaluate("() => navigator.userAgent"))
       finally:
           browser.close()
   ```
3. 任务结束后调用 `./target/release/catman stop <chrome_profile_id>`，使 Chromium 通过 `SIGTERM` 优雅刷新磁盘存储。

---

## 3. 使用 `detector_check.py --compare` 做指纹与稳定性对照

`scripts/detector_check.py` 会收集本地 JS 指纹探针（UA、屏幕、时区、语言、WebGL、Canvas/Audio 哈希、WebRTC ICE 候选、5 种常见字体）、`ipinfo.io` 出口信息以及 8 个公开检测站页面结果，并在 `reports/` 下生成 `.json` 与 `.md` 报告。

```bash
$CATMAN_PYTHON scripts/detector_check.py <profile_id> --compare --out-dir reports
```

- `--compare` 会连跑两轮（轮间自动 `stop_on_exit=True` 重启浏览器），比对 10 项关键字段：
  `ua`, `screen`, `tz`, `lang`, `languages`, `webglVendor`, `webglRenderer`, `canvasHash`, `audioHash`, `ip`
- 两轮数据完整且全部一致时返回 `exit 0` 且报告标记 `stable: true`；数据完整但任意字段跨重启漂移则返回 `exit 2` 并列出 `changed_fields`。
- 若必需字段缺失/为空、采样报错或任一检测站失败，则判为 `inconclusive`（`stable: false`）并以 `exit 3` 退出；`integrity` 与 `unavailable_fields` 会列出缺口，不能用空结果的“一致”当作稳定证据。
- 报告文件以 `0600` 写入；`proxy_url` 中的 userinfo 会替换为 `***@host`。报告可能包含出口 IP 等诊断数据，仍按私有材料保管。

---

## 4. 代理检查与 Fail-Closed 验证

在创建或修改配置前，可以先单独验证代理连通性与出口地理信息：

```bash
./target/release/catman proxy check socks5://127.0.0.1:1080
```

若代理不可达（例如指向未监听端口 `socks5://127.0.0.1:1`），尝试启动该配置会被 daemon 拦截并返回 `409 PROXY_UNREACHABLE`：

```text
error: HTTP 409 Conflict [PROXY_UNREACHABLE]: proxy unreachable: ...
```

---

## 5. 常用 Smoke 脚本

在准备好本地引擎与可用代理后，可通过 `CATMAN_TEST_PROXY` 指定代理运行端到端验证脚本（脚本执行完毕会自动清理临时创建的 profile）：

```bash
export CATMAN_PYTHON=/path/to/venv/bin/python
export CATMAN_TEST_PROXY=socks5://127.0.0.1:1080

# Camoucat 基础能力与指纹一致性
$CATMAN_PYTHON scripts/smoke_batch1.py --headless

# Cookie / localStorage 跨重启持久化
$CATMAN_PYTHON scripts/smoke_storage.py --headless

# Chrome (fingerprint-chromium) 启停、UA-CH 与原生持久化
$CATMAN_PYTHON scripts/smoke_chrome.py
```
