"""Read-only local usage adapters. No credentials or conversation text leave this process.

Cache files contain only record identifiers, dates, model names and numeric counters.
Actual provider totals and visible-text estimates always remain separate.
"""
import datetime as dt
from contextlib import closing
import hashlib
import json
import math
import os
from pathlib import Path
import sqlite3
import shutil
import subprocess
import sys

CACHE_VERSION = 13
METRICS = ("tokens", "exact_tokens", "estimated_tokens", "input_tokens", "output_tokens",
           "cached_tokens", "cache_read_tokens", "cache_write_tokens", "uncached_input_tokens",
           "cache_samples", "requests", "failures", "timed_output_tokens", "duration_ms",
           "timing_samples", "ttft_ms", "ttft_samples",
           "cost_usd", "cost_priced_requests", "cost_unpriced_requests")


def number(value):
    try:
        n = float(value)
        return n if math.isfinite(n) and n >= 0 else 0.0
    except (ValueError, TypeError):
        return 0.0


def first_number(obj, *keys):
    for key in keys:
        if key in obj and obj[key] is not None:
            return number(obj[key])
    return 0.0


def local_day(value):
    try:
        if isinstance(value, (float, int)):
            value = value / 1000 if value > 10**11 else value
            return dt.datetime.fromtimestamp(value).date().isoformat()
        text = str(value or "")
        if len(text) == 10:
            return dt.date.fromisoformat(text).isoformat()
        return dt.datetime.fromisoformat(text.replace("Z", "+00:00")).astimezone().date().isoformat()
    except (ValueError, TypeError, OverflowError, OSError):
        return ""


def millis(value):
    try:
        if isinstance(value, (float, int)):
            return value if value > 10**11 else value * 1000
        return dt.datetime.fromisoformat(str(value).replace("Z", "+00:00")).timestamp() * 1000
    except (ValueError, TypeError, OverflowError, OSError):
        return None


def precise_timestamp(value):
    """Seconds since epoch only if the record actually specifies a time of day.

    A date-only billing row is not a midnight event and must not create a fake
    hourly spike. Invalid, non-finite and non-positive times are unavailable.
    """
    if isinstance(value, bool) or value is None:
        return None
    if isinstance(value, str):
        text = value.strip()
        if len(text) <= 10 or not ("T" in text or " " in text):
            return None
    try:
        ms = millis(value)
        if ms is None or not math.isfinite(ms) or ms <= 0:
            return None
        return ms / 1000
    except (TypeError, ValueError, OverflowError):
        return None


def visible_text(value):
    if isinstance(value, str):
        return value
    if isinstance(value, list):
        return "\n".join(part for x in value if (part := visible_text(x)))
    if isinstance(value, dict):
        # Deliberately exclude image/base64, reasoning signatures and serialized tool payloads.
        if value.get("type") in ("text", "input_text", "output_text"):
            return str(value.get("text") or "")
        if value.get("type") == "tool_result":
            return visible_text(value.get("content"))
    return ""


def estimate(text):
    # A disclosed character heuristic, not a tokenizer or reconstructed billing record.
    cjk = sum(1 for ch in text if "\u2e80" <= ch <= "\u9fff" or "\uac00" <= ch <= "\ud7af"
              or "\uf900" <= ch <= "\ufaff" or ord(ch) >= 0x20000)
    return math.ceil(cjk + (len(text) - cjk) / 4) if text else 0


def usage_cache_parts(usage):
    if not isinstance(usage, dict):
        return None, None
    read = recorded_field(usage, "cached_input_tokens", "cache_read_input_tokens", "cacheReadTokens", "cacheRead", "cached_tokens")
    write = recorded_field(usage, "cache_creation_input_tokens", "cacheWriteTokens", "cacheWrite")
    if read is None:
        read = recorded_field(usage.get("cache"), "read")
    if write is None:
        write = recorded_field(usage.get("cache"), "write")
    for key in ("prompt_tokens_details", "input_tokens_details", "inputTokensDetails"):
        if read is None:
            read = recorded_field(usage.get(key), "cached_tokens", "cacheReadTokens")
    return read, write


def usage_tokens(usage, style="standard"):
    if not isinstance(usage, dict):
        return (0, 0, 0, 0)
    i = first_number(usage, "input_tokens", "prompt_tokens", "inputTokens", "input")
    o = first_number(usage, "output_tokens", "completion_tokens", "outputTokens", "output")
    read, write = usage_cache_parts(usage)
    read, write = read or 0, write or 0
    total = first_number(usage, "total_tokens", "totalTokens", "total")
    if total <= 0:
        # Anthropic/Claude and OpenCode split cache out; OpenAI and Codex include it in input.
        exclusive = style in ("claude", "opencode", "minimax", "dsh")
        total = i + o + (read + write if exclusive else 0)
        # OpenCode's reasoning is a separate counter from output. The new
        # session_message table no longer stores the old table's total field.
        if style == "opencode":
            total += number(usage.get("reasoning"))
    return (i, o, read + write, total)


def recorded_number(value):
    if value is None or isinstance(value, bool):
        return None
    try:
        n = float(value)
        return n if math.isfinite(n) and n >= 0 else None
    except (ValueError, TypeError):
        return None


