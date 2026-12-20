#!/usr/bin/env python3
"""End-to-end smoke test for catman batch 3 storage_state persistence (rerunnable)."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
import urllib.request
from pathlib import Path
from typing import Any, Dict, Optional

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from catman_session import open_session  # noqa: E402

DEFAULT_BIN = REPO_ROOT / "target" / "release" / "catman"
_NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def require(condition: Any, message: str) -> None:
    """Explicit business assertion that also holds under python -O."""
    if not condition:
        raise RuntimeError(message)


def is_daemon_healthy(base_url: str) -> bool:
    try:
        with _NO_PROXY_OPENER.open(f"{base_url}/v1/health", timeout=1.5) as resp:
            return resp.status == 200
    except Exception:
        return False


def wait_for_health(base_url: str, timeout_s: float = 15.0) -> None:
    deadline = time.monotonic() + timeout_s
    last_err = ""
    while time.monotonic() < deadline:
        try:
            with _NO_PROXY_OPENER.open(f"{base_url}/v1/health", timeout=1.5) as resp:
                if resp.status == 200:
                    return
        except Exception as exc:
            last_err = str(exc)
        time.sleep(0.2)
    raise RuntimeError(f"daemon health check timed out: {last_err}")


def run_cli(bin_path: Path, env: Dict[str, str], args: list[str]) -> str:
    proc = subprocess.run(
        [str(bin_path), *args],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"catman {' '.join(args)} failed (exit {proc.returncode}):\n"
            f"stdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc.stdout.strip()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=41080)
    parser.add_argument("--proxy", default=None)
    parser.add_argument("--headless", action="store_true")
    parser.add_argument("--bin", default=str(DEFAULT_BIN))
    args = parser.parse_args()

    bin_path = Path(args.bin)
    if not bin_path.exists():
        raise FileNotFoundError(f"binary not found: {bin_path}")

    base_url = f"http://127.0.0.1:{args.port}"
    env = os.environ.copy()
    env["CATMAN_URL"] = base_url
    os.environ["CATMAN_URL"] = base_url

    started_daemon: Optional[subprocess.Popen[str]] = None
    profile_id: Optional[str] = None
    try:
        if not is_daemon_healthy(base_url):
            print(f"[1/5] Starting daemon: {bin_path} serve --port {args.port}")
            started_daemon = subprocess.Popen(
                [str(bin_path), "serve", "--port", str(args.port)],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            wait_for_health(base_url)
        else:
            print(f"[1/5] Using running daemon at {base_url}")

        new_args = ["profile", "new", "--name", "smoke-storage", "--os", "macos"]
        if args.proxy:
            new_args.extend(["--proxy", args.proxy])
        if args.headless:
            new_args.append("--headless")
        created = run_cli(bin_path, env, new_args)
        profile_id = created.split()[0]
        print(f"[2/5] Created profile: {created}")

        print("[3/5] Session 1: opening https://example.com, setting cookie exp=v1 and localStorage.k=v1")
        with open_session(profile_id, url="https://example.com", stop_on_exit=True) as s1:
            s1.context.add_cookies(
                [
                    {
                        "name": "exp",
                        "value": "v1",
                        "domain": "example.com",
                        "path": "/",
                        "expires": int(time.time()) + 3600,
                    }
                ]
            )
            s1.page.evaluate("() => localStorage.setItem('k', 'v1')")
            print(f"      session 1 title={s1.page.title()!r} url={s1.page.url}")

        state_raw = run_cli(bin_path, env, ["profile", "state", "show", profile_id])
        state_json = json.loads(state_raw)
        print(
            f"[4/5] Saved storage_state via daemon: cookies={len(state_json.get('cookies', []))}, "
            f"origins={len(state_json.get('origins', []))}"
        )

        print("[5/5] Session 2: reopening https://example.com and verifying cookie + localStorage")
        with open_session(profile_id, url="https://example.com", stop_on_exit=True) as s2:
            cookies = s2.context.cookies()
            exp_cookie = [c for c in cookies if c.get("name") == "exp" and "example.com" in c.get("domain", "")]
            require(
                bool(exp_cookie) and exp_cookie[0].get("value") == "v1",
                f"expected cookie exp=v1 for example.com, got: {cookies}",
            )
            ls_val = s2.page.evaluate("() => localStorage.getItem('k')")
            require(ls_val == "v1", f"expected localStorage.k == 'v1', got: {ls_val!r}")
            print(f"      restored cookie: {exp_cookie[0]['name']}={exp_cookie[0]['value']} (domain={exp_cookie[0]['domain']})")
            print(f"      restored localStorage.k: {ls_val!r}")
            print("      ASSERTION PASSED: cookie and localStorage persisted across stop/relaunch.")
        return 0
    finally:
        if profile_id:
            try:
                run_cli(bin_path, env, ["profile", "rm", profile_id, "--force"])
                print(f"[cleanup] Removed temporary profile {profile_id}")
            except Exception as exc:
                print(f"[cleanup] warning removing profile: {exc}", file=sys.stderr)
        if started_daemon is not None:
            started_daemon.terminate()
            try:
                started_daemon.wait(timeout=5)
            except subprocess.TimeoutExpired:
                started_daemon.kill()
                started_daemon.wait()


if __name__ == "__main__":
    sys.exit(main())
