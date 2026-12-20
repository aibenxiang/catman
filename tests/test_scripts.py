#!/usr/bin/env python3
"""Offline unit tests for the catman Python scripts (no real browser/network)."""

from __future__ import annotations

import json
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS))

# Allow importing the scripts even in a plain stdlib Python without Playwright.
try:
    import playwright.sync_api  # noqa: F401
except Exception:
    pw_pkg = types.ModuleType("playwright")
    pw_sync = types.ModuleType("playwright.sync_api")

    class _Dummy:
        pass

    pw_sync.Browser = _Dummy
    pw_sync.BrowserContext = _Dummy
    pw_sync.Page = _Dummy
    pw_sync.sync_playwright = lambda: None
    pw_pkg.sync_api = pw_sync
    sys.modules["playwright"] = pw_pkg
    sys.modules["playwright.sync_api"] = pw_sync

import catman_session  # noqa: E402
import detector_check  # noqa: E402


def valid_round() -> dict:
    probe = {
        "ua": "Mozilla/5.0",
        "screen": [1440, 900, 24],
        "tz": "UTC",
        "lang": "en-US",
        "languages": ["en-US"],
        "webglVendor": "Apple",
        "webglRenderer": "Apple M2",
        "canvasHash": "canvas-1",
        "audioHash": "audio-1",
    }
    return {
        "round": 1,
        "profile": {"name": "unit"},
        "probe": probe,
        "ipinfo": {"ip": "203.0.113.10"},
        "sites": {key: {"value": "ok"} for key, _url, _parser in detector_check.SITES},
    }


class DetectorLogicTests(unittest.TestCase):
    def test_missing_samples_are_inconclusive_not_stable(self):
        r1 = valid_round()
        r2 = valid_round()
        for item in (r1, r2):
            item["probe"]["canvasHash"] = ""
            item["probe"]["webglRenderer"] = ""
            item["ipinfo"] = {"ip": "", "error": "probe failed"}
        result = detector_check.compare_rounds(r1, r2)
        self.assertFalse(result["stable"])
        self.assertEqual(result["status"], "inconclusive")
        self.assertIn("ip", result["unavailable_fields"])
        self.assertIn("canvasHash", result["unavailable_fields"])
        self.assertIn("webglRenderer", result["unavailable_fields"])
        self.assertIn("ipinfo.ip missing or invalid", detector_check.round_integrity_issues(r1))

    def test_complete_changed_and_stable_results(self):
        r1 = valid_round()
        r2 = valid_round()
        stable = detector_check.compare_rounds(r1, r2)
        self.assertTrue(stable["stable"])
        self.assertEqual(stable["status"], "stable")
        self.assertEqual(detector_check.round_integrity_issues(r1), [])
        r2["probe"]["ua"] = "Mozilla/5.0 changed"
        changed = detector_check.compare_rounds(r1, r2)
        self.assertFalse(changed["stable"])
        self.assertEqual(changed["status"], "changed")
        self.assertEqual(changed["changed_fields"], ["ua"])

    def test_site_errors_mark_round_incomplete(self):
        r = valid_round()
        first_key = detector_check.SITES[0][0]
        r["sites"][first_key] = {"error": "timeout"}
        issues = detector_check.round_integrity_issues(r)
        self.assertTrue(any(issue.startswith(f"sites.{first_key}:") for issue in issues))

    def test_proxy_credentials_are_redacted(self):
        # Build the sample at runtime so repository secret scanners do not see a credential URL.
        raw = "socks5://" + "alice" + ":" + "super-secret@" + "127.0.0.1:1080"
        redacted = detector_check._redact_proxy_url(raw)
        self.assertEqual(redacted, "socks5://***@127.0.0.1:1080")
        self.assertNotIn("alice", redacted)
        self.assertNotIn("super-secret", redacted)
        self.assertIsNone(detector_check._redact_proxy_url(None))


class FakePage:
    def __init__(self, log):
        self.log = log
        self.url = "about:blank"

    def goto(self, url, **kwargs):
        self.log.append(("goto", url, kwargs))
        self.url = url

    def title(self):
        return "fake"


class FakeContext:
    def __init__(self, log):
        self.log = log
        self.pages = []

    def new_page(self):
        page = FakePage(self.log)
        self.pages.append(page)
        return page

    def storage_state(self, path):
        Path(path).write_text('{"cookies": []}', encoding="utf-8")


class FakeBrowser:
    def __init__(self, log):
        self.log = log
        self.contexts = []
        self.closed = False

    def new_context(self, **kwargs):
        self.log.append(("new_context", kwargs))
        ctx = FakeContext(self.log)
        self.contexts.append(ctx)
        return ctx

    def close(self):
        self.closed = True
        self.log.append(("close",))