def recorded_field(obj, *keys):
    if not isinstance(obj, dict):
        return None
    for key in keys:
        if key in obj and (n := recorded_number(obj[key])) is not None:
            return n
    return None


def safe_label(value, fallback):
    # A model/provider object can contain credentials; never stringify the object.
    if isinstance(value, dict):
        value = next((value[k] for k in ("id", "name", "model", "provider")
                      if isinstance(value.get(k), str)), None)
    if not isinstance(value, str):
        return fallback
    return "".join(ch for ch in value if ch >= " " and ch != "\x7f")[:256] or fallback


def outcome(value, failure=False):
    key = str(value or "").lower().replace("_", "-")
    if key in ("aborted", "cancelled", "canceled", "cancel"):
        return "cancelled"
    if key in ("interrupted", "incomplete"):
        return "interrupted"
    if failure or key in ("error", "failed", "failure"):
        return "failed"
    if key in ("completed", "complete", "success", "succeeded", "ok", "stop", "end-turn",
               "endturn", "tool-use", "tooluse", "tool-calls", "length", "max-tokens"):
        return "completed"
    if key in ("running", "in-progress", "pending", "streaming"):
        return "in_progress"
    return "recorded"


def event(identity, session, timestamp, model="", provider="", usage=None, style="standard",
          estimated=0, input_estimate=0, output_estimate=0, requests=1, failure=False,
          duration=None, ttft=None, status=None, status_code=None, started_at=None,
          record_basis="usage_record", dedup_key=None):
    i, o, cache, total = usage_tokens(usage, style)
    cache_read, cache_write = usage_cache_parts(usage)
    exclusive_cache = style in ("claude", "opencode", "minimax", "dsh")
    input_count = recorded_field(usage, "input_tokens", "prompt_tokens", "inputTokens", "input")
    uncached_input = input_count
    if not exclusive_cache:
        uncached_input = max(0, i - cache_read) if input_count is not None and cache_read is not None else None
    exact = total
    if total <= 0 and estimated:
        total, i, o = estimated, input_estimate, output_estimate
    output = recorded_field(usage, "output_tokens", "completion_tokens", "outputTokens", "output")
    wall, first = recorded_number(duration), recorded_number(ttft)
    code = recorded_number(status_code)
    code = int(code) if code is not None and code.is_integer() and 100 <= code <= 599 else None
    resolved = outcome(status, failure)
    row = dict.fromkeys(METRICS, 0.0)
    row.update(id=hashlib.sha256(str(identity).encode()).hexdigest(),
               session=str(session) if isinstance(session, (str, int)) else "unknown-session",
               date=local_day(timestamp), timestamp=precise_timestamp(timestamp),
               model=safe_label(model, "未记录模型"), provider=safe_label(provider, "未记录供应商"),
               tokens=total, exact_tokens=exact, estimated_tokens=total if not exact else 0,
               input_tokens=i, output_tokens=o, cached_tokens=cache,
               cache_read_tokens=cache_read, cache_write_tokens=cache_write,
               uncached_input_tokens=uncached_input,
               cache_samples=int(cache_read is not None and uncached_input is not None),
               requests=requests, failures=int(resolved == "failed"), outcome=resolved,
               request_duration_ms=wall, first_content_ms=first, observed_output_tokens=output,
               request_started_at=precise_timestamp(started_at), status_code=code,
               record_basis=record_basis, phase_timing_compatible=style != "dsh",
               usage_recorded=isinstance(usage, dict) and any(recorded_number(v) is not None
                   for k, v in usage.items() if k in ("input_tokens", "prompt_tokens", "inputTokens",
                       "output_tokens", "completion_tokens", "outputTokens", "total_tokens", "totalTokens",
                       "input", "output", "total", "cache_read_input_tokens", "cacheReadTokens", "cached_input_tokens")))
    if dedup_key:
        row["dedup_key"] = hashlib.sha256(str(dedup_key).encode()).hexdigest()
    if output is not None and wall is not None and wall > 0:
        row.update(timed_output_tokens=output, duration_ms=wall, timing_samples=1)
    if first is not None:
        row.update(ttft_ms=first, ttft_samples=1)
    return row


def json_lines(path):
    try:
        with path.open(encoding="utf-8-sig", errors="replace") as handle:
            for line in handle:
                try:
                    item = json.loads(line)
                    if isinstance(item, dict):
                        yield item
                except (ValueError, TypeError):
                    continue
    except OSError:
        # A failed read is distinct from an empty log; the outer collector
        # reports this without leaking source paths or conversation content.
        raise


