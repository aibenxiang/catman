# 系统架构与配置参考（Architecture）

> **English Summary:** The Rust daemon (`catman serve`) binds to `127.0.0.1:41080`, manages profile/state storage on disk, enforces proxy health checks via `sidecar/catman_sidecar.py`, and spawns either the Camoucat Python sidecar (`ws://`) or `fingerprint-chromium` (`http://127.0.0.1:<port>` CDP). CLI and Tauri GUI act as thin HTTP clients.

---

## 进程与数据流架构

```text
+--------------------+     +--------------------+     +-----------------------------+
| catman CLI         |     | Tauri 2 GUI        |     | Python / Playwright Client  |
| (thin HTTP client) |     | (pure HTML/JS +    |     | (catman_session.py /        |
|                    |     |  Rust reqwest proxy)|     |  detector_check.py)         |
+---------+----------+     +---------+----------+     +--------------+--------------+
          |                          |                               |
          +--------------------------+-------------------------------+
                                     |
                                     | HTTP (127.0.0.1:41080)
                                     | Authorization: Bearer <token>
                                     v
                        +------------+------------+
                        |  catman serve (axum)    |
                        |  RuntimeManager + Store |
                        +-----+-------------+-----+
                              |             |
        engine = "camoucat"   |             |  engine = "chrome"
                              v             v
       +----------------------+---+     +---+----------------------------+
       | Python Sidecar           |     | fingerprint-chromium 148       |
       | sidecar/catman_sidecar.py|     | (process_group=0, /json/version|
       | -> camoucat.launch_server|     |  polling, SIGTERM graceful stop|
       +-------------+------------+     +----------------+---------------+
                     |                                   |
                     v                                   v
      ws://127.0.0.1:<port>/camoucat           http://127.0.0.1:<port> (CDP)
```

---

## 默认端口、Token 与数据目录

| 项目 | 默认值 | 覆盖环境变量 | 说明 |
|---|---|---|---|
| Daemon 地址 | `http://127.0.0.1:41080` | `CATMAN_URL` | `catman serve --port <N>` 可指定监听端口，CLI/GUI/脚本读取 `CATMAN_URL` |
| Bearer Token 文件 | `~/.config/catman/token` | `CATMAN_TOKEN_FILE` | 首次启动 daemon 自动生成 32 字节随机 hex（64 字符），权限 `0600` |
| 数据根目录 | `~/Library/Application Support/catman`（macOS） | `CATMAN_DATA_DIR` | 由 `dirs::data_dir()/catman` 解析 |
| 配置 JSON | `<data_dir>/profiles/<id>.json` | — | 原子写 + `0600`；缺失 `engine` 字段的旧配置自动兼容为 `camoucat` |
| Camoucat 存储态 | `<data_dir>/state/<id>.json` | — | Playwright `storage_state` JSON，`0600` |
| Chrome 用户目录 | `<data_dir>/chrome-profiles/<id>/` | — | Chromium 原生 `--user-data-dir`，删除 profile 时连带清理 |
| 运行标记与临时启动配置 | `<data_dir>/.run/<id>.json`、`<id>.launch.json` | — | 运行标记带 PID、generation 与时间；daemon 重启清理残留标记（不等同于回收崩溃前遗留进程） |
| 引擎日志 | `<data_dir>/logs/<id>.log` | — | 追加侧车 stderr 或 Chrome stdout/stderr，创建/复用均为 `0600`；打开或写入失败会在 daemon stderr 发出警告并继续保留内存中的错误尾部 |
| 存储状态版本 | `<data_dir>/state/<id>.rev` | — | 每次 PUT / DELETE 递增，用于 storage-state 的 ETag/If-Match 条件写回 |

---

## 环境变量全表

