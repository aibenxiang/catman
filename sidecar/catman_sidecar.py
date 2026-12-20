#!/usr/bin/env python3
"""Camoucat sidecar for catman.

Subcommands:
  draw-preset --os <macos|windows|linux>
  proxy-check --proxy-url <url>
  serve --config <path>
"""

from __future__ import annotations

import argparse
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
from typing import Any, Dict, Optional

VALID_OS = ("macos", "windows", "linux")


def normalize_proxy_for_curl(proxy_url: str) -> str:
    """Use remote DNS resolution (socks5h://) for socks5:// proxies."""
    if proxy_url.startswith("socks5://"):
        return "socks5h://" + proxy_url[len("socks5://") :]
    return proxy_url


def check_proxy(proxy_url: Optional[str]) -> Dict[str, Any]:
    """Check exit IP and geo metadata via ipinfo.io using curl."""
    cmd = ["curl", "-sS", "--max-time", "15"]
    if proxy_url:
        cmd.extend(["-x", normalize_proxy_for_curl(proxy_url)])
    cmd.append("https://ipinfo.io/json")

    start = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            timeout=18,
            check=False,
        )
    except subprocess.TimeoutExpired:
        latency_ms = int((time.monotonic() - start) * 1000)
        return {
            "ok": False,
            "exit_ip": None,
            "country": None,
            "region": None,
            "city": None,
            "timezone": None,
            "org": None,
            "latency_ms": latency_ms,
            "error": "curl timed out",
        }
    except Exception as exc:
        latency_ms = int((time.monotonic() - start) * 1000)
        return {
            "ok": False,
            "exit_ip": None,
            "country": None,
            "region": None,
            "city": None,
            "timezone": None,
            "org": None,
            "latency_ms": latency_ms,
            "error": str(exc),
        }

    latency_ms = int((time.monotonic() - start) * 1000)
    if proc.returncode != 0:
        err = proc.stderr.strip() or f"curl exited with code {proc.returncode}"
        return {
            "ok": False,
            "exit_ip": None,
            "country": None,
            "region": None,
            "city": None,
            "timezone": None,
            "org": None,
            "latency_ms": latency_ms,
            "error": err,
        }

    try:
        data = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        return {
            "ok": False,
            "exit_ip": None,
            "country": None,
            "region": None,
            "city": None,
            "timezone": None,
            "org": None,
            "latency_ms": latency_ms,
            "error": f"invalid json from ipinfo.io: {exc}",
        }

    exit_ip = data.get("ip")
    if not exit_ip:
        return {
            "ok": False,
            "exit_ip": None,
            "country": data.get("country"),
            "region": data.get("region"),
            "city": data.get("city"),
            "timezone": data.get("timezone"),
            "org": data.get("org"),
            "latency_ms": latency_ms,
            "error": data.get("error", {}).get("message")
            if isinstance(data.get("error"), dict)
            else "ipinfo.io response missing ip",
        }

    return {
        "ok": True,
        "exit_ip": exit_ip,
        "country": data.get("country"),
        "region": data.get("region"),
        "city": data.get("city"),
        "timezone": data.get("timezone"),
        "org": data.get("org"),
        "latency_ms": latency_ms,
    }


def cmd_draw_preset(os_name: str) -> int:
    if os_name not in VALID_OS:
        print(
            f"invalid os {os_name!r}; expected one of {', '.join(VALID_OS)}",
            file=sys.stderr,
        )
        return 2

    try:
        from camoucat.fingerprints import get_random_preset

        preset = get_random_preset(os=os_name, ff_version=None)
        if not isinstance(preset, dict) or not preset:
            raise RuntimeError(f"get_random_preset returned empty/invalid preset for {os_name}")
        print(json.dumps(preset, ensure_ascii=False))
        return 0
    except Exception as exc:
        print(f"draw-preset failed: {exc}", file=sys.stderr)
        return 2


def cmd_proxy_check(proxy_url: Optional[str]) -> int:
    result = check_proxy(proxy_url)
    print(json.dumps(result, ensure_ascii=False))
    return 0