def codex_file(path):
    records = []
    session, previous, previous_output_known = path.stem, None, False
    previous_cache = (None, None)
    model, provider = "", ""
    for index, item in enumerate(json_lines(path)):
        payload = item.get("payload") or {}
        if not isinstance(payload, dict):
            continue
        if item.get("type") == "session_meta":
            session = payload.get("id") or session
            provider = payload.get("model_provider") or payload.get("provider_id") or provider
        if item.get("type") == "turn_context":
            model = payload.get("model") or model
            provider = payload.get("model_provider") or payload.get("provider_id") or provider
        if payload.get("type") != "token_count":
            continue
        info = payload.get("info") or {}
        current, last = info.get("total_token_usage"), info.get("last_token_usage")
        current_tokens = usage_tokens(current, "codex") if isinstance(current, dict) else None
        current_output_known = recorded_field(current, "output_tokens", "completion_tokens", "outputTokens", "output") is not None
        current_cache = usage_cache_parts(current)
        if current_tokens is not None and current_tokens == previous:
            previous_cache = current_cache
            previous_output_known = previous_output_known or current_output_known
            continue
        if current_tokens is not None and previous is not None and current_tokens[3] >= previous[3]:
            values = [max(0, a - b) for a, b in zip(current_tokens, previous)]
            increment = dict(zip(("input_tokens", "output_tokens", "cached_input_tokens", "total_tokens"), values))
            increment.pop("cached_input_tokens")
            for key, now_value, old_value, last_value in zip(
                    ("cached_input_tokens", "cache_creation_input_tokens"), current_cache, previous_cache, usage_cache_parts(last)):
                if now_value is not None and old_value is not None and now_value >= old_value:
                    increment[key] = now_value - old_value
                elif last_value is not None:
                    increment[key] = last_value
            output_known = current_output_known and previous_output_known
        elif isinstance(last, dict) and usage_tokens(last)[3] > 0:
            increment = dict(last)
            output_known = recorded_field(last, "output_tokens", "completion_tokens", "outputTokens", "output") is not None
        elif current_tokens is not None:
            increment = dict(current)
            output_known = current_output_known
        else:
            continue
        if not output_known:
            for key in ("output_tokens", "completion_tokens", "outputTokens", "output"):
                increment.pop(key, None)
        if current_tokens is not None:
            previous, previous_output_known, previous_cache = current_tokens, current_output_known, current_cache
        if usage_tokens(increment)[3] <= 0:
            continue
        identity = "%s:%s:%s" % (session, item.get("timestamp", index), json.dumps(current or increment, sort_keys=True))
        records.append(event(identity, session, item.get("timestamp"), model, provider, usage=increment, record_basis="usage_event"))
    return records


def message_file(path, app):
    groups = {}
    session = path.stem if path.name != "messages.jsonl" else path.parent.name
    model = ""
    pending_input = 0
    is_wb = app in ("workbuddy", "workbuddy-intl", "codebuddy", "codebuddy-cn")
    for index, item in enumerate(json_lines(path)):
        session = item.get("sessionId") or item.get("session_id") or session
        typ = item.get("type")
        message = item.get("message") if isinstance(item.get("message"), dict) else item
        provider = item.get("providerData") or {}
        if not isinstance(provider, dict):
            provider = {}
        if typ == "runtime-config":
            model = item.get("model") or model
            continue
        role = message.get("role") or item.get("role") or typ
        if role == "user":
            pending_input += estimate(visible_text(message.get("content")))
            continue
        raw_usage = message.get("usage") or provider.get("usage") or item.get("usage")
        if role not in ("assistant", "model") and not (is_wb and typ in ("function_call", "model-usage")):
            continue
        if is_wb:
            message_id = provider.get("messageId") or item.get("id") or index
        else:
            message_id = message.get("id") or message.get("responseId") or item.get("message_id") or item.get("uuid") or item.get("id") or index
        key = str(session) + ":" + str(message_id)
        group = groups.setdefault(key, {"input_estimate": pending_input, "fragments": {}, "usage": {},
                                       "timestamp": item.get("timestamp") or message.get("timestamp"),
                                       "model": message.get("model") or provider.get("model") or provider.get("requestModelId") or model,
                                       "provider": message.get("provider") or provider.get("provider") or provider.get("providerId") or item.get("provider") or ""})
        pending_input = 0
        text = visible_text(message.get("content") or item.get("content"))
        fragment_key = item.get("uuid") or item.get("id") or hashlib.sha256(text.encode()).hexdigest()
        group["fragments"][str(fragment_key)] = estimate(text)
        style = "standard" if is_wb else "minimax" if app == "minimax" else "claude"
        if usage_tokens(raw_usage, style)[3] >= usage_tokens(group["usage"], style)[3]:
            group["usage"] = raw_usage
        group["style"] = style
        for target, fields in (("duration", ("duration_ms", "durationMs")),
                               ("ttft", ("time_to_first_token_ms", "first_token_ms", "ttft_ms"))):
            for obj in (message, provider, item):
                value = recorded_field(obj, *fields)
                if value is not None:
                    group[target] = max(group.get(target, value), value)
        group["status"] = message.get("stop_reason") or message.get("status") or provider.get("stopReason") or item.get("status") or group.get("status")
        group["failure"] = bool(message.get("error") or provider.get("error") or item.get("error") or group.get("failure"))
    records = []
    for key, group in groups.items():
        out = sum(group["fragments"].values())
        inp = group["input_estimate"]
        records.append(event(key, key.rsplit(":", 1)[0], group["timestamp"], group["model"], group["provider"],
                             group["usage"], group["style"], estimated=inp + out,
                             input_estimate=inp, output_estimate=out,
                             duration=group.get("duration"), ttft=group.get("ttft"),
                             status=group.get("status"), failure=group.get("failure", False),
                             record_basis="assistant_message"))
    return records


