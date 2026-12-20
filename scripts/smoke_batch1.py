#!/usr/bin/env python3
"""End-to-end smoke test for catman batch 1 (real sidecar + real Camoucat kernel)."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
import urllib.request
from pathlib import Path
from typing import Any, Dict, Tuple

from playwright.sync_api import sync_playwright

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BIN = REPO_ROOT / "target" / "release" / "catman"
DEFAULT_PROXY = os.environ.get("CATMAN_TEST_PROXY", "socks5://127.0.0.1:1080")


def require(condition: Any, message: str) -> None:
    """Explicit business assertion that also holds under python -O."""
    if not condition:
        raise RuntimeError(message)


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


def wait_for_health(base_url: str, timeout_s: float = 15.0) -> None:
    deadline = time.monotonic() + timeout_s
    last_err = ""
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"{base_url}/v1/health", timeout=1.5) as resp:
                if resp.status == 200:
                    return
        except Exception as exc:
            last_err = str(exc)
        time.sleep(0.2)
    raise RuntimeError(f"daemon health check timed out: {last_err}")


def inspect_via_playwright(ws_url: str, check_ip: bool) -> Tuple[Dict[str, Any], Dict[str, Any] | None]:
    with sync_playwright() as p:
        browser = p.firefox.connect(ws_url)
        try:
            context = browser.contexts[0] if browser.contexts else browser.new_context()
            page = context.new_page()
            ip_data = None
            if check_ip:
                page.goto("https://ipinfo.io/json", wait_until="domcontentloaded", timeout=30000)
                body_text = page.inner_text("body")
                ip_data = json.loads(body_text)
            fp = page.evaluate(
                """() => ({
                    userAgent: navigator.userAgent,
                    screenWidth: screen.width,
                    screenHeight: screen.height,
                    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
                    language: navigator.language,
                })"""
            )
            return fp, ip_data
        finally:
            browser.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=41080)
    parser.add_argument("--proxy", default=DEFAULT_PROXY)
    parser.add_argument("--headless", action="store_true")
    parser.add_argument("--bin", default=str(DEFAULT_BIN))
    args = parser.parse_args()

    bin_path = Path(args.bin)
    if not bin_path.exists():
        raise FileNotFoundError(f"binary not found: {bin_path}")

    base_url = f"http://127.0.0.1:{args.port}"
    env = os.environ.copy()
    env["CATMAN_URL"] = base_url

    print(f"[1/6] Starting daemon: {bin_path} serve --port {args.port}")
    daemon = subprocess.Popen(
        [str(bin_path), "serve", "--port", str(args.port)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )

    profile_id: str | None = None
    try:
        wait_for_health(base_url)
        status_out = run_cli(bin_path, env, ["status"])
        print(f"      status: {status_out}")

        print(f"[2/6] Creating profile 'smoke' (os=macos, proxy={args.proxy})")
        new_args = ["profile", "new", "--name", "smoke", "--os", "macos", "--proxy", args.proxy]
        if args.headless:
            new_args.append("--headless")
        new_out = run_cli(bin_path, env, new_args)
        print(f"      created: {new_out}")
        profile_id = new_out.split()[0]

        print(f"[3/6] Checking proxy: {args.proxy}")
        proxy_out = run_cli(bin_path, env, ["proxy", "check", args.proxy])
        print(f"      proxy check: {proxy_out}")
        proxy_json = json.loads(proxy_out)
        require(proxy_json.get("ok") is True, f"proxy check failed: {proxy_json}")
        expected_ip = proxy_json.get("exit_ip")
        require(bool(expected_ip), f"proxy check returned no exit_ip: {proxy_json}")

        print(f"[4/6] First launch for {profile_id}")
        launch1_args = ["launch", profile_id]
        if args.headless:
            launch1_args.append("--headless")
        launch1_out = run_cli(bin_path, env, launch1_args)
        print(f"      launch #1: {launch1_out}")
        launch1 = json.loads(launch1_out)

        fp1, ip1 = inspect_via_playwright(launch1["ws"], check_ip=True)
        print(f"      ipinfo.io (browser): {json.dumps(ip1, ensure_ascii=False)}")
        print(f"      fingerprint #1:      {json.dumps(fp1, ensure_ascii=False)}")
        if not isinstance(ip1, dict):
            raise RuntimeError(f"browser ipinfo missing: {ip1!r}")
        require(
            bool(ip1.get("ip")) and ip1.get("ip") == expected_ip,
            f"browser egress IP mismatch: expected {expected_ip!r}, got {ip1}",
        )

        print(f"[5/6] Stopping {profile_id}")
        stop1_out = run_cli(bin_path, env, ["stop", profile_id])
        print(f"      stop #1: {stop1_out}")

        print(f"[6/6] Second launch for {profile_id} (identity stability check)")
        launch2_out = run_cli(bin_path, env, launch1_args)
        print(f"      launch #2: {launch2_out}")
        launch2 = json.loads(launch2_out)

        fp2, ip2 = inspect_via_playwright(launch2["ws"], check_ip=True)
        print(f"      ipinfo.io (browser #2): {json.dumps(ip2, ensure_ascii=False)}")
        print(f"      fingerprint #2:      {json.dumps(fp2, ensure_ascii=False)}")
        if not isinstance(ip2, dict):
            raise RuntimeError(f"browser ipinfo missing on relaunch: {ip2!r}")
        require(
            bool(ip2.get("ip")) and ip2.get("ip") == expected_ip,
            f"browser egress IP mismatch on relaunch: expected {expected_ip!r}, got {ip2}",
        )

        require(fp1["userAgent"] == fp2["userAgent"], f"UA mismatch: {fp1} vs {fp2}")
        require(
            fp1["screenWidth"] == fp2["screenWidth"],
            f"screenWidth mismatch: {fp1} vs {fp2}",
        )
        require(
            fp1["screenHeight"] == fp2["screenHeight"],
            f"screenHeight mismatch: {fp1} vs {fp2}",
        )
        print("      ASSERTION PASSED: UA, screen dimensions, and egress IP match across launches.")
        return 0
    finally:
        if profile_id:
            try:
                run_cli(bin_path, env, ["profile", "rm", profile_id, "--force"])
                print(f"[cleanup] Removed smoke profile {profile_id}")
            except Exception as exc:
                print(f"[cleanup] warning removing profile: {exc}", file=sys.stderr)
        daemon.terminate()
        try:
            daemon.wait(timeout=5)
        except subprocess.TimeoutExpired:
            daemon.kill()
            daemon.wait()


if __name__ == "__main__":
    sys.exit(main())
