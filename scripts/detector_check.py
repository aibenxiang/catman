#!/usr/bin/env python3
"""Fingerprint and detector-site verification script for catman profiles."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple
from urllib.parse import urlsplit, urlunsplit

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from catman_session import open_session  # noqa: E402

COMPARE_FIELDS = [
    "ua",
    "screen",
    "tz",
    "lang",
    "languages",
    "webglVendor",
    "webglRenderer",
    "canvasHash",
    "audioHash",
    "ip",
]

PROBE_JS = r"""async () => {
  const result = {
    ua: navigator.userAgent || "",
    platform: navigator.platform || "",
    screen: [screen.width, screen.height, screen.colorDepth],
    dpr: window.devicePixelRatio || 1,
    tz: Intl.DateTimeFormat().resolvedOptions().timeZone || "",
    tzOffset: new Date().getTimezoneOffset(),
    lang: navigator.language || "",
    languages: Array.from(navigator.languages || []),
    hardwareConcurrency: navigator.hardwareConcurrency ?? null,
    deviceMemory: navigator.deviceMemory ?? null,
    webdriver: navigator.webdriver,
    pluginsCount: navigator.plugins ? navigator.plugins.length : 0,
    webglVendor: "",
    webglRenderer: "",
    canvasDataUrl: "",
    audioSampleSummary: "",
    webrtcCandidates: [],
    fonts: []
  };

  // WebGL vendor & renderer
  try {
    const glCanvas = document.createElement("canvas");
    const gl = glCanvas.getContext("webgl") || glCanvas.getContext("experimental-webgl");
    if (gl) {
      const dbg = gl.getExtension("WEBGL_debug_renderer_info");
      if (dbg) {
        result.webglVendor = String(gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL) || "");
        result.webglRenderer = String(gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) || "");
      } else {
        result.webglVendor = String(gl.getParameter(gl.VENDOR) || "");
        result.webglRenderer = String(gl.getParameter(gl.RENDERER) || "");
      }
    }
  } catch (e) {
    result.webglError = String(e);
  }

  // Fixed Canvas drawing
  try {
    const c = document.createElement("canvas");
    c.width = 240;
    c.height = 60;
    const ctx = c.getContext("2d");
    if (ctx) {
      ctx.textBaseline = "top";
      ctx.fillStyle = "#f60";
      ctx.fillRect(10, 8, 80, 22);
      ctx.fillStyle = "#069";
      ctx.font = "14px Arial, sans-serif";
      ctx.fillText("catman-canvas-probe-2026", 12, 12);
      ctx.strokeStyle = "rgba(102, 204, 0, 0.7)";
      ctx.beginPath();
      ctx.arc(160, 30, 18, 0, Math.PI * 2);
      ctx.stroke();
      result.canvasDataUrl = c.toDataURL();
    }
  } catch (e) {
    result.canvasError = String(e);
  }

  // Audio fingerprint via OfflineAudioContext
  try {
    const AudioCtx = window.OfflineAudioContext || window.webkitOfflineAudioContext;
    if (AudioCtx) {
      const ac = new AudioCtx(1, 44100, 44100);
      const osc = ac.createOscillator();
      osc.type = "triangle";
      osc.frequency.setValueAtTime(10000, ac.currentTime);
      const comp = ac.createDynamicsCompressor();
      comp.threshold.setValueAtTime(-50, ac.currentTime);
      comp.knee.setValueAtTime(40, ac.currentTime);
      comp.ratio.setValueAtTime(12, ac.currentTime);
      comp.attack.setValueAtTime(0, ac.currentTime);
      comp.release.setValueAtTime(0.25, ac.currentTime);
      osc.connect(comp);
      comp.connect(ac.destination);
      osc.start(0);
      const rendered = await Promise.race([
        ac.startRendering(),
        new Promise((_, reject) => setTimeout(() => reject(new Error("audio timeout")), 3000))
      ]);
      const dest = new Float32Array(rendered.length);
      rendered.copyFromChannel(dest, 0);
      const slice = [];
      for (let i = 4500; i < Math.min(4564, dest.length); i++) {
        slice.push(dest[i].toFixed(8));
      }
      result.audioSampleSummary = slice.join(",");
    }
  } catch (e) {
    result.audioError = String(e);
  }

  // WebRTC ICE candidates (<= 5.5s)
  try {
    if (typeof RTCPeerConnection === "function") {
      const candidates = await new Promise((resolve) => {
        const found = [];
        let settled = false;
        const pc = new RTCPeerConnection({
          iceServers: [{ urls: "stun:stun.l.google.com:19302" }]
        });
        const finish = () => {
          if (settled) return;
          settled = true;
          try { pc.close(); } catch (_) {}
          resolve(found);
        };
        const timer = setTimeout(finish, 5500);
        pc.onicecandidate = (ev) => {
          if (ev && ev.candidate && ev.candidate.candidate) {
            if (!found.includes(ev.candidate.candidate)) {
              found.push(ev.candidate.candidate);
            }
          } else if (!ev.candidate) {
            clearTimeout(timer);
            finish();
          }
        };
        pc.onicegatheringstatechange = () => {
          if (pc.iceGatheringState === "complete") {
            clearTimeout(timer);
            finish();
          }
        };
        try {
          pc.createDataChannel("catman-probe");
          pc.createOffer()
            .then((offer) => pc.setLocalDescription(offer))
            .catch(() => {
              clearTimeout(timer);
              finish();
            });
        } catch (_) {
          clearTimeout(timer);
          finish();
        }
      });
      result.webrtcCandidates = candidates;
    }
  } catch (e) {
    result.webrtcError = String(e);
  }

  // Sample 5 common fonts via canvas measureText width against base generics
  try {
    const sampleFonts = ["Arial", "Helvetica", "Times New Roman", "Courier New", "Georgia"];
    const c = document.createElement("canvas");
    const ctx = c.getContext("2d");
    if (ctx) {
      const text = "mmmmmmmmmmlli1234567890WWWW";
      const baseFamilies = ["monospace", "sans-serif", "serif"];
      const baseWidths = {};
      for (const b of baseFamilies) {
        ctx.font = `72px ${b}`;
        baseWidths[b] = ctx.measureText(text).width;
      }
      for (const font of sampleFonts) {
        let detected = false;
        for (const b of baseFamilies) {
          ctx.font = `72px "${font}", ${b}`;
          if (Math.abs(ctx.measureText(text).width - baseWidths[b]) > 0.01) {
            detected = true;
            break;
          }
        }
        if (detected) {
          result.fonts.push(font);
        }
      }
    }
  } catch (e) {
    result.fontsError = String(e);
  }

  return result;
}"""


def _sha256_16(text: str) -> str:
    if not text:
        return ""
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def collect_local_probe(context: Any) -> Dict[str, Any]:
    page = context.new_page()
    try:
        page.goto("about:blank", wait_until="domcontentloaded", timeout=15000)
        raw = page.evaluate(PROBE_JS)
        canvas_data_url = raw.pop("canvasDataUrl", "") or ""
        audio_summary = raw.pop("audioSampleSummary", "") or ""
        raw["canvasHash"] = _sha256_16(canvas_data_url)
        raw["audioHash"] = _sha256_16(audio_summary)
        return raw
    finally:
        try:
            page.close()
        except Exception:
            pass


def fetch_ipinfo(context: Any) -> Dict[str, Any]:
    page = context.new_page()
    try:
        page.goto("https://ipinfo.io/json", wait_until="domcontentloaded", timeout=30000)
        body = page.inner_text("body").strip()
        data = json.loads(body)
        return {
            "ip": data.get("ip"),
            "city": data.get("city"),
            "region": data.get("region"),
            "country": data.get("country"),
            "org": data.get("org"),
            "timezone": data.get("timezone"),
        }
    except Exception as exc:
        return {"error": str(exc)}
    finally:
        try:
            page.close()
        except Exception:
            pass


def _excerpt_around(text: str, marker: str, length: int = 300, before: int = 0) -> str:
    idx = text.lower().find(marker.lower())
    if idx < 0:
        return ""
    start = max(0, idx - before)
    return re.sub(r"\s+", " ", text[start : start + length]).strip()


def _compact(text: str, limit: int = 200) -> str:
    return re.sub(r"\s+", " ", text).strip()[:limit]


def check_iphey(text: str) -> Dict[str, Any]:
    m = re.search(
        r"Your Digital Identity Looks[\s|:\n\r]+([A-Za-z][A-Za-z\s-]{0,40})",
        text,
        re.IGNORECASE,
    )
    verdict = m.group(1).strip().splitlines()[0].strip() if m else None
    snippet = _excerpt_around(text, "Your Digital Identity Looks", length=200) or _compact(text, 200)
    return {"iphey_verdict": verdict, "snippet": snippet}


def check_sannysoft(text: str) -> Dict[str, Any]:
    items: List[Dict[str, str]] = []
    failed_count = 0
    in_table = False
    pending_name: List[str] = []

    for raw_line in text.splitlines():
        if "\t" not in raw_line:
            stripped = raw_line.strip()
            if in_table and stripped:
                # Stop buffering if we hit a section footer/heading after the tables
                if len(pending_name) < 3:
                    pending_name.append(stripped)
                else:
                    pending_name = [stripped]
            continue

        left, right = raw_line.split("\t", 1)
        left_clean = left.strip()
        right_clean = right.strip()

        if left_clean.lower() in ("test name", "name") and right_clean.lower() == "result":
            in_table = True
            pending_name = []
            continue

        in_table = True
        name_parts = [*pending_name, *([left_clean] if left_clean else [])]
        pending_name = []
        name = " ".join(name_parts).strip()
        result = right_clean
        if not name:
            continue

        items.append({"name": name, "result": result})
        low = result.lower()
        if re.search(r"\bfail(?:ed)?\b", low) or "inconsistent" in low:
            failed_count += 1

    return {
        "total_items": len(items),
        "failed_count": failed_count,
        "items": items,
    }


def check_browserleaks_canvas(text: str) -> Dict[str, Any]:
    m_ctx = re.search(r"Your Canvas Fingerprint.{0,240}", text, re.IGNORECASE | re.DOTALL)
    region = m_ctx.group(0) if m_ctx else text
    m_hex = re.search(r"\b[0-9a-fA-F]{32}\b", region)
    if m_hex:
        return {"canvas_fingerprint": m_hex.group(0), "snippet": _compact(region, 200)}
    snippet = _excerpt_around(text, "Your Canvas Fingerprint", length=200) or _compact(text, 200)
    return {"canvas_fingerprint": None, "snippet": snippet}


def check_browserleaks_webrtc(text: str) -> Dict[str, Any]:
    snippet = _excerpt_around(text, "Your Remote IP", length=300) or _compact(text, 200)
    return {"snippet": snippet}


def check_ipleak(text: str) -> Dict[str, Any]:
    ip_part = _excerpt_around(text, "Your IP addresses", length=300)
    dns_lines = [ln.strip() for ln in text.splitlines() if "dns" in ln.lower()]
    dns_part = " | ".join(dns_lines[:5])[:300]
    if not ip_part and not dns_part:
        return {"snippet": _compact(text, 200)}
    return {"ip_excerpt": ip_part, "dns_excerpt": dns_part}


def check_pixelscan(text: str) -> Dict[str, Any]:
    for marker in ("Consistent", "Inconsistent", "Masking", "Browser Fingerprint", "Your IP"):
        ex = _excerpt_around(text, marker, length=200, before=20)
        if ex:
            return {"snippet": ex}
    return {"snippet": _compact(text, 200)}


def check_creepjs(text: str) -> Dict[str, Any]:
    m = re.search(r"FP ID:\s*([A-Za-z0-9_-]+)", text)
    fp_id = m.group(1) if m else None
    ex = _excerpt_around(text, "FP ID:", length=200) or _compact(text, 200)
    return {"fp_id": fp_id, "snippet": ex}


def check_whoer(text: str) -> Dict[str, Any]:
    ex = (
        _excerpt_around(text, "WHOX IP Score", length=200)
        or _excerpt_around(text, "Your anonymity", length=200)
        or _compact(text, 200)
    )
    return {"snippet": ex}


SITES = [
    ("iphey", "https://iphey.com/", check_iphey),
    ("sannysoft", "https://bot.sannysoft.com/", check_sannysoft),
    ("browserleaks_canvas", "https://browserleaks.com/canvas", check_browserleaks_canvas),
    ("browserleaks_webrtc", "https://browserleaks.com/webrtc", check_browserleaks_webrtc),
    ("ipleak", "https://ipleak.net/", check_ipleak),
    ("pixelscan", "https://pixelscan.net/", check_pixelscan),
    ("creepjs", "https://abrahamjuliot.github.io/creepjs/", check_creepjs),
    ("whoer", "https://whoer.net/", check_whoer),
]


def visit_site(context: Any, url: str, parser: Any) -> Dict[str, Any]:
    page = context.new_page()
    try:
        page.goto(url, wait_until="domcontentloaded", timeout=45000)
        page.wait_for_timeout(5000)
        body_text = page.inner_text("body")
        parsed = parser(body_text)
        parsed["url"] = page.url
        return parsed
    except Exception as exc:
        return {"url": url, "error": str(exc)}
    finally:
        try:
            page.close()
        except Exception:
            pass


def _redact_proxy_url(raw: Any) -> Optional[str]:
    """Keep a proxy address useful for diagnostics but never persist credentials."""
    if not isinstance(raw, str) or not raw.strip():
        return None
    try:
        parts = urlsplit(raw.strip())
        netloc = parts.netloc
        if "@" in netloc:
            netloc = "***@" + netloc.rsplit("@", 1)[1]
        return urlunsplit((parts.scheme, netloc, parts.path, parts.query, parts.fragment))
    except ValueError:
        return "***"


def run_single_round(profile_id: str, round_index: int) -> Dict[str, Any]:
    with open_session(profile_id, url=None, stop_on_exit=True) as session:
        probe = collect_local_probe(session.context)
        ipinfo = fetch_ipinfo(session.context)
        sites: Dict[str, Any] = {}
        for key, site_url, parser in SITES:
            print(f"  [round {round_index}] visiting {site_url} ...", flush=True)
            sites[key] = visit_site(session.context, site_url, parser)

        return {
            "round": round_index,
            "checked_at_utc": datetime.now(timezone.utc).isoformat(),
            "profile": {
                "id": session.profile.get("id"),
                "name": session.profile.get("name"),
                "engine": session.profile.get("engine", session.engine),
                "os": session.profile.get("os"),
                "proxy_url": _redact_proxy_url(session.profile.get("proxy_url")),
            },
            "probe": probe,
            "ipinfo": ipinfo,
            "sites": sites,
        }


def _is_valid_field(field: str, value: Any, round_data: Dict[str, Any]) -> bool:
    """Whether a comparable field contains a real sample (not a missing/error value)."""
    probe = round_data.get("probe") or {}
    if field == "ip":
        info = round_data.get("ipinfo") or {}
        return (
            not info.get("error")
            and isinstance(value, str)
            and bool(value.strip())
        )
    if field == "screen":
        return (
            isinstance(value, list)
            and len(value) >= 2
            and all(isinstance(v, int) for v in value[:3])
        )
    if field == "languages":
        return (
            isinstance(value, list)
            and len(value) > 0
            and all(isinstance(v, str) and bool(v.strip()) for v in value)
        )
    if field == "canvasHash":
        return bool(value) and not probe.get("canvasError")
    if field == "audioHash":
        return bool(value) and not probe.get("audioError")
    if field in ("webglVendor", "webglRenderer"):
        return isinstance(value, str) and bool(value.strip()) and not probe.get("webglError")
    return isinstance(value, str) and bool(value.strip())


def round_integrity_issues(round_data: Dict[str, Any]) -> List[str]:
    """List missing/error samples that make a round unusable as stable evidence."""
    issues: List[str] = []
    probe = round_data.get("probe")
    if not isinstance(probe, dict):
        issues.append("probe missing")
        probe = {}
    for field in COMPARE_FIELDS:
        value = (
            (round_data.get("ipinfo") or {}).get("ip")
            if field == "ip"
            else probe.get(field)
        )
        if not _is_valid_field(field, value, round_data):
            issues.append(f"{'ipinfo' if field == 'ip' else 'probe'}.{field} missing or invalid")
    sites = round_data.get("sites")
    if not isinstance(sites, dict):
        issues.append("sites missing")
        sites = {}
    for key, _url, _parser in SITES:
        site = sites.get(key)
        if not isinstance(site, dict):
            issues.append(f"sites.{key} missing")
        elif site.get("error"):
            issues.append(f"sites.{key}: {str(site['error'])[:120]}")
    return issues


def compare_rounds(r1: Dict[str, Any], r2: Dict[str, Any]) -> Dict[str, Any]:
    def extract_field(round_data: Dict[str, Any], field: str) -> Any:
        if field == "ip":
            return round_data.get("ipinfo", {}).get("ip")
        return round_data.get("probe", {}).get(field)

    changed_fields: List[str] = []
    unavailable_fields: List[str] = []
    diffs: Dict[str, Dict[str, Any]] = {}
    for field in COMPARE_FIELDS:
        v1 = extract_field(r1, field)
        v2 = extract_field(r2, field)
        if not (_is_valid_field(field, v1, r1) and _is_valid_field(field, v2, r2)):
            unavailable_fields.append(field)
            continue
        if v1 != v2:
            changed_fields.append(field)
            diffs[field] = {"round1": v1, "round2": v2}

    if unavailable_fields:
        status = "inconclusive"
    elif changed_fields:
        status = "changed"
    else:
        status = "stable"
    return {
        "stable": status == "stable",
        "status": status,
        "changed_fields": changed_fields,
        "unavailable_fields": unavailable_fields,
        "diffs": diffs,
    }


def _site_summary_line(key: str, data: Dict[str, Any]) -> str:
    if "error" in data:
        return f"error: {data['error'][:120]}"
    if key == "iphey":
        return f"verdict={data.get('iphey_verdict') or 'unknown'} | {data.get('snippet', '')[:120]}"
    if key == "sannysoft":
        return f"failed_count={data.get('failed_count')} / total={data.get('total_items')}"
    if key == "browserleaks_canvas":
        fp = data.get("canvas_fingerprint") or "N/A"
        return f"fp={fp} | {data.get('snippet', '')[:120]}"
    if key == "ipleak":
        return f"{data.get('ip_excerpt', '')[:120]} | DNS: {data.get('dns_excerpt', '')[:100]}"
    if key == "creepjs":
        return f"fp_id={data.get('fp_id') or 'N/A'} | {data.get('snippet', '')[:120]}"
    return data.get("snippet", "")[:160]


def render_markdown(report: Dict[str, Any]) -> str:
    r1 = report["rounds"][0]
    probe = r1["probe"]
    ipinfo = r1["ipinfo"]
    sites = r1["sites"]
    prof = r1["profile"]

    ip_line = (
        f"{ipinfo.get('ip', 'N/A')} ({ipinfo.get('country', '')}/{ipinfo.get('region', '')}/{ipinfo.get('city', '')}, {ipinfo.get('org', '')})"
        if "error" not in ipinfo
        else f"error: {ipinfo['error']}"
    )
    tz_lang = f"{probe.get('tz')} (offset {probe.get('tzOffset')}) / {probe.get('lang')} {probe.get('languages')}"
    webrtc_list = probe.get("webrtcCandidates", [])
    webrtc_str = f"{len(webrtc_list)} 条: {webrtc_list}" if webrtc_list else "[]"
    iphey_verdict = sites.get("iphey", {}).get("iphey_verdict") or sites.get("iphey", {}).get("error") or "未知"
    sanny_failed = sites.get("sannysoft", {}).get("failed_count")
    sanny_str = str(sanny_failed) if sanny_failed is not None else f"error: {sites.get('sannysoft', {}).get('error')}"

    lines = [
        f"# 检测站对照报告 · {prof.get('name')} ({prof.get('id')})",
        "",
        f"- 生成时间（UTC）：`{report['generated_at_utc']}`",
        f"- 引擎 / 系统 / 代理：`{prof.get('engine', 'camoucat')}` / `{prof.get('os')}` / `{prof.get('proxy_url') or '直连'}`",
        "",
        "## 核心摘要（第 1 轮）",
        "",
        "| 指标 | 实测值 |",
        "|---|---|",
        f"| 出口 IP（ipinfo） | `{ip_line}` |",
        f"| 时区 / 语言 | `{tz_lang}` |",
        f"| User-Agent | `{probe.get('ua')}` |",
        f"| 屏幕 / DPR | `{probe.get('screen')}` / `{probe.get('dpr')}` |",
        f"| WebGL | `{probe.get('webglVendor')}` / `{probe.get('webglRenderer')}` |",
        f"| canvasHash | `{probe.get('canvasHash')}` |",
        f"| audioHash | `{probe.get('audioHash')}` |",
        f"| WebRTC 候选 | `{webrtc_str}` |",
        f"| 抽样字体（5选） | `{probe.get('fonts')}` |",
        f"| iphey 判定 | `{iphey_verdict}` |",
        f"| sannysoft failed 数 | `{sanny_str}` |",
        "",
        "## 各检测站摘要",
        "",
        "| 站点 | 摘要 |",
        "|---|---|",
    ]
    for key, _, _ in SITES:
        summary = _site_summary_line(key, sites.get(key, {})).replace("|", "\\|").replace("\n", " ")
        lines.append(f"| `{key}` | {summary} |")

    if "compare" in report:
        cmp_res = report["compare"]
        lines.extend(
            [
                "",
                "## 两轮一致性对比（`--compare`）",
                "",
                f"- `status`: `{cmp_res['status']}`",
                f"- `stable`: `{str(cmp_res['stable']).lower()}`",
                f"- `changed_fields`: `{cmp_res['changed_fields']}`",
                f"- `unavailable_fields`: `{cmp_res.get('unavailable_fields', [])}`",
            ]
        )
        if cmp_res["diffs"]:
            lines.append("")
            lines.append("| 变化字段 | 第 1 轮 | 第 2 轮 |")
            lines.append("|---|---|---|")
            for k, v in cmp_res["diffs"].items():
                lines.append(f"| `{k}` | `{v['round1']}` | `{v['round2']}` |")

    integrity = report.get("integrity")
    if integrity is not None:
        lines.extend(
            [
                "",
                "## 采样完整性",
                "",
                f"- `complete`: `{str(integrity['complete']).lower()}`",
            ]
        )
        for issue in integrity.get("issues", []):
            lines.append(f"- `{issue}`")

    lines.append("")
    return "\n".join(lines)


def sanitize_filename(name: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._-]+", "_", name.strip())
    return cleaned or "profile"


def _write_private_text(path: Path, text: str) -> None:
    """Write a diagnostic report containing profile metadata with 0600 permissions."""
    fd = os.open(str(path), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        handle.write(text)
    try:
        os.chmod(path, 0o600)
    except OSError:
        pass


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run local fingerprint probes and detector site checks on a catman profile."
    )
    parser.add_argument("profile_id", help="Target profile ID")
    parser.add_argument(
        "--compare",
        action="store_true",
        help="Run two rounds (stop_on_exit=True between rounds) and compare stability",
    )
    parser.add_argument("--out-dir", default="reports", help="Output directory (default: reports)")
    args = parser.parse_args()

    rounds: List[Dict[str, Any]] = []
    print(f"[detector] Running round 1 for profile {args.profile_id} ...", flush=True)
    rounds.append(run_single_round(args.profile_id, 1))

    compare_result: Optional[Dict[str, Any]] = None
    if args.compare:
        print(f"[detector] Running round 2 for profile {args.profile_id} ...", flush=True)
        rounds.append(run_single_round(args.profile_id, 2))
        compare_result = compare_rounds(rounds[0], rounds[1])

    integrity_issues: List[str] = []
    for round_data in rounds:
        for issue in round_integrity_issues(round_data):
            integrity_issues.append(f"round {round_data['round']}: {issue}")
    integrity_complete = not integrity_issues and (
        compare_result is None or not compare_result["unavailable_fields"]
    )

    exit_code = 0
    if compare_result is not None:
        if not integrity_complete:
            exit_code = 3  # inconclusive: required samples or detector sites failed
        elif not compare_result["stable"]:
            exit_code = 2  # complete data but changed between rounds
    elif integrity_issues:
        exit_code = 3

    now_utc = datetime.now(timezone.utc)
    ts = now_utc.strftime("%Y%m%dT%H%M%SZ")
    profile_name = sanitize_filename(rounds[0]["profile"].get("name") or args.profile_id)
    out_dir = Path(args.out_dir)
    out_dir_existed = out_dir.exists()
    out_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    if not out_dir_existed:
        try:
            os.chmod(out_dir, 0o700)
        except OSError:
            pass

    stem = f"detector_{profile_name}_{ts}"
    json_path = out_dir / f"{stem}.json"
    md_path = out_dir / f"{stem}.md"

    report: Dict[str, Any] = {
        "generated_at_utc": now_utc.isoformat(),
        "profile_id": args.profile_id,
        "rounds": rounds,
        "integrity": {
            "complete": integrity_complete,
            "issues": integrity_issues,
        },
    }
    if compare_result is not None:
        report["compare"] = compare_result

    _write_private_text(
        json_path, json.dumps(report, indent=2, ensure_ascii=False) + "\n"
    )
    _write_private_text(md_path, render_markdown(report))

    print(f"json_report: {json_path}")
    print(f"md_report:   {md_path}")
    print(f"integrity: complete={str(integrity_complete).lower()} issues={len(integrity_issues)}")
    if compare_result is not None:
        print(
            f"compare: status={compare_result['status']} stable={compare_result['stable']} "
            f"changed_fields={compare_result['changed_fields']} "
            f"unavailable_fields={compare_result['unavailable_fields']}"
        )
    if exit_code == 3:
        print("detector result is INCOMPLETE/INCONCLUSIVE (exit 3)", file=sys.stderr)
    elif exit_code == 2:
        print("detector result CHANGED between rounds (exit 2)", file=sys.stderr)
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