def connect(path):
    connection = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=2)
    connection.row_factory = sqlite3.Row
    connection.execute("PRAGMA query_only=ON")
    return connection


def sql_rows(connection, table, optional=False):
    # Only constant adapter-owned identifiers are accepted by callers.
    try:
        yield from connection.execute('SELECT * FROM "' + table + '"')
    except sqlite3.OperationalError as exc:
        if not optional or str(exc) != "no such table: " + table:
            raise


def zcode_db(path):
    records = []
    with closing(connect(path)) as con:
        for row in sql_rows(con, "model_usage"):
            row = dict(row)
            total = first_number(row, "provider_total_tokens", "computed_total_tokens")
            if total <= 0:
                total = first_number(row, "computed_total_tokens")
            u = dict(row)
            if total > 0:
                u["total_tokens"] = total
            records.append(event(row.get("id"), row.get("session_id"), row.get("started_at"),
                                 row.get("model_id"), row.get("provider_id"), u,
                                 failure=row.get("status") in ("error", "failed"),
                                 duration=row.get("duration_ms"), ttft=row.get("time_to_first_token_ms"),
                                  status=row.get("status"), status_code=row.get("status_code"),
                                  started_at=row.get("started_at"), record_basis="request_database"))
    return records


def opencode_db(path):
    records = {}
    with closing(connect(path)) as con:
        # The new table supersedes migrated IDs from the old table.
        for table in ("message", "session_message"):
            for raw in sql_rows(con, table, optional=True):
                row = dict(raw)
                try:
                    data = json.loads(row.get("data") or "{}")
                except (TypeError, ValueError):
                    continue
                if (row.get("type") or data.get("role")) != "assistant":
                    continue
                model = data.get("model") or {}
                if not isinstance(model, dict):
                    model = {"id": model}
                timing = data.get("time") or {}
                start = number(timing.get("created"))
                end = number(timing.get("completed"))
                first = number(timing.get("streamed"))
                records[str(row.get("id"))] = event(row.get("id"), row.get("session_id"), row.get("time_created"),
                    model.get("id") or data.get("modelID"), model.get("providerID") or data.get("providerID"),
                    data.get("tokens"), "opencode", failure=bool(data.get("error")),
                    duration=end - start if end > start > 0 else None,
                    ttft=first - start if first >= start > 0 else None,
                    status="failed" if data.get("error") else "completed" if end > start > 0 else "in_progress",
                    started_at=start if start > 0 else None, record_basis="request_database")
    return list(records.values())


def marvis_db(path):
    records = []
    with closing(connect(path)) as con:
        for index, raw in enumerate(sql_rows(con, "llm_token_usage")):
            row = dict(raw)
            records.append(event(row.get("id", index), row.get("conversation_id"), row.get("usage_date"),
                                 row.get("model_id") or row.get("model") or row.get("model_name"),
                                 usage={"total_tokens": row.get("total_tokens"),
                                        "input_tokens": row.get("input_tokens"),
                                        "output_tokens": row.get("output_tokens"),
                                        "cached_input_tokens": row.get("cached_tokens")}))
    return records


def astudio_db(path):
    """AStudio（讯飞 星辰/星火）把每轮消耗写成计费报告，落在 state.sqlite。

    `turn_billing_outbox.report_json.model_usages` 是厂商自己记的账：
    input/output/total/cached_input/reasoning_output 都在里面，还带 provider 与
    effective_model。同一个 turn 可能有多条 model_usage（子 turn 聚合），逐条计入。
    只读报告的用量字段，不碰 user_query 等对话内容。
    """
    records = []
    with closing(connect(path)) as con:
        for raw in sql_rows(con, "turn_billing_outbox", optional=True):
            row = dict(raw)
            payload = row.get("report_json")
            if not payload:
                continue
            try:
                report = json.loads(payload)
            except (TypeError, ValueError):
                continue
            if not isinstance(report, dict):
                continue
            stamp = report.get("started_at") or report.get("completed_at")
            session = report.get("session_id") or report.get("thread_id") or ""
            failed = str(report.get("turn_status") or "").lower() in ("failed", "error", "cancelled")
            usages = report.get("model_usages")
            if not isinstance(usages, list):
                continue
            for index, usage in enumerate(usages):
                if not isinstance(usage, dict):
                    continue
                model = usage.get("effective_model") or usage.get("requested_model") or ""
                identity = "%s:%s:%s" % (row.get("billing_turn_id"), index, model)
                records.append(event(identity, session or row.get("billing_account_id"),
                                     stamp, model, usage.get("provider") or "",
                                     usage=usage, failure=failed, status=report.get("turn_status"),
                                      duration=usage.get("duration_ms"), ttft=usage.get("time_to_first_token_ms"),
                                      started_at=stamp, record_basis="turn_billing"))
    return records


