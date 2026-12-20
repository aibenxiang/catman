# Changelog

All notable changes to `catman` are documented in this file.

## [0.1.2] - 2026-12-20

Chrome fingerprint consistency and YouTube playback fix on top of `0.1.1`.

### Added
- Per-profile `spoof_timezone_lang` switch (default `false`) across the profile model, REST API, CLI (`--spoof-timezone-lang` / `--spoof-timezone-lang true|false`), and GUI form.
- New Chrome profiles, `redraw`, and camoucat→chrome switches now draw a non-zero `chrome_seed` matching the host RAM bucket via Chrome 148's `deviceMemory = {8,16,32}[seed % 3]` rule.
- Chrome launch now aligns OS/hardware fields with the host: real macOS `platformVersion`, host logical CPU count (`--fingerprint-hardware-concurrency`), matching `--fingerprint-brand-version=148.0.7778.215`, and `--disable-spoofing=gpu`.

### Fixed
- Default Chrome profiles omit `--timezone`, `--lang`, and `--accept-lang`; when toggled back from spoofing, persisted `intl.accept_languages` / `selected_languages` are removed from the profile preferences. This avoids YouTube's `ump.spsrejectfailure` at ~45–50 seconds on fingerprint-chromium 148 and keeps the host timezone/locale when spoofing is off.
- `spoof_timezone_lang` changes are rejected while the profile is running (`409 PROFILE_RUNNING`).

### Tests
- Expanded offline Rust integration suite to 18 tests; Python suite remains 7 tests.
- Verified in a real Chrome profile: `hardwareConcurrency=14`, `deviceMemory=32`, GPU `Apple M4 Pro`, UA-CH `platformVersion=27.3.0` / `148.0.7778.215`, and YouTube playback for >60 seconds without `ump.spsrejectfailure`.
- Verified `cargo test/build --offline --locked`, GUI `cargo check --offline --locked`, `node --check gui/ui/app.js`, Python `py_compile`, and GUI release bundle build.

## [0.1.1] - 2026-12-20

Hardening and documentation release on top of `0.1.0`.

### Fixed
- Serialized per-profile lifecycle operations across launch, stop, patch, redraw, delete, and storage-state access; daemon shutdown now blocks new operations and waits for in-flight launches before stopping.
- Rejected proxy URL changes while a profile is running (`409 PROFILE_RUNNING`), preventing config/process drift.
- Added monotonically increasing storage-state revisions with `ETag` / `If-Match`; stale write-back after a clear receives `412 STORAGE_STATE_STALE`. Session cleanup now always attempts save, browser close, and stop independently.
- Made profile deletion retryable when derived data cleanup fails, and made `draw-preset` / `proxy-check` timeouts kill and reap their process trees.
- Bound run-marker cleanup to PID + generation; stopped profiles are not marked stopped until exit is confirmed (`500 STOP_FAILED` otherwise).
- Log files are created or reused with `0600`; logging failures emit warnings instead of being silently discarded.
- Fixed CLI `proxy check` exit status on `ok:false`, added `--clear-start-urls`, and unified environment-path trimming across daemon and GUI.
- Fixed GUI stale-profile detail callbacks and added confirmation before clearing storage; GUI daemon lookup no longer relies on compile-time repository paths.
- Wired `start_urls` into Chrome launch arguments and the session helper’s fresh-context navigation.
- Fixed detector comparison so missing/error samples are `inconclusive` (exit 3), redacted proxy credentials in reports, and wrote reports with `0600` permissions.
- Improved release metadata and docs: `requirements.lock`, Cargo >= 1.78 / lockfile v4 notes, icon generator defaults/dependencies, npm registry URLs, `NOTICE` scope, and English/Esperanto README translations.

### Tests
- Expanded offline Rust integration coverage from 9 to 17 tests (lifecycle races, shutdown with in-flight launch, timeout process-group cleanup, ETag 412, cleanup generations, CLI parsing).
- Added 7 offline Python tests for detector logic, credential redaction, and session cleanup paths.

## [0.1.0] - 2026-12-20

Initial public release of `catman` — a local-first dual-engine fingerprint browser profile manager for macOS arm64.

### Added
- **Core Rust Daemon & CLI (`src/`)**:
  - Local HTTP REST API listening strictly on `127.0.0.1:41080` with `0600` Bearer token authentication (`~/.config/catman/token`).
  - Atomic `0600` profile persistence under `~/Library/Application Support/catman/profiles/<id>.json` with corrupted-file tolerance (`warnings`).
  - Proxy connectivity & exit-geo verification (`proxy-check`) with strict **fail-closed** enforcement (`409 PROXY_UNREACHABLE`) before launching any proxied profile.
  - CLI thin client (`catman serve`, `status`, `profile new/list/show/edit/rm/redraw/state`, `launch`, `stop`, `proxy check`).
- **Dual-Engine Support**:
  - `camoucat` (default, Firefox-based): Python sidecar (`sidecar/catman_sidecar.py`) drawing presets via `camoucat.fingerprints`, resolving SOCKS5 exit IP for `geoip=`, binding `host="127.0.0.1"`, and exposing Playwright WebSocket endpoints.
  - `chrome` (`fingerprint-chromium` 148.0.7778.215 arm64): Direct process-group launch by the Rust daemon, deterministic `--fingerprint=<chrome_seed>`, OS/timezone/language flag assembly, `--use-mock-keychain --password-store=basic` keychain prompt bypass on macOS, CDP polling (`/json/version`), and graceful `SIGTERM` shutdown for SQLite cookie/storage flushing.
- **Session Persistence & Verification (`scripts/`)**:
  - `GET/PUT/DELETE /v1/profiles/{id}/storage-state` for Camoucat Playwright `storage_state` persistence and native `chrome-profiles/<id>/` user-data-dir persistence for Chrome.
  - `scripts/catman_session.py` (`open_session` context manager) supporting both `ws` and `cdp` endpoints with automatic state save/restore.
  - `scripts/detector_check.py` for multi-site fingerprint checks and two-round `--compare` stability verification.
  - Rerunnable end-to-end smoke scripts (`smoke_batch1.py`, `smoke_storage.py`, `smoke_chrome.py`).
- **Desktop GUI (`gui/`)**:
  - Zero-bundler Tauri 2 desktop shell (`catman-gui`) with light/dark theme support, 2-second live polling, daemon health banner & one-click start, profile CRUD modal with proxy check, storage-state clear button, and one-click WebSocket/CDP endpoint copy.
- **Testing**:
  - Offline Rust integration test suite (`tests/integration.rs` + `tests/fake_sidecar.sh`) covering 9 test scenarios across storage, auth, fail-closed proxy checks, storage-state lifecycle, and dual-engine launch/stop/error paths.