| 变量名 | 默认值 | 作用范围 | 说明 |
|---|---|---|---|
| `CATMAN_URL` | `http://127.0.0.1:41080` | CLI / GUI / 脚本 | daemon 基地址 |
| `CATMAN_TOKEN_FILE` | `~/.config/catman/token` | Daemon / CLI / GUI / 脚本 | Bearer Token 文件路径 |
| `CATMAN_DATA_DIR` | `dirs::data_dir()/catman` | Daemon | 数据目录根路径 |
| `CATMAN_PYTHON` | `python3` | Daemon | 调用 `sidecar/catman_sidecar.py` 的 Python 解释器（建议指向自建 venv） |
| `CATMAN_SIDECAR` | `<repo>/sidecar/catman_sidecar.py` | Daemon | 侧车脚本路径覆盖 |
| `CATMAN_SIDECAR_BIN` | — | Daemon | 直接以二进制执行侧车（离线测试用 `tests/fake_sidecar.sh`） |
| `CATMAN_CHROME_BIN` | — | Daemon | 显式指定 Chrome 内核可执行文件（若设且不存在，直接报错不回退） |
| `CATMAN_CHROME_READY_TIMEOUT_MS` | `30000` | Daemon | Chrome `/json/version` 就绪轮询超时（毫秒） |
| `CATMAN_BIN` | — | GUI | GUI「启动 daemon」按钮优先查找的 `catman` 可执行文件路径（未设置时依次查 `~/.local/bin`、PATH、当前目录 `target/release`） |
| `CATMAN_DEV_ROOT` | — | GUI（仅源码开发） | 可选；指向含 `sidecar/catman_sidecar.py` 的源码根，用于 dev 模式启动 daemon 时设置工作目录 |
| `CATMAN_TEST_PROXY` | `socks5://127.0.0.1:1080` | 测试脚本 | `smoke_batch1.py` / `smoke_chrome.py` 默认代理覆盖 |

---

## 双引擎启动参数与生命周期对比

### 1. `camoucat` 引擎（默认）

1. 有代理时由 daemon 调用侧车 `proxy-check`（超时 20s）；`ok=false` 返回 `409 PROXY_UNREACHABLE`。
2. 写入临时启动配置 `.run/<id>.launch.json`（含由 daemon 分配的空闲端口、`preset`、`proxy_url`、`headless` 等）。
3. 侧车内部若存在 `proxy_url`，先用 `curl -x socks5h://... https://ipinfo.io/json` 获取出口 IP 字符串，再以 `geoip=<exit_ip>` 传入 `camoucat.server.launch_server`（绕过 `geoip=True` 在 SOCKS5 下的 SSL EOF 问题），并显式传入 `host="127.0.0.1"` 避免 macOS 默认监听 `[::1]`。
4. daemon 等待 stdout 打印 `READY {"ws":"ws://127.0.0.1:<port>/camoucat"}`（超时 90s），随后删除临时启动配置。
5. 停止时向侧车发送 `SIGTERM`（等待 ≤ 5s，超时向整个进程组发 `SIGKILL` 并最多再等 1s；仍未确认退出时返回 `500 STOP_FAILED`，不伪报已停止）。

### 2. `chrome` 引擎（`fingerprint-chromium` 148）

1. 有代理时同样执行 `proxy-check`（超时 20s）；失败返回 `409 PROXY_UNREACHABLE`。
2. 二进制解析顺序：`CATMAN_CHROME_BIN` → `<exe>/../engines/Chromium-148.app/Contents/MacOS/Chromium` → `<exe>/../../engines/...` → `$HOME/.local/share/catman/engines/Chromium-148.app/Contents/MacOS/Chromium`。
3. 组装参数（由纯函数 `build_chrome_launch_args` 生成）：

