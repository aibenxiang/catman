#!/usr/bin/env python3
"""End-to-end smoke test for catman batch 4 Chrome (fingerprint-chromium) engine."""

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

from playwright.sync_api import sync_playwright

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
DEFAULT_BIN = REPO_ROOT / "target" / "release" / "catman"
_NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
DEFAULT_PROXY = os.environ.get("CATMAN_TEST_PROXY", "socks5://127.0.0.1:1080")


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


def probe_chrome_round(cdp: str) -> Dict[str, Any]:
    with sync_playwright() as pw:
        browser = pw.chromium.connect_over_cdp(cdp, timeout=30000)
        try:
            ctx = browser.contexts[0] if browser.contexts else browser.new_context()
            page = ctx.new_page()
            try:
                page.goto("https://ipinfo.io/json", wait_until="domcontentloaded", timeout=30000)
                ip_data = json.loads(page.inner_text("body").strip())
                fp = page.evaluate(
                    """async () => {
                        let platformVersion = null;
                        if (navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
                            const hev = await navigator.userAgentData.getHighEntropyValues(["platformVersion"]);
                            platformVersion = hev.platformVersion || null;
                        }
                        return {
                            ua: navigator.userAgent,
                            tz: Intl.DateTimeFormat().resolvedOptions().timeZone,
                            lang: navigator.language,
                            webdriver: navigator.webdriver,
                            platformVersion,
                        };
                    }"""
                )
            finally:
                page.close()
        finally:
            browser.close()
    return {"ipinfo": ip_data, "fp": fp}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=41080)
    parser.add_argument("--proxy", default=DEFAULT_PROXY)
    parser.add_argument("--bin", default=str(DEFAULT_BIN))
    args = parser.parse_args()

    bin_path = Path(args.bin)
    if not bin_path.exists():
        raise FileNotFoundError(f"binary not found: {bin_path}")

    base_url = f"http://127.0.0.1:{args.port}"
    env = os.environ.copy()
    env["CATMAN_URL"] = base_url

    started_daemon: Optional[subprocess.Popen[str]] = None
    profile_id: Optional[str] = None
    try:
        if not is_daemon_healthy(base_url):
            print(f"[1/6] Starting daemon: {bin_path} serve --port {args.port}")
            started_daemon = subprocess.Popen(
                [str(bin_path), "serve", "--port", str(args.port)],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            wait_for_health(base_url)
        else:
            print(f"[1/6] Using running daemon at {base_url}")

        created = run_cli(
            bin_path,
            env,
            [
                "profile",
                "new",
                "--name",
                "smoke-chrome",
                "--engine",
                "chrome",
                "--os",
                "macos",
                "--proxy",
                args.proxy,
            ],
        )
        profile_id = created.split()[0]
        print(f"[2/6] Created chrome profile: {created}")

        proxy_json = json.loads(run_cli(bin_path, env, ["proxy", "check", args.proxy]))
        require(proxy_json.get("ok") is True, f"proxy check failed: {proxy_json}")

        launch1 = json.loads(run_cli(bin_path, env, ["launch", profile_id]))
        print(f"[3/6] Launch #1: {json.dumps(launch1)}")
        require(launch1.get("ws") is None, f"expected ws=None, got {launch1}")
        cdp1 = launch1.get("cdp")
        require(
            bool(cdp1) and str(cdp1).startswith("http://127.0.0.1:"),
            f"expected cdp URL, got {launch1}",
        )

        r1 = probe_chrome_round(cdp1)
        ip1 = r1["ipinfo"].get("ip")
        fp1 = r1["fp"]
        print(f"      ipinfo #1: ip={ip1} city={r1['ipinfo'].get('city')} tz={r1['ipinfo'].get('timezone')}")
        print(f"      fp #1:     {json.dumps(fp1)}")
        expected_ip = os.environ.get("CATMAN_TEST_EXPECTED_IP") or proxy_json.get("exit_ip")
        if expected_ip:
            require(ip1 == expected_ip, f"expected IP {expected_ip}, got {ip1!r}")
        else:
            require(bool(ip1), f"expected non-empty exit IP, got {ip1!r}")
        expected_tz = proxy_json.get("timezone")
        if expected_tz:
            require(fp1["tz"] == expected_tz, f"expected {expected_tz}, got {fp1['tz']!r}")
        require("Chrome/148" in fp1["ua"], f"expected Chrome/148 in UA, got {fp1['ua']!r}")
        require(
            fp1["platformVersion"] == "15.2.0",
            f"expected platformVersion 15.2.0, got {fp1['platformVersion']!r}",
        )
        require(fp1["webdriver"] is False, f"expected webdriver=False, got {fp1['webdriver']!r}")

        print("[4/6] Writing cookie exp=cv1 and localStorage.k=cv1 on https://example.com")
        with sync_playwright() as pw:
            browser = pw.chromium.connect_over_cdp(cdp1, timeout=30000)
            try:
                ctx = browser.contexts[0]
                page = ctx.new_page()
                page.goto("https://example.com", wait_until="domcontentloaded", timeout=30000)
                ctx.add_cookies(
                    [
                        {
                            "name": "exp",
                            "value": "cv1",
                            "domain": "example.com",
                            "path": "/",
                            "expires": int(time.time()) + 3600,
                        }
                    ]
                )
                page.evaluate("() => localStorage.setItem('k', 'cv1')")
                page.close()
            finally:
                browser.close()

        stop1 = json.loads(run_cli(bin_path, env, ["stop", profile_id]))
        print(f"[5/6] Stop #1: {json.dumps(stop1)}")
        require(stop1.get("stopped") is True, f"expected stopped=true, got {stop1}")

        launch2 = json.loads(run_cli(bin_path, env, ["launch", profile_id]))
        print(f"[6/6] Launch #2: {json.dumps(launch2)}")
        cdp2 = launch2["cdp"]

        with sync_playwright() as pw:
            browser = pw.chromium.connect_over_cdp(cdp2, timeout=30000)
            try:
                ctx = browser.contexts[0]
                page = ctx.new_page()
                page.goto("https://example.com", wait_until="domcontentloaded", timeout=30000)
                cookies = ctx.cookies()
                exp_cookie = [
                    c for c in cookies if c.get("name") == "exp" and "example.com" in c.get("domain", "")
                ]
                require(
                    bool(exp_cookie) and exp_cookie[0].get("value") == "cv1",
                    f"expected cookie exp=cv1, got {cookies}",
                )
                ls_val = page.evaluate("() => localStorage.getItem('k')")
                require(ls_val == "cv1", f"expected localStorage.k == 'cv1', got {ls_val!r}")
                fp2 = page.evaluate(
                    """() => ({
                        ua: navigator.userAgent,
                        tz: Intl.DateTimeFormat().resolvedOptions().timeZone,
                    })"""
                )
                page.close()
            finally:
                browser.close()

        print(f"      restored cookie: {exp_cookie[0]['name']}={exp_cookie[0]['value']}")
        print(f"      restored localStorage.k: {ls_val!r}")
        print(f"      fp #2:     {json.dumps(fp2)}")
        require(fp2["ua"] == fp1["ua"], f"UA changed across launches: {fp1['ua']} != {fp2['ua']}")
        require(fp2["tz"] == fp1["tz"], f"tz changed across launches: {fp1['tz']} != {fp2['tz']}")
        print("      ASSERTION PASSED: cookie, localStorage, UA, and tz persisted across stop/relaunch.")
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