def qwenwork_agents_db(path):
    """千问办公新版桌面端（QwenWorkCN 2.7+）将对话写入 AppData/Roaming/QwenWorkCN/data/agents.db。

    该库 `messages` 表不记录精确 token usage（metadata 中仅有 modelId/providerName/durationMs/status，
    `agent_trajectory_log.payload` 为 QWTLM1 二进制载荷），因此只能基于 `parts` 中的可见文本做估算。
    仅提取可见文本长度并立即丢弃原文，不把对话内容写出进程。
    """
    records = []
    pending_input = {}
    with closing(connect(path)) as con:
        query = (
            'SELECT id, message_id, chat_id, sub_chat_id, sequence, role, parts, metadata, created_at '
            'FROM "messages" ORDER BY sub_chat_id, sequence, created_at, rowid'
        )
        try:
            rows = con.execute(query)
        except sqlite3.OperationalError as exc:
            if str(exc) == "no such table: messages":
                return records
            raise
        for raw in rows:
            row = dict(raw)
            role = str(row.get("role") or "").lower()
            meta = {}
            raw_meta = row.get("metadata")
            if raw_meta:
                try:
                    parsed = json.loads(raw_meta)
                    if isinstance(parsed, dict):
                        meta = parsed
                except (TypeError, ValueError):
                    pass
            chat_key = str(row.get("sub_chat_id") or row.get("chat_id") or "unknown-session")
            session = str(meta.get("sessionId") or chat_key)
            raw_parts = row.get("parts")
            parts = []
            if raw_parts:
                try:
                    parsed = json.loads(raw_parts)
                    if isinstance(parsed, list):
                        parts = parsed
                except (TypeError, ValueError):
                    parts = []
            text_est = estimate(visible_text(parts))
            if role == "user":
                pending_input[chat_key] = pending_input.get(chat_key, 0) + text_est
                continue
            if role not in ("assistant", "model"):
                continue
            inp = pending_input.pop(chat_key, 0)
            out = text_est
            if inp <= 0 and out <= 0:
                continue
            identity = "qwenwork-db:%s:%s" % (session, row.get("message_id") or row.get("id"))
            status = meta.get("status") or meta.get("taskStatus")
            records.append(event(
                identity,
                session,
                row.get("created_at"),
                meta.get("modelId") or "",
                meta.get("providerName") or "",
                usage=None,
                estimated=inp + out,
                input_estimate=inp,
                output_estimate=out,
                duration=meta.get("durationMs"),
                status=status,
                failure=str(status or "").lower() in ("failed", "error"),
                record_basis="assistant_message",
            ))
    return records


def dsh_bytes(path):
    limit = 128 * 1024 * 1024
    with path.open("rb") as handle:
        magic = handle.read(4)
    if magic != b"\x28\xb5\x2f\xfd":
        with path.open("rb") as handle:
            raw = handle.read(limit + 1)
    else:
        try:
            from compression import zstd
            with zstd.open(path, "rb") as handle:
                raw = handle.read(limit + 1)
        except ImportError:
            try:
                import zstandard
                with path.open("rb") as source, zstandard.ZstdDecompressor().stream_reader(source) as reader:
                    raw = reader.read(limit + 1)
            except ImportError:
                executable = shutil.which("zstd")
                if not executable or path.stat().st_size > limit:
                    raise ValueError("zstd unavailable or log exceeds bound")
                flags = {"creationflags": 0x08000000} if os.name == "nt" else {}
                result = subprocess.run([executable, "-dc", str(path)], stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, timeout=20, **flags)
                if result.returncode:
                    raise ValueError("zstd failed")
                raw = result.stdout
        except Exception as exc:
            raise ValueError("compressed usage log unavailable") from exc
    if len(raw) > limit:
        raise ValueError("usage log exceeds read bound")
    return raw


def stream_first_time(stream):
    times = []
    for part in stream if isinstance(stream, list) else []:
        if not isinstance(part, dict):
            continue
        kind = part.get("type")
        text = part.get("texts") or []
        chunk = part.get("chunk") or {}
        content = kind in ("text-chunks", "reasoning-chunks") and any(isinstance(s, str) and s.strip() for s in text)
        if kind == "tool-call-chunks":
            content = any(isinstance(part.get(k), str) and part[k].strip() for k in ("name", "arguments", "text"))
        if isinstance(chunk, dict) and chunk.get("type") in ("text-delta", "reasoning-delta", "tool-call-delta"):
            content = content or bool(chunk.get("text") or chunk.get("delta") or chunk.get("arguments"))
        if content and (stamp := precise_timestamp(part.get("time0", part.get("time")))) is not None:
            times.append(stamp * 1000)
    return min(times) if times else None