def cmd_serve(config_path: str) -> int:
    with open(config_path, "r", encoding="utf-8") as f:
        cfg = json.load(f)

    port = int(cfg["port"])
    ws_path = cfg.get("ws_path") or "camoucat"
    headless = bool(cfg.get("headless", False))
    os_name = cfg["os"]
    preset = cfg["preset"]
    proxy_url = cfg.get("proxy_url") or None

    geoip_arg: Any = False
    if proxy_url:
        probe = check_proxy(proxy_url)
        if not probe.get("ok") or not probe.get("exit_ip"):
            err = probe.get("error") or "failed to resolve exit IP"
            print(f"proxy resolution failed: {err}", file=sys.stderr)
            return 1
        geoip_arg = probe["exit_ip"]

    ws_url = f"ws://127.0.0.1:{port}/{ws_path.lstrip('/')}"
    ansi_re = re.compile(r"\x1b\[[0-9;]*m")

    # Keep the original stdout fd for emitting READY cleanly, and redirect fd 1
    # into a pipe so we can detect Playwright's "Websocket endpoint:" line and
    # forward launchServer.js logs to stderr instead of polluting stdout.
    orig_stdout_fd = os.dup(1)
    real_stdout = os.fdopen(orig_stdout_fd, "w", encoding="utf-8", buffering=1)
    pipe_r, pipe_w = os.pipe()
    os.dup2(pipe_w, 1)
    os.close(pipe_w)

    ready_sent = threading.Event()

    def emit_ready(endpoint: str = ws_url) -> None:
        if not ready_sent.is_set():
            ready_sent.set()
            line_out = f'READY {json.dumps({"ws": endpoint})}\n'
            real_stdout.write(line_out)
            real_stdout.flush()

    def pump_stdout() -> None:
        with os.fdopen(pipe_r, "r", encoding="utf-8", errors="replace") as reader:
            for line in reader:
                sys.stderr.write(line)
                sys.stderr.flush()
                clean = ansi_re.sub("", line)
                if "Websocket endpoint:" in clean or "ws://" in clean:
                    m = re.search(r"ws://\S+", clean)
                    emit_ready(m.group(0) if m else ws_url)

    pump_thread = threading.Thread(target=pump_stdout, daemon=True)
    pump_thread.start()

    shutting_down = False

    def handle_sigterm(_signum: int, _frame: Any) -> None:
        nonlocal shutting_down
        shutting_down = True
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, handle_sigterm)
    signal.signal(signal.SIGINT, handle_sigterm)

    try:
        from camoucat.server import launch_server

        kwargs: Dict[str, Any] = {
            "host": "127.0.0.1",
            "port": port,
            "ws_path": ws_path,
            "headless": headless,
            "os": os_name,
            "fingerprint_preset": preset,
            "geoip": geoip_arg,
        }
        if proxy_url:
            kwargs["proxy"] = {"server": proxy_url}

        launch_server(**kwargs)
        # Fallback if launch_server returns without blocking.
        emit_ready()
        signal.pause()
        return 0
    except SystemExit as exc:
        if shutting_down:
            return 0
        code = exc.code if isinstance(exc.code, int) else 1
        return code
    except Exception as exc:
        print(f"serve failed: {exc}", file=sys.stderr)
        return 1
    finally:
        # Restore fd 1 and close the redirected pipe write-end so pump_thread finishes.
        try:
            os.dup2(orig_stdout_fd, 1)
            real_stdout.close()
        except OSError:
            pass


def main() -> int:
    parser = argparse.ArgumentParser(prog="catman_sidecar.py")
    sub = parser.add_subparsers(dest="command", required=True)

    p_draw = sub.add_parser("draw-preset")
    p_draw.add_argument("--os", required=True, dest="os_name")

    p_proxy = sub.add_parser("proxy-check")
    p_proxy.add_argument("--proxy-url", default="")

    p_serve = sub.add_parser("serve")
    p_serve.add_argument("--config", required=True)

    args = parser.parse_args()
    if args.command == "draw-preset":
        return cmd_draw_preset(args.os_name)
    if args.command == "proxy-check":
        return cmd_proxy_check(args.proxy_url or None)
    if args.command == "serve":
        return cmd_serve(args.config)
    return 2


if __name__ == "__main__":
    sys.exit(main())