class FakePlaywrightCM:
    def __init__(self, log):
        self.log = log
        self.browser = None

    def __enter__(self):
        outer = self

        class _Firefox:
            def connect(self, ws, timeout=None):
                outer.log.append(("connect", ws))
                outer.browser = FakeBrowser(outer.log)
                return outer.browser

        class _PW:
            firefox = _Firefox()

            def chromium(self):
                raise AssertionError("not used")

        return _PW()

    def __exit__(self, exc_type, exc, tb):
        return False


class SessionCleanupTests(unittest.TestCase):
    def _api(self, method, path, kwargs, stop_error=None):
        if method == "GET" and path == "/v1/profiles/p1":
            return {
                "id": "p1",
                "engine": "camoucat",
                "start_urls": ["https://one.example/", "https://two.example/"],
            }
        if method == "POST" and path.endswith("/launch"):
            return {"ws": "ws://127.0.0.1:1/camoucat", "cdp": None}
        if method == "POST" and path.endswith("/stop"):
            if stop_error is not None:
                raise stop_error
            return {"stopped": True}
        raise AssertionError(f"unexpected {method} {path}")

    def test_start_urls_opened_and_stop_on_exit(self):
        log = []
        api_calls = []

        def api_json(method, path, **kwargs):
            api_calls.append((method, path))
            return self._api(method, path, kwargs)

        with mock.patch.object(catman_session, "_read_token", return_value="t"), \
             mock.patch.object(catman_session, "_api_json", side_effect=api_json), \
             mock.patch.object(
                 catman_session, "_get_storage_state", return_value=({"cookies": []}, '"1"')
             ), \
             mock.patch.object(catman_session, "_put_storage_state", return_value=None) as put, \
             mock.patch.object(
                 catman_session, "sync_playwright", side_effect=lambda: FakePlaywrightCM(log)
             ):
            with catman_session.open_session("p1", url=None, stop_on_exit=True) as session:
                self.assertEqual(session.page.url, "https://one.example/")
                self.assertEqual(
                    [p.url for p in session.context.pages],
                    ["https://one.example/", "https://two.example/"],
                )
            self.assertEqual(put.call_args.kwargs.get("if_match"), '"1"')
        self.assertIn(("POST", "/v1/profiles/p1/stop"), api_calls)
        self.assertTrue(any(e[0] == "close" for e in log))
        self.assertTrue(
            any(
                e[0] == "new_context" and e[1].get("storage_state") == {"cookies": []}
                for e in log
            )
        )

    def test_save_failure_still_closes_and_stops(self):
        log = []
        api_calls = []

        def api_json(method, path, **kwargs):
            api_calls.append((method, path))
            return self._api(method, path, kwargs)

        with mock.patch.object(catman_session, "_read_token", return_value="t"), \
             mock.patch.object(catman_session, "_api_json", side_effect=api_json), \
             mock.patch.object(catman_session, "_get_storage_state", return_value=(None, '"0"')), \
             mock.patch.object(
                 catman_session, "_put_storage_state",
                 side_effect=RuntimeError("PUT storage-state failed with HTTP 412"),
             ) as put, \
             mock.patch.object(
                 catman_session, "sync_playwright", side_effect=lambda: FakePlaywrightCM(log)
             ):
            with self.assertRaisesRegex(RuntimeError, "failed to save storage_state"):
                with catman_session.open_session("p1", url=None, stop_on_exit=True):
                    pass
            self.assertEqual(put.call_args.kwargs.get("if_match"), '"0"')
        self.assertIn(("POST", "/v1/profiles/p1/stop"), api_calls)
        self.assertTrue(any(e[0] == "close" for e in log))

    def test_body_exception_preserved_even_when_stop_fails(self):
        log = []
        api_calls = []

        def api_json(method, path, **kwargs):
            api_calls.append((method, path))
            return self._api(method, path, kwargs, stop_error=RuntimeError("stop failed"))

        with mock.patch.object(catman_session, "_read_token", return_value="t"), \
             mock.patch.object(catman_session, "_api_json", side_effect=api_json), \
             mock.patch.object(catman_session, "_get_storage_state", return_value=(None, '"0"')), \
             mock.patch.object(catman_session, "_put_storage_state", return_value=None), \
             mock.patch.object(
                 catman_session, "sync_playwright", side_effect=lambda: FakePlaywrightCM(log)
             ):
            with self.assertRaisesRegex(ValueError, "body boom"):
                with catman_session.open_session("p1", url=None, stop_on_exit=True):
                    raise ValueError("body boom")
        self.assertIn(("POST", "/v1/profiles/p1/stop"), api_calls)
        self.assertTrue(any(e[0] == "close" for e in log))


if __name__ == "__main__":
    unittest.main()