def dsh_file(path):
    records, pending = [], {}
    session, model, provider = path.parent.name, "", ""
    for index, line in enumerate(dsh_bytes(path).decode("utf-8", "replace").splitlines()):
        try:
            item = json.loads(line)
        except ValueError:
            continue
        if not isinstance(item, dict):
            continue
        kind, data = item.get("type"), item.get("data") or {}
        if kind == "session":
            session = item.get("id") or session
        if not isinstance(data, dict):
            continue
        at = millis(item.get("time"))
        key = (str(data.get("turn")), str(data.get("step")))
        if kind == "request/context":
            model, provider = data.get("model") or model, data.get("provider") or provider
        elif kind == "step/start":
            pending[key] = {"start": at, "first": None, "end": None}
        elif kind == "assistant/attempt":
            if key in pending:
                pending[key].update(first=stream_first_time(data.get("stream")), end=at)
        elif kind == "llm/retry":
            attempt = pending.get(key, {})
            failure = data.get("failure") if isinstance(data.get("failure"), dict) else {}
            start, first = attempt.get("start"), attempt.get("first")
            end = attempt.get("end") or at
            identity = "dsh-retry:" + str(data.get("retryId") or (str(session) + ":" + str(item.get("seq", index))))
            records.append(event(identity, session, item.get("time"), model, data.get("provider") or provider,
                failure=True, status="failed", status_code=failure.get("status") or failure.get("statusCode"),
                duration=end - start if end is not None and start is not None and end >= start else None,
                ttft=first - start if first is not None and start is not None and first >= start else None,
                started_at=start, record_basis="model_attempt", dedup_key=identity))
            if key in pending:
                pending[key].update(start=None, first=None, end=None)
        elif kind == "llm/retry-started":
            pending[key] = {"start": at, "first": None, "end": None}
        elif kind == "assistant/message":
            message = data.get("message") if isinstance(data.get("message"), dict) else {}
            source = message.get("source") if isinstance(message.get("source"), dict) else {}
            if source.get("kind") != "model" and not isinstance(data.get("usage"), dict):
                continue
            model, provider = source.get("model") or data.get("model") or model, source.get("provider") or data.get("provider") or provider
            replay = source.get("replayState") or {}
            response = replay.get("response") if isinstance(replay, dict) else {}
            response = response if isinstance(response, dict) else {}
            identity = "dsh-call:" + str(provider) + ":" + str(response.get("responseId") or message.get("id") or (str(session) + ":" + str(item.get("seq", index))))
            attempt = pending.pop(key, {})
            start, first = attempt.get("start"), stream_first_time(data.get("stream"))
            records.append(event(identity, session, item.get("time"), model, provider, data.get("usage"), "dsh",
                status=response.get("stopReason"),
                duration=at - start if at is not None and start is not None and at >= start else None,
                ttft=first - start if first is not None and start is not None and first >= start else None,
                started_at=start, record_basis="model_call", dedup_key=identity))
        elif kind == "turn/end":
            reason = data.get("reason") or {}
            reason = reason if isinstance(reason, dict) else {"kind": reason}
            candidates = [(k, v) for k, v in pending.items() if k[0] == key[0] and v.get("start") is not None]
            if candidates and outcome(reason.get("kind")) in ("failed", "cancelled", "interrupted"):
                _, attempt = max(candidates, key=lambda pair: pair[1]["start"])
                start, first, end = attempt["start"], attempt.get("first"), attempt.get("end") or at
                error = reason.get("error") if isinstance(reason.get("error"), dict) else {}
                identity = "dsh-end:" + str(session) + ":" + str(item.get("seq", index))
                records.append(event(identity, session, item.get("time"), model, provider,
                    status=reason.get("kind"), failure=reason.get("kind") == "error", status_code=error.get("status"),
                    duration=end - start if end is not None and end >= start else None,
                    ttft=first - start if first is not None and first >= start else None,
                    started_at=start, record_basis="model_attempt", dedup_key=identity))
            pending = {k: v for k, v in pending.items() if k[0] != key[0]}
    for key, attempt in pending.items():
        if attempt.get("start") is None:
            continue  # Backoff is not another model request.
        identity = "dsh-pending:" + str(session) + ":" + ":".join(key)
        records.append(event(identity, session, attempt["start"], model, provider, status="in_progress",
                             started_at=attempt["start"], record_basis="log_pending", dedup_key=identity))
    return records


def gemini_file(path):
    records = []
    data = json.loads(path.read_text(encoding="utf-8"))
    pending_input = 0
    session = data.get("sessionId") or path.stem
    for index, row in enumerate(data.get("messages") or []):
        if row.get("type") == "user":
            pending_input += estimate(visible_text(row.get("content")))
        elif row.get("type") in ("gemini", "model", "assistant"):
            tokens = row.get("tokens") or {}
            u = {"input_tokens": tokens.get("input"), "output_tokens": tokens.get("output"),
                 "total_tokens": tokens.get("total"), "cached_input_tokens": tokens.get("cached")}
            out = estimate(visible_text(row.get("content")))
            records.append(event(row.get("id", index), session, row.get("timestamp"), row.get("model"),
                                 "google", u, estimated=pending_input + out, input_estimate=pending_input,
                                 output_estimate=out))
            pending_input = 0
    return records


