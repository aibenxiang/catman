#!/usr/bin/env python3
"""Playwright session helper for catman profiles with automatic storage_state persistence."""

from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile
import urllib.error
import urllib.request
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, Iterator, Optional, Tuple

from playwright.sync_api import Browser, BrowserContext, Page, sync_playwright

DEFAULT_URL = "http://127.0.0.1:41080"
DEFAULT_TOKEN_FILE = Path.home() / ".config" / "catman" / "token"

_NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


@dataclass
class CatmanSession:
    profile_id: str
    profile: Dict[str, Any]
    ws: Optional[str]
    cdp: Optional[str]
    engine: str
    browser: Browser
    context: BrowserContext
    page: Page


def _catman_url() -> str:
    val = os.environ.get("CATMAN_URL", "").strip()
    return (val or DEFAULT_URL).rstrip("/")


def _read_token() -> str:
    token_path = Path(os.environ.get("CATMAN_TOKEN_FILE", "").strip() or DEFAULT_TOKEN_FILE)
    if not token_path.exists():
        raise RuntimeError(f"catman token file not found: {token_path}")
    token = token_path.read_text(encoding="utf-8").strip()
    if not token:
        raise RuntimeError(f"catman token file is empty: {token_path}")
    return token


def _api_request(
    method: str,
    path: str,
    *,
    token: str,
    body: Optional[bytes] = None,
    content_type: str = "application/json",
    extra_headers: Optional[Dict[str, str]] = None,
    timeout: float = 30.0,
) -> Tuple[int, bytes, Dict[str, str]]:
    url = f"{_catman_url()}{path}"
    headers = {"Authorization": f"Bearer {token}"}
    if body is not None:
        headers["Content-Type"] = content_type
    if extra_headers:
        headers.update(extra_headers)
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with _NO_PROXY_OPENER.open(req, timeout=timeout) as resp:
            response_headers = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, resp.read(), response_headers
    except urllib.error.HTTPError as exc:
        response_headers = {k.lower(): v for k, v in (exc.headers or {}).items()}
        return exc.code, exc.read(), response_headers


def _api_json(
    method: str,
    path: str,
    *,
    token: str,
    payload: Optional[Dict[str, Any]] = None,
    timeout: float = 30.0,
) -> Dict[str, Any]:
    body = json.dumps(payload).encode("utf-8") if payload is not None else None
    status, raw, _headers = _api_request(method, path, token=token, body=body, timeout=timeout)
    if not (200 <= status < 300):
        detail = raw.decode("utf-8", errors="replace")
        raise RuntimeError(f"{method} {path} failed with HTTP {status}: {detail}")
    if not raw.strip():
        return {}
    return json.loads(raw.decode("utf-8"))


def _get_storage_state(
    profile_id: str, token: str
) -> Tuple[Optional[Dict[str, Any]], Optional[str]]:
    status, raw, headers = _api_request(
        "GET", f"/v1/profiles/{profile_id}/storage-state", token=token, timeout=15.0
    )
    etag = headers.get("etag")
    if status == 404:
        return None, etag
    if not (200 <= status < 300):
        detail = raw.decode("utf-8", errors="replace")
        raise RuntimeError(f"GET storage-state failed with HTTP {status}: {detail}")
    return json.loads(raw.decode("utf-8")), etag


def _put_storage_state(
    profile_id: str,
    token: str,
    state_bytes: bytes,
    *,
    if_match: Optional[str] = None,
) -> None:
    headers = {"If-Match": if_match} if if_match else None
    status, raw, _response_headers = _api_request(
        "PUT",
        f"/v1/profiles/{profile_id}/storage-state",
        token=token,
        body=state_bytes,
        extra_headers=headers,
        timeout=15.0,
    )
    if not (200 <= status < 300):
        detail = raw.decode("utf-8", errors="replace")
        raise RuntimeError(f"PUT storage-state failed with HTTP {status}: {detail}")


def _profile_start_urls(profile: Dict[str, Any]) -> list[str]:
    raw = profile.get("start_urls")
    if not isinstance(raw, list):
        return []
    return [item.strip() for item in raw if isinstance(item, str) and item.strip()]


