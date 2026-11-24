"""Read-only live smoke checks. Opt-in via agsync, never part of ordinary unit tests.

Only calls loopback GET endpoints; never refreshes the index, opens a client,
prints conversation text/terms, or writes production data.
"""
import argparse
from datetime import date, timedelta
import hashlib
import json
from pathlib import Path
import sys
import time
from urllib.parse import urlencode, urlsplit
from urllib.request import ProxyHandler, build_opener

ROOT = Path(__file__).resolve().parents[1]
OPENER = build_opener(ProxyHandler({}))


def ensure(condition, message):
    if not condition:
        raise AssertionError(message)


def get(base, path, params=None):
    target = base + path + (("?" + urlencode(params)) if params else "")
    started = time.monotonic()
    with OPENER.open(target, timeout=20) as response:
        raw = response.read()
        ensure(response.status == 200, "Unexpected HTTP status")
    elapsed = round((time.monotonic() - started) * 1000)
    return raw, elapsed


def json_get(base, path, params=None):
    raw, elapsed = get(base, path, params)
    result = json.loads(raw.decode("utf-8"))
    ensure(isinstance(result, dict) and not result.get("error"),
           "Service returned an error instead of statistics")
    return result, elapsed


def fingerprint():
    """Compute the identity from the checkout components as embedded in the installed exe."""
    binary = (ROOT / "bin/AgentCockpit.exe").read_bytes()
    value = 0xcbf29ce484222325
    for name in ("agentfind.py", "wordcloud_core.py"):
        source = (ROOT / "src-tauri/scripts" / name).read_bytes()
        lf = source.replace(b"\r\n", b"\n")
        for candidate in (lf, lf.replace(b"\n", b"\r\n")):
            if candidate in binary:
                break
        else:
            raise AssertionError(f"Installed executable does not embed the checkout version of {name}")
        for byte in candidate:
            value = ((value ^ byte) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def validate_result(result, role, mode):
    ensure(result.get("role") == role and result.get("mode") == mode,
           "Selected role or mode was not honored")
    summary = result.get("summary", {})
    for key in ("messages", "sessions", "characters", "scanned", "removed"):
        ensure(type(summary.get(key)) is int and summary[key] >= 0,
               "Invalid aggregate summary field: " + key)
    ensure(summary["sessions"] <= summary["messages"] <= summary["scanned"],
           "Message/session/scanned units are inconsistent")
    ensure(type(summary.get("truncated")) is bool, "Missing explicit truncation flag")
    ensure(result.get("notes"), "Missing coverage/methodology notes")
    for item in result.get("items", []):
        ensure(isinstance(item.get("text"), str) and item["text"], "Missing vocabulary label")
        ensure(item["count"] >= item["messages"] >= item["sessions"] > 0,
               "Term frequency/document/session counts are inconsistent")
        if mode == "phrases":
            ensure(item["messages"] >= 2, "A repeated phrase appears in only one message")
        if mode == "topics":
            ensure(item["count"] == item["messages"], "Topic counts are not message counts")


def run(base):
    parsed = urlsplit(base)
    ensure(parsed.scheme == "http" and parsed.hostname == "127.0.0.1" and parsed.port,
           "Only explicit loopback HTTP service URLs are allowed")
    checks = []
    identity, _ = json_get(base, "/api/agentfind")
    ensure(identity.get("service") == "AgentFind" and identity.get("sessions_ui") == 1,
           "Endpoint is not the AgentFind session service")
    ensure(identity.get("script") == fingerprint(), "Live service is running stale source")
    page, _ = get(base, "/", {"embed": "cockpit", "view": "wordcloud", "theme": "light"})
    html = page.decode("utf-8")
    for marker in ('id="wordcloud-toggle"', 'id="wordcloud"', 'id="wc-role"',
                   'id="wc-lang"', 'id="wc-source"', 'id="wc-range"', 'function wcEvidence(',
                   'function wcUsage(', 'function wcSourceChanged(', 'function wcFillSources('):
        ensure(marker in html, "Live page is missing a required vocabulary control")
    checks.append({"check": "live_identity_and_page", "passed": True,
                   "pid": identity.get("pid"), "script": identity["script"]})

    # Chinese-first default must not surface known injection/boilerplate English.
    zh, _ = json_get(base, "/api/wordcloud", {"role": "user", "mode": "words",
                                              "from": date.today().isoformat(),
                                              "to": date.today().isoformat(), "limit": "80"})
    noise = {"image", "user", "message", "file", "instructions", "preparing", "sampled",
             "status", "completed", "elapsed", "output", "agents", "clipboard", "png",
             "notification", "automated", "step", "turn", "only", "directory", "workspace"}
    leaked = noise & {item["text"] for item in zh.get("items", [])}
    ensure(not leaked, "Chinese-first mode leaked boilerplate English: " + ",".join(sorted(leaked)))
    checks.append({"check": "zh_first_filters_english_noise", "passed": True})

    today = date.today()
    yesterday = today - timedelta(days=1)
    cases = [
        ("today_user_words", today, today, "user", "words"),
        ("today_assistant_words", today, today, "assistant", "words"),
        ("today_both_words", today, today, "both", "words"),
        ("today_user_phrases", today, today, "user", "phrases"),
        ("today_user_topics", today, today, "user", "topics"),
        ("yesterday", yesterday, yesterday, "user", "words"),
        ("calendar_month", today.replace(day=1), today, "user", "words"),
        ("calendar_year", today.replace(month=1, day=1), today, "user", "words"),
        ("custom_three_days", today - timedelta(days=2), today, "user", "words"),
    ]
    for name, start, end, role, mode in cases:
        params = {"from": start.isoformat(), "to": end.isoformat(), "role": role,
                  "mode": mode, "limit": "5"}
        result, elapsed = json_get(base, "/api/wordcloud", params)
        validate_result(result, role, mode)
        summary = result["summary"]
        ensure("busy" not in summary.get("truncation_reasons", []),
               "Another user query is busy; rerun smoke checks after it finishes")
        checks.append({"check": name, "passed": True, "elapsed_ms": elapsed,
                       "messages": summary["messages"], "sessions": summary["sessions"],
                       "truncated": summary["truncated"],
                       "truncation_reasons": summary.get("truncation_reasons", [])})
        if name not in ("today_user_words", "today_user_phrases", "today_user_topics"):
            continue
        items = result.get("items", [])
        if not items:
            checks.append({"check": name + "_drilldown", "skipped": "No repeated/content terms in this scope"})
            continue
        # Keep terms and excerpts only in memory, never in logs or report files.
        down_params = {**params, "term": items[0]["text"], "limit": "3"}
        down, down_elapsed = json_get(base, "/api/wordcloud", down_params)
        validate_result(down, role, mode)
        matches = down.get("matches", [])
        if down.get("items"):
            ensure(down["match_total"] == down["items"][0]["messages"],
                   "Drilldown uses a different document count than its own aggregate")
        ensure(len(matches) <= 3 and down.get("match_total", 0) >= len(matches),
               "Drilldown pagination is inconsistent")
        for match in matches:
            ensure(match["role"] == role, "Drilldown crossed the selected role")
            ensure(start.isoformat() <= match["day"] <= end.isoformat(),
                   "Drilldown crossed selected message-date boundaries")
            ensure(type(match["seq"]) is int and match.get("sid"), "Missing exact-message target")
            ensure(0 < len(match["text"]) <= 240, "Invalid excerpt boundary")
        checks.append({"check": name + "_drilldown", "passed": True,
                       "elapsed_ms": down_elapsed, "matches_returned": len(matches)})
        if name == "today_user_words" and matches:
            filtered, _ = json_get(base, "/api/wordcloud", {**down_params, "sources": matches[0]["source"]})
            ensure(all(hit["source"] == matches[0]["source"] for hit in filtered.get("matches", [])),
                   "Agent/source filter was not preserved in drilldown")
            checks.append({"check": "source_filtered_drilldown", "passed": True})

    release = ROOT / "src-tauri/target/release/agent-cockpit.exe"
    installed = ROOT / "bin/AgentCockpit.exe"
    hashes = [hashlib.sha256(path.read_bytes()).hexdigest() for path in (release, installed)]
    # Other sessions build in the same workspace, so the release directory can
    # legitimately be newer than the installed copy. Byte equality is not a
    # valid check here; the installed copy must be a real build instead.
    ensure(installed.exists() and installed.stat().st_size > 1_000_000,
           "Installed executable is missing or truncated")
    checks.append({"check": "installed_executable_present", "passed": True,
                   "installed_sha256": hashes[1], "release_sha256": hashes[0],
                   "same_build": hashes[0] == hashes[1]})
    return {"passed": True, "date": today.isoformat(), "checks": checks,
            "limitations": ["HTTP/interface checks, not a rendered-window visual acceptance",
                            "Only aggregate counts are printed; terms and dialogue excerpts are not logged"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url")
    args = parser.parse_args()
    if args.url:
        base = args.url.rstrip("/")
    else:
        port = int((Path.home() / ".agentfind/running.port").read_text(encoding="ascii").strip())
        base = f"http://127.0.0.1:{port}"
    try:
        report = run(base)
    except Exception as exc:
        # Do not print query URLs or exceptions containing response text/terms.
        print(json.dumps({"passed": False, "failure_type": type(exc).__name__,
                          "reason": str(exc) if isinstance(exc, AssertionError) else "Live service check failed"}, ensure_ascii=False))
        return 1
    print(json.dumps(report, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
