# Contributing to catman

感谢对 `catman` 的关注！欢迎提交 Issue、Bug 报告与 Pull Request。  
Thanks for your interest in contributing to `catman`!

## 开发门禁（Quality Gates）

提交代码前，请确保在仓库根目录通过以下本地检查（公开门禁仅依赖 Rust 与 Python ≥3.11 标准库，不强制要求下载完整浏览器内核）：

### 1. Rust 构建与离线集成测试

```bash
cargo build --release
cargo test --offline --locked
```

`tests/integration.rs` 使用离线假侧车（`tests/fake_sidecar.sh`）与临时假 Chrome 脚本，覆盖存储、鉴权、fail-closed、storage-state 版本写入、双引擎生命周期、启动/关停竞态、超时进程树回收、CLI 参数与代次清理，共 17 项用例，应全部通过。

### 2. Python 脚本语法与离线回归

```bash
python3 -m py_compile sidecar/catman_sidecar.py scripts/*.py
python3 tests/test_scripts.py
```

`tests/test_scripts.py` 使用标准库 mock 掩盖 Playwright/网络，验证检测脚本的 `inconclusive`/差异判定、代理凭据脱敏，以及会话脚本的 `start_urls`、保存失败、关闭与 stop 清理（共 7 项）。

若使用虚拟环境（例如已安装 `playwright` 与 `camoucat` 的 venv）：

```bash
$CATMAN_PYTHON -m py_compile sidecar/catman_sidecar.py scripts/*.py
$CATMAN_PYTHON tests/test_scripts.py
```

### 3. 可选：Tauri GUI 构建检查

若修改了 `gui/` 目录，需 Node.js ≥ 18 与 `@tauri-apps/cli`。`gui/package-lock.json` 指向官方 registry；如不能联网，可先保留本机已有 `node_modules`：

```bash
cd gui
npm ci
npx tauri build
# 只做 GUI Rust 侧快速检查：
(cd src-tauri && cargo check --offline --locked)
```

### 4. 可选：真机浏览器 Smoke（需自行准备内核与代理）

先按 README 的“快速开始”创建虚拟环境并安装锁定依赖（`pip install -r requirements.lock`）。图标脚本另需 Pillow；仅从 `--source` 重建 master 时还要 NumPy。

在已准备 `camoucat` venv 或 `engines/Chromium-148.app` 的环境下，可运行端到端验证：

```bash
export CATMAN_PYTHON=/path/to/venv/bin/python
export CATMAN_TEST_PROXY=socks5://127.0.0.1:1080

$CATMAN_PYTHON scripts/smoke_batch1.py --headless
$CATMAN_PYTHON scripts/smoke_storage.py --headless
$CATMAN_PYTHON scripts/smoke_chrome.py
```

## 提交规范（Commit Conventions）

- 推荐使用清晰的祈使句或 `<scope>: <summary>` 格式（例如 `sidecar: handle sigterm cleanly`、`docs: clarify proxy fail-closed behavior`）。
- 本项目**不要求** DCO（`Signed-off-by`）签名。
- 请勿提交任何个人路径、真实代理 IP、Token 文件（`~/.config/catman/token`）、测试报告（`reports/`）或浏览器引擎二进制（`engines/`）。
