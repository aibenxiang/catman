# Contributing to catman

感谢对 `catman` 的关注！欢迎提交 Issue、Bug 报告与 Pull Request。  
Thanks for your interest in contributing to `catman`!

## 开发门禁（Quality Gates）

提交代码前，请确保在仓库根目录通过以下本地检查（公开门禁仅依赖 Rust 与 Python 标准库，不强制要求下载完整浏览器内核）：

### 1. Rust 构建与离线集成测试

```bash
cargo build --release
cargo test
```

`tests/integration.rs` 使用离线假侧车（`tests/fake_sidecar.sh`）与临时假 Chrome 脚本测试存储、鉴权、fail-closed、storage-state 与双引擎生命周期，共 9 项用例，应全部通过。

### 2. Python 脚本语法检查

```bash
python3 -m py_compile sidecar/catman_sidecar.py scripts/*.py
```

若使用虚拟环境（例如已安装 `playwright` 与 `camoucat` 的 venv）：

```bash
$CATMAN_PYTHON -m py_compile sidecar/catman_sidecar.py scripts/*.py
```

### 3. 可选：Tauri GUI 构建检查

若修改了 `gui/` 目录，需 Node.js ≥ 18 与 `@tauri-apps/cli`：

```bash
cd gui
npm install
npx tauri build
```

### 4. 可选：真机浏览器 Smoke（需自行准备内核与代理）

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