| 参数 | 值/规则 | 说明 |
|---|---|---|
| `--use-mock-keychain` | 固定开启 | 绕过 macOS Chromium Safe Storage 钥匙串弹窗 |
| `--password-store=basic` | 固定开启 | 与 `--use-mock-keychain` 配合以明文存储本地测试 Cookie |
| `--fingerprint=<seed>` | 非零 `u32` | 创建 profile 时自动抽取，支持 `redraw` 重抽 |
| `--fingerprint-platform=<os>` | `macos` / `windows` / `linux` | 与 profile `os` 一致 |
| `--fingerprint-platform-version=<ver>` | macOS 使用宿主真实版本（如 `27.3.0`）；模拟 Windows/Linux 用 `10.0.0` / `6.8.0` | 避免 UA-CH 与宿主/其他指纹信号不一致 |
| `--fingerprint-brand=Chrome` | 固定 `Chrome` | 对应 UA-CH 品牌信息 |
| `--fingerprint-brand-version=<ver>` | `148.0.7778.215` | 与锁定的 Chromium 二进制版本一致 |
| `--fingerprint-hardware-concurrency=<n>` | 宿主逻辑 CPU 核数（如 `14`） | 覆盖 seed 随机值，避免不真实核数 |
| `--disable-spoofing=gpu` | 固定开启（Chrome 144+） | 保留真实 GPU 字符串（如 `Apple M4 Pro`），避免种子把 GPU 名称改写 |
| `--timezone=<tz>` | 代理出口 `timezone` | 仅 `spoof_timezone_lang=true`、配置代理且 `proxy-check` 返回时区时传入 |
| `--lang=<lang>` | 出口国家映射（无代理固定 `en-US`） | 仅 `spoof_timezone_lang=true` 时传入；映射 `US→en-US`, `GB→en-GB`, `CA→en-CA`, `AU→en-AU`, `JP→ja-JP`, `KR→ko-KR`, `SG→en-US`, `DE→de-DE`, `FR→fr-FR`, `CN→zh-CN`, `TW→zh-TW`, `HK→zh-HK` |
| `--accept-lang=<lang>,<base>` | 如 `en-US,en` | 仅 `spoof_timezone_lang=true` 时与 `--lang` 联动传入 |
| `--proxy-server=<proxy_url>` | 代理地址 | 仅在配置代理时传入 |
| `--user-data-dir=<dir>` | `<data_dir>/chrome-profiles/<id>` | 每个 Chrome profile 独立持久化目录 |
| `--remote-debugging-port=<port>` | daemon 分配空闲端口 | 暴露 CDP：`http://127.0.0.1:<port>` |
| `--no-first-run` / `--no-default-browser-check` | 固定开启 | 跳过首次引导弹窗 |
| `--headless=new` | 仅 `headless=true` 时追加 | 新版无头模式 |
| 末尾位置参数 | 校验后的 `http/https` URL 列表或 `about:blank` | 来自 `POST /launch` 的可选 `url`（覆盖）或 profile 的 `start_urls` |

> `navigator.deviceMemory` 在 Chrome 148 中由 `--fingerprint` 种子决定（`{8,16,32}[seed % 3]`，无独立覆盖参数）；新建 Chrome profile 与 `redraw` 会自动按宿主内存档位选种，手动指定 `chrome_seed` 时由调用方保持一致。

> `spoof_timezone_lang` 默认 `false`：不传 `--timezone`/`--lang`/`--accept-lang`，并会清理 `Default/Preferences` 里上次 `--lang` 留下的 `intl.accept_languages` / `selected_languages`。开启后按代理出口模拟时区/语言；实测 fingerprint-chromium 148 在 YouTube 上约 45–50 秒会报 `ump.spsrejectfailure`，因此默认关闭以保 YouTube 播放。

4. 以 `process_group(0)` 启动进程，使用 `.no_proxy()` 客户端每 50ms 轮询 `GET http://127.0.0.1:<port>/json/version`（默认超时 30s）。
5. 末尾 URL 列表来自 `POST /launch` 的显式单个 `url`（覆盖），否则按 profile 的 `start_urls` 顺序传入；为空才回落 `about:blank`。Camoucat 原始 WebSocket 不自动导航，`catman_session.py` 在新 context 上按 `start_urls` 打开页面。
6. 停止时向主浏览器 PID 发送 `SIGTERM`（让 Chromium 正常刷新 Cookie SQLite 与 `localStorage`），超时 5s 再向整个进程组发送 `SIGKILL`。
