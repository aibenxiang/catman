# 实测结论与已知限制（Limits & Benchmark Notes）

> **English Summary:** Measured detector-site results (recorded on an Apple Silicon macOS development machine prior to public release), expected failure items across both engines, macOS WebGL constraints, and proxy routing notes.

---

## 检测站实测基线数据（开发机实测记录）

以下数据均在 macOS arm64 开发机上通过 `scripts/detector_check.py <id> --compare`（使用稳定 SOCKS5 代理）实测获得；其中公开检测站结果受目标站点规则更新与出口 IP 声誉影响，不同时间/节点可能存在波动。

### 1. `engine = "camoucat"`（Firefox 内核）

| 检测项 / 站点 | 实测结果 | 说明 |
|---|---|---|
| 两轮一致性（`--compare`） | `stable: true`（`changed_fields: []`） | 重启后 UA、屏幕、时区、语言、WebGL、Canvas/Audio 哈希、出口 IP 全部保持一致 |
| `iphey` | `Trustworthy` | — |
| `sannysoft` | `failed_count = 1 / total = 57` | 唯一失败项为 `Chrome (New): missing (failed)`，属 Firefox 内核的预期表现（非异常） |
| `canvasHash` / `audioHash` | 跨轮固定（示例：`9369010eb78cbd24` / `1dcd06a2b4f5b55e`） | 同一 profile 内保持稳定 |
| WebRTC 候选 | 仅 `.local` mDNS host 候选 | 无直连公网 UDP 候选直接暴露于 ICE |
| `ipinfo` / `ipleak` / `whoer` | 一致显示代理出口 IP 与对应时区 | 与 `--proxy` 配置一致 |

### 2. `engine = "chrome"`（`fingerprint-chromium` 148 arm64）

| 检测项 / 站点 | 实测结果 | 说明 |
|---|---|---|
| 两轮一致性（`--compare`） | `stable: true`（`changed_fields: []`） | 由固定 `chrome_seed` + `--user-data-dir` 保证 |
| `iphey` | `Trustworthy` | — |
| `sannysoft` | `failed_count = 0 / total = 57` | 全部 57 项通过 |
| `browserleaks/canvas` | 正常输出 32 位 Canvas 指纹哈希 | 两轮一致 |
| `browserleaks/webrtc` | `Your Remote IP` 与代理出口一致，`webrtcCandidates: []` | 未泄露本地候选 |
| `ipleak` | 出口 IP 与属地一致，`No forwarded IP detected.` | — |
| `creepjs` | 正常生成稳定 `FP ID` | — |
| `navigator.webdriver` | `false` | — |
| UA-CH (`platformVersion`) | `15.2.0`（历史基线） | 当时由 `--fingerprint-platform-version` 固定；当前版本 macOS 配置使用宿主真实版本号（如 `27.3.0`） |
| `navigator.deviceMemory` | `8/16/32`（Chrome 148 按 `seed % 3`） | 新建 Chrome profile 自动按宿主内存档位选种；手动指定 seed 时由调用方负责 |
| WebGL 渲染器 | `Google Inc. (Apple)` / `ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)` | **暴露宿主真 GPU**（见下文已知限制） |

---

## 已知工程与伪装限制

### 1. macOS 上 Chrome 引擎 WebGL 元数据不可伪造
- **现象**：在 Apple Silicon macOS 上，`fingerprint-chromium` 148 无法覆盖 `WEBGL_debug_renderer_info` 返回的真实 GPU 信息（仍显示宿主 Apple M 系列 Metal 渲染器）。
- **影响**：若目标站点强依赖跨平台 WebGL 渲染器与 `os` 强匹配，在 macOS 宿主上为 Chrome 配置模拟 `windows` / `linux` 时可能出现「UA 为 Windows 但 WebGL 为 Apple Metal」的矛盾。当前建议在 macOS 宿主上优先使用 `--os macos`。

### 2. Firefox 与 Chrome 引擎特性不对等
- **`camoucat`（Firefox-only 特点）**：支持通过内置 preset 数据库按 OS 抽样桌面指纹（包括 WebGL 渲染器文本），但某些仅针对 Chromium 编写的检测项（如 `sannysoft` 的 `Chrome (New)`）会显示 `missing`；Cookie 持久化需要连接方通过 `storage_state` 写回。
- **`chrome`（Chrome-only 特点）**：支持原生 `user-data-dir` 持久化、`sannysoft` 全绿与完整 UA-CH 品牌信息（`Chromium 148` + `Google Chrome 148`），但 `GET /v1/profiles/{id}/fingerprint` 仅返回 `chrome_seed` 与说明文本，不展开具体运行时浏览器内部字段。
- **YouTube 与 Chrome 148 时区/语言模拟**：fingerprint-chromium 148 在使用非宿主时区/语言覆盖时，YouTube 约 45–50 秒会报 `ump.spsrejectfailure`（SABR/UMP 拒绝）；`spoof_timezone_lang` 默认 `false` 以避免此问题，开启后不保证 YouTube 持续播放。

### 3. 上游版本与签名限制
- **Chromium 版本锁定 148**：`fingerprint-chromium` 的 150 版本未发布 macOS 构建，当前固定对接 `148.0.7778.215`。
- **ad-hoc 签名未公证**：本地构建的 `catman-gui.app` 与第三方下载的 `Chromium-148.app` 均未经过 Apple Developer 公证；部分安全策略较严格的 macOS 机器首次打开可能需要右键「打开」或移除隔离属性。

### 4. 上游代理路由规则会影响检测站看到的 IP
- 在使用 `browserleaks.com/webrtc` 等同时发起多协议/STUN/分流探测的站点时，**出口代理自身的路由分流规则**（如是否将 STUN/UDP 或特定域名直连放行）可能导致页面上的 `Remote IP` 出现与 `ipinfo` 不同的地址。
- 使用前请**检查你的上游代理规则**：确认 UDP/STUN 未绕过代理直连出口，并结合 `detector_check.py` 核对 `ipinfo`、`ipleak` 与 `browserleaks/webrtc` 三方显示是否一致。