def paths_for(app, root):
    if app in ("codex", "chatgpt"):
        return [(p, "codex") for folder in ("sessions", "archived_sessions") for p in (root / folder).glob("**/*.jsonl")]
    if app in ("claude", "claude-code", "qoder", "qoder-cn", "qoderwork", "qwenwork", "qwenworkcn",
               "workbuddy", "workbuddy-intl", "codebuddy", "codebuddy-cn", "traework-cn", "trae-cn"):
        files = [(p, "messages") for p in (root / "projects").glob("**/*.jsonl")]
        if app in ("qwenwork", "qwenworkcn"):
            agents_db = root / "data" / "agents.db"
            if agents_db.is_file():
                files.append((agents_db, "qwenwork_db"))
        return files
    if app == "minimax":
        return [(p, "messages") for p in (root / "v2" / "sessions").glob("**/messages.jsonl")]
    if app == "zcode":
        return [(root / "cli" / "db" / "db.sqlite", "zcode")]
    if app == "opencode":
        candidates = [root / "opencode.db", root / "data" / "opencode.db"]
        return [(p, "opencode") for p in candidates if p.is_file()][:1]
    if app == "marvis":
        return [(root / "database" / "data.db", "marvis")]
    if app == "astudio":
        return [(root / "state.sqlite", "astudio")]
    if app == "dsh":
        stores = [root / "sessions", *root.glob("profiles/*/sessions")]
        files = {p for store in stores for pattern in ("session*.jsonl", "session*.jsonl.zstd", "session*.jsonl.zst") for p in store.glob("**/" + pattern)}
        return [(p, "dsh") for p in sorted(files)]
    if app in ("gemini", "gemini-cli"):
        return [(p, "gemini") for p in (root / "tmp").glob("**/chats/session-*.json")]
    # Discovered clients can use an existing public log/database shape without a hard-coded app id.
    files = [(p, "messages") for p in (root / "projects").glob("**/*.jsonl")]
    files += [(p, "codex") for p in (root / "sessions").glob("**/*.jsonl")]
    files += [(p, "gemini") for p in (root / "tmp").glob("**/chats/session-*.json")]
    files += [(p, "auto_db") for p in (root / "opencode.db", root / "data/opencode.db", root / "cli/db/db.sqlite", root / "database/data.db", root / "state.sqlite") if p.is_file()]
    return files