@contextmanager
def open_session(
    profile_id: str,
    url: Optional[str] = None,
    stop_on_exit: bool = False,
) -> Iterator[CatmanSession]:
    """Ensure a profile is launched, connect Playwright, restore & persist storage_state.

    When a browser already exposes a context (notably Chrome's native
    user-data-dir), that context is used as-is and the JSON snapshot is not
    imported; the helper warns if a saved snapshot exists and is not applied.
    For a fresh Camoucat context, saved_state is imported. Profile start_urls
    are opened only for a fresh context; Chrome already opens them at launch.
    """
    token = _read_token()
    profile = _api_json("GET", f"/v1/profiles/{profile_id}", token=token)
    launch_info = _api_json(
        "POST",
        f"/v1/profiles/{profile_id}/launch",
        token=token,
        payload={},
        timeout=95.0,
    )
    ws = launch_info.get("ws")
    cdp = launch_info.get("cdp")
    engine = profile.get("engine") or ("chrome" if cdp else "camoucat")

    browser: Optional[Browser] = None
    context: Optional[BrowserContext] = None
    primary_exc: Optional[BaseException] = None
    save_exc: Optional[Exception] = None
    close_exc: Optional[Exception] = None

    try:
        saved_state, state_etag = _get_storage_state(profile_id, token)
        with sync_playwright() as pw:
            if cdp:
                browser = pw.chromium.connect_over_cdp(cdp, timeout=30000)
            elif ws:
                browser = pw.firefox.connect(ws, timeout=30000)
            else:
                raise RuntimeError(f"launch response missing both cdp and ws: {launch_info}")

            had_context = bool(browser.contexts)
            if had_context:
                if saved_state is not None:
                    print(
                        "warning: using existing browser context; saved storage_state was not imported",
                        file=sys.stderr,
                    )
                context = browser.contexts[0]
            elif saved_state is not None:
                context = browser.new_context(storage_state=saved_state)
            else:
                context = browser.new_context()

            try:
                page: Optional[Page] = None
                if url:
                    page = context.new_page()
                    page.goto(url, wait_until="domcontentloaded", timeout=45000)
                elif not had_context and _profile_start_urls(profile):
                    for target in _profile_start_urls(profile):
                        opened = context.new_page()
                        opened.goto(target, wait_until="domcontentloaded", timeout=45000)
                        if page is None:
                            page = opened
                if page is None:
                    page = context.pages[0] if context.pages else context.new_page()

                yield CatmanSession(
                    profile_id=profile_id,
                    profile=profile,
                    ws=ws,
                    cdp=cdp,
                    engine=engine,
                    browser=browser,
                    context=context,
                    page=page,
                )
            except BaseException as exc:
                primary_exc = exc
                raise
            finally:
                tmp_path: Optional[Path] = None
                try:
                    fd, tmp_name = tempfile.mkstemp(prefix="catman_state_", suffix=".json")
                    os.close(fd)
                    tmp_path = Path(tmp_name)
                    context.storage_state(path=str(tmp_path))
                    state_bytes = tmp_path.read_bytes()
                    _put_storage_state(profile_id, token, state_bytes, if_match=state_etag)
                except Exception as exc:
                    save_exc = exc
                finally:
                    if tmp_path is not None:
                        try:
                            tmp_path.unlink(missing_ok=True)
                        except OSError:
                            pass
                try:
                    browser.close()
                except Exception as exc:
                    close_exc = exc
    except BaseException as exc:
        if primary_exc is None:
            primary_exc = exc
        raise
    finally:
        stop_exc: Optional[Exception] = None
        if stop_on_exit:
            try:
                _api_json(
                    "POST", f"/v1/profiles/{profile_id}/stop", token=token, timeout=20.0
                )
            except Exception as exc:
                stop_exc = exc

        if primary_exc is not None:
            if save_exc is not None:
                print(
                    f"warning: failed to save storage_state during exception cleanup: {save_exc}",
                    file=sys.stderr,
                )
            if close_exc is not None:
                print(f"warning: failed to close browser: {close_exc}", file=sys.stderr)
            if stop_exc is not None:
                print(
                    f"warning: failed to stop profile {profile_id}: {stop_exc}",
                    file=sys.stderr,
                )
        elif save_exc is not None:
            if close_exc is not None:
                print(f"warning: failed to close browser: {close_exc}", file=sys.stderr)
            if stop_exc is not None:
                print(
                    f"warning: failed to stop profile {profile_id}: {stop_exc}",
                    file=sys.stderr,
                )
            raise RuntimeError(f"failed to save storage_state: {save_exc}") from save_exc
        elif stop_exc is not None:
            if close_exc is not None:
                print(f"warning: failed to close browser: {close_exc}", file=sys.stderr)
            raise RuntimeError(f"failed to stop profile on exit: {stop_exc}") from stop_exc
        elif close_exc is not None:
            raise RuntimeError(f"failed to close browser: {close_exc}") from close_exc


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Open a Playwright session for a catman profile and persist storage_state."
    )
    parser.add_argument("profile_id", help="Target profile ID")
    parser.add_argument("--url", default=None, help="Optional URL to open")
    parser.add_argument(
        "--stop-on-exit",
        action="store_true",
        help="Stop the profile browser server on exit",
    )
    args = parser.parse_args()

    with open_session(args.profile_id, url=args.url, stop_on_exit=args.stop_on_exit) as s:
        print(f"url: {s.page.url}")
        print(f"title: {s.page.title()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