def auto_db(path):
    with closing(connect(path)) as con:
        tables = {row[0] for row in con.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    if "model_usage" in tables:
        return zcode_db(path)
    if "turn_billing_outbox" in tables:
        return astudio_db(path)
    if "session_message" in tables or "message" in tables:
        return opencode_db(path)
    if "llm_token_usage" in tables:
        return marvis_db(path)
    return []


def fingerprint(path):
    values = []
    for p in (path, Path(str(path) + "-wal")):
        try:
            stat = p.stat()
            values.extend([stat.st_mtime_ns, stat.st_size])
        except OSError:
            values.extend([0, 0])
    return values


def blank_bucket():
    bucket = dict.fromkeys(METRICS, 0.0)
    bucket.update(_sessions=set(), models={})
    return bucket


def aggregate(records, source, source_key, files, errors=0):
    days = {}
    summary = blank_bucket()
    unique = {}
    for row in records:
        identity = row.get("dedup_key") or str(row["session"]) + "|" + str(row["id"])
        old = unique.get(identity)
        if old is None or (row["exact_tokens"], row["tokens"], row.get("request_duration_ms") is not None, row.get("first_content_ms") is not None) >= (old["exact_tokens"], old["tokens"], old.get("request_duration_ms") is not None, old.get("first_content_ms") is not None):
            unique[identity] = row
    for row in unique.values():
        if row["tokens"] <= 0 and not row["requests"]:
            continue
        buckets = [summary]
        if row["date"]:
            buckets.append(days.setdefault(row["date"], blank_bucket()))
        for bucket in buckets:
            bucket["_sessions"].add(row["session"])
            key = (row["model"], row["provider"])
            model = bucket["models"].setdefault(key, dict.fromkeys(METRICS, 0.0))
            for field in METRICS:
                if field in ("cache_read_tokens", "uncached_input_tokens") and not row["cache_samples"]:
                    continue
                value = row[field] or 0
                bucket[field] += value
                model[field] += value
    def finish(bucket):
        bucket["sessions"] = len(bucket.pop("_sessions"))
        bucket["models"] = [dict(model=k[0], provider=k[1], **v) for k, v in sorted(bucket["models"].items())]
        return bucket
    out = [dict(date=day, credits=bucket["tokens"], **finish(bucket)) for day, bucket in sorted(days.items())]
    finish(summary)
    if not unique:
        return None
    peak = max(out, key=lambda x: x["tokens"]) if out else {"tokens": 0, "date": ""}
    has_estimate = summary["estimated_tokens"] > 0
    return dict(unit="tokens", days=out, total=summary["tokens"], peak=peak["tokens"], peak_date=peak["date"],
                source=source, source_key=source_key, files=files, **summary,
                coverage="本机该数据目录中可读的模型记录；自定义接口仅在客户端保存记录时计入。" +
                ("部分记录没有 usage，按可见输入输出文本估算，不含隐藏提示、重复上下文和缓存。" if has_estimate else ""),
                estimate_method="CJK 字符约 1 token，其余字符约 4 字符/token；仅估算可见文本" if has_estimate else "",
                partial=errors > 0, unreadable_files=errors,
                undated_tokens=sum(r["tokens"] for r in unique.values() if not r["date"]),
                attribution="local-profile", duration_basis="client-recorded-wall-time",
                record_count=len(unique), timed_records=sum(r.get("request_duration_ms") is not None for r in unique.values()),
                first_content_records=sum(r.get("first_content_ms") is not None for r in unique.values()),
                usage_records=sum(bool(r.get("usage_recorded")) for r in unique.values()),
                has_usage=any(r.get("usage_recorded") or r["estimated_tokens"] > 0 for r in unique.values()),
                # 注意：null 不能省。`request_duration_ms` / `first_content_ms` /
                # `observed_output_tokens` 这几个"没记录"的字段必须带着显式 null 出去——
                # Rust 和 tests/usage-machine.test.py 都按"键在、值为 null"来区分
                # 「没测到」与「字段不存在」，省掉键会被当成另一种含义。
                # 2026-12-07 试过只省 null（记录体积能小 15.5%），因为踩到这条契约已回退。
                _records=[{k: v for k, v in r.items() if k not in METRICS or v != 0 or k in ("cache_read_tokens", "uncached_input_tokens")}
                          for r in unique.values()],
                requests_basis="模型用量记录数；日志事件未必与 HTTP 请求或用户轮次一一对应")


SOURCES = {"codex": "本机 Codex 会话日志", "claude": "本机 Claude Code 会话日志",
           "workbuddy": "本机 WorkBuddy 会话日志", "workbuddy-intl": "本机 WorkBuddy AI会话日志",
           "zcode": "本机 ZCode model_usage 请求库", "opencode": "本机 OpenCode 请求库",
           "minimax": "本机 MiniMax 会话日志", "marvis": "本机 Marvis 日用量库",
           "astudio": "本机 AStudio 逐轮计费报告",
           "dsh": "本机 DSH 会话日志逐条 usage"}


def collect(app, root, cache_dir=None):
    if not root or not str(root).strip():
        return None
    root = Path(root).expanduser().resolve()
    if not root.is_dir():
        return None
    source_key = os.path.normcase(str(root))
    cache = {}
    cache_path = None
    if cache_dir:
        digest = hashlib.sha256((app + "|" + source_key).encode()).hexdigest()
        cache_path = Path(cache_dir) / (digest + ".json")
        try:
            cache = json.loads(cache_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            pass
    previous = cache.get("files", {}) if cache.get("version") == CACHE_VERSION else {}
    changed = cache.get("version") != CACHE_VERSION
    updated = {}
    records = []
    errors = 0
    files = 0
    known_apps = {"codex", "chatgpt", "claude", "claude-code", "qoder", "qoder-cn", "qoderwork", "qwenwork", "qwenworkcn", "workbuddy", "workbuddy-intl", "codebuddy", "codebuddy-cn", "minimax", "zcode", "opencode", "marvis", "astudio", "dsh", "gemini", "gemini-cli"}
    for path, kind in sorted(paths_for(app, root)):
        if not path.is_file():
            continue
        key = str(path.relative_to(root))
        stamp = fingerprint(path)
        cached = previous.get(key, {})
        try:
            if cached.get("stamp") == stamp:
                rows = cached["records"]
            elif kind == "codex":
                changed = True
                rows = codex_file(path)
            elif kind == "messages":
                changed = True
                rows = message_file(path, app)
            elif kind == "zcode":
                changed = True
                rows = zcode_db(path)
            elif kind == "opencode":
                changed = True
                rows = opencode_db(path)
            elif kind == "marvis":
                changed = True
                rows = marvis_db(path)
            elif kind == "astudio":
                changed = True
                rows = astudio_db(path)
            elif kind == "qwenwork_db":
                changed = True
                rows = qwenwork_agents_db(path)
            elif kind == "dsh":
                changed = True
                rows = dsh_file(path)
            elif kind == "auto_db":
                changed = True
                rows = auto_db(path)
            else:
                changed = True
                rows = gemini_file(path)
            if app not in known_apps:
                # A coincidentally similar chat file is not proof that an unsupported client used tokens.
                rows = [row for row in rows if row.get("usage_recorded")]
            updated[key] = {"stamp": stamp, "records": rows}
            records.extend(rows)
            files += 1
        except (OSError, sqlite3.Error, ValueError, TypeError, KeyError, subprocess.TimeoutExpired):
            errors += 1
    # An unchanged source does not need the complete event cache serialized and
    # rewritten again every polling interval. Removed/unreadable files invalidate it.
    changed = changed or len(updated) != len(previous)
    if cache_path and changed:
        try:
            cache_path.parent.mkdir(parents=True, exist_ok=True)
            temporary = cache_path.with_suffix(".%s.tmp" % os.getpid())
            temporary.write_text(json.dumps({"version": CACHE_VERSION, "files": updated}, ensure_ascii=False,
                                             separators=(",", ":")), encoding="utf-8")
            temporary.replace(cache_path)
        except OSError:
            pass
    result = aggregate(records, SOURCES.get(app, "本机 " + app + " 会话日志"), source_key, files, errors)
    if result is None and errors:
        return {"error": "本地用量文件读取失败，请检查文件权限与数据库状态。"}
    return result


if __name__ == "__main__":
    request = json.load(sys.stdin)
    try:
        result = collect(request.get("app_id", ""), request.get("data_dir", ""), request.get("cache_dir"))
        print(json.dumps(result, ensure_ascii=False, allow_nan=False))
    except Exception:
        # Do not expose source rows, paths or snippets in an error response.
        print(json.dumps({"error": "本地用量采集失败，请检查数据文件与运行环境。"}, ensure_ascii=False))
