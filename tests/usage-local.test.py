"""Accounting regression cases. Run through the repository's agsync build gate."""
import datetime as dt
from contextlib import closing
import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("usage_local", Path(__file__).resolve().parents[1] / "src-tauri/scripts/usage-local.py")
usage = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(usage)


class UsageAccounting(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="cockpit-usage-accounting-")
        self.root = Path(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def jsonl(self, name, rows):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(json.dumps(row, ensure_ascii=False) for row in rows), encoding="utf8")
        return path

    def codex(self, at, total, last=None):
        info = {"total_token_usage": {"total_tokens": total}}
        if last is not None:
            info["last_token_usage"] = {"total_tokens": last}
        return {"type": "event_msg", "timestamp": at, "payload": {"type": "token_count", "info": info}}

    def test_codex_cross_day_cumulative_and_quota_refresh_are_not_double_counted(self):
        self.jsonl("sessions/a.jsonl", [
            self.codex("2026-10-01T12:00:00+08:00", 100, 100),
            self.codex("2026-10-01T12:01:00+08:00", 100, 100),
            self.codex("2026-10-02T12:00:00+08:00", 160),
            self.codex("2026-10-02T12:01:00+08:00", 20, 20),
        ])
        result = usage.collect("codex", self.root)
        self.assertEqual(result["total"], 180)
        self.assertEqual([day["tokens"] for day in result["days"]], [100, 80])
        self.assertEqual(result["requests"], 3)

    def test_codex_without_explicit_total_does_not_add_cache_or_reasoning_twice(self):
        values = usage.usage_tokens({"input_tokens": 100, "output_tokens": 25,
                                     "cached_input_tokens": 80, "reasoning_output_tokens": 20})
        self.assertEqual(values, (100, 25, 80, 125))

    def test_cache_parts_split_input_and_mark_samples(self):
        event = usage.event("a", "s", "2026-11-24T12:00:00+08:00", usage={
            "input_tokens": 100, "output_tokens": 20,
            "cached_input_tokens": 80, "cache_creation_input_tokens": 5})
        self.assertEqual(event["cached_tokens"], 85)
        self.assertEqual(event["cache_read_tokens"], 80)
        self.assertEqual(event["cache_write_tokens"], 5)
        self.assertEqual(event["uncached_input_tokens"], 20)
        self.assertEqual(event["cache_samples"], 1)
        plain = usage.event("b", "s", "2026-11-24T12:00:00+08:00", usage={"input_tokens": 10, "output_tokens": 2})
        self.assertIsNone(plain["uncached_input_tokens"])
        self.assertEqual(plain["cache_samples"], 0)

    def test_only_paired_cache_samples_are_aggregated_and_detail_keeps_zero(self):
        def event(key, fields, style="standard"):
            return usage.event(key, "session", "2026-11-24", model="m", usage=fields, style=style)
        for details in ("prompt_tokens_details", "input_tokens_details", "inputTokensDetails"):
            hit = event("a", {"input_tokens": 100, details: {"cached_tokens": 80}})
            missing = event("b", {"input_tokens": 900}, "claude")
            result = usage.aggregate([hit, missing], "fixture", "s", 1)
            for bucket in [result, result["days"][0], result["days"][0]["models"][0]]:
                self.assertEqual((bucket["cache_read_tokens"], bucket["uncached_input_tokens"], bucket["cache_samples"]), (80, 20, 1))
        write = event("write", {"input_tokens": 20, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 80}, "claude")
        full = event("full", {"input_tokens": 100, "cached_input_tokens": 100})
        rows = usage.aggregate([write, full], "fixture", "s", 1)["_records"]
        self.assertEqual(rows[0]["cache_read_tokens"], 0)
        self.assertEqual(rows[1]["uncached_input_tokens"], 0)

    def test_unchanged_log_does_not_rewrite_cache(self):
        log = self.jsonl("sessions/a.jsonl", [self.codex("2026-10-01T12:00:00+08:00", 100, 100)])
        cache_dir = self.root / "cache"
        first = usage.collect("codex", self.root, cache_dir)
        cache = next(cache_dir.glob("*.json"))
        before = cache.stat().st_mtime_ns
        second = usage.collect("codex", self.root, cache_dir)
        self.assertEqual(first["total"], second["total"])
        self.assertEqual(cache.stat().st_mtime_ns, before)
        with log.open("a", encoding="utf-8") as stream:
            stream.write("\n" + json.dumps(self.codex("2026-10-01T12:01:00+08:00", 200, 100)))
        third = usage.collect("codex", self.root, cache_dir)
        self.assertEqual(third["total"], 200)

    def test_invalid_sqlite_reports_read_error_instead_of_empty_history(self):
        db = self.root / "cli" / "db" / "db.sqlite"
        db.parent.mkdir(parents=True)
        db.write_bytes(b"invalid database bytes")
        result = usage.collect("zcode", self.root)
        self.assertIn("error", result)
        self.assertNotIn(str(self.root), result["error"])

    def test_gemini_invalid_history_reports_error_and_recovers_after_repair(self):
        path = self.root / "tmp/project/chats/session-broken.json"
        path.parent.mkdir(parents=True)
        path.write_text("{broken", encoding="utf8")
        cache = self.root / "cache"
        self.assertIn("error", usage.collect("gemini", self.root, cache))
        path.write_text(json.dumps({"sessionId": "s", "messages": [{"id": "r", "type": "gemini",
            "timestamp": "2026-10-01T12:00:00Z", "tokens": {"total": 42}}]}), encoding="utf8")
        result = usage.collect("gemini", self.root, cache)
        self.assertEqual(result["total"], 42)
        self.assertFalse(result["partial"])

    def test_opencode_optional_table_suppresses_only_missing_table(self):
        with closing(sqlite3.connect(":memory:")) as con:
            self.assertEqual(list(usage.sql_rows(con, "message", optional=True)), [])
        class BrokenConnection:
            def execute(self, _query):
                raise sqlite3.OperationalError("database is locked")
        with self.assertRaises(sqlite3.OperationalError):
            list(usage.sql_rows(BrokenConnection(), "message", optional=True))
        db = self.root / "opencode.db"
        db.write_bytes(b"invalid database bytes")
        self.assertIn("error", usage.collect("opencode", self.root))

    def test_history_retains_real_event_time_and_never_invents_date_only_time(self):
        self.jsonl("sessions/a.jsonl", [self.codex("2026-10-01T12:00:00+08:00", 100, 100)])
        result = usage.collect("codex", self.root)
        self.assertEqual(result["_records"][0]["timestamp"], 1790827200)
        self.assertIsNone(usage.precise_timestamp("2026-10-01"))
        self.assertEqual(usage.precise_timestamp(1790827200000), 1790827200)
        self.assertIsNone(usage.precise_timestamp(0))
        self.assertIsNone(usage.precise_timestamp(float("nan")))

    def test_claude_duplicate_fragments_use_largest_usage_and_split_cache(self):
        rows = []
        for uid, output in [("a", 5), ("b", 20), ("b", 20)]:
            rows.append({"type": "assistant", "uuid": uid, "timestamp": "2026-10-01T12:00:00+08:00",
                         "message": {"id": "one-response", "role": "assistant", "model": "model-a",
                                     "usage": {"input_tokens": 100, "output_tokens": output,
                                               "cache_read_input_tokens": 30, "cache_creation_input_tokens": 5}}})
        self.jsonl("projects/session.jsonl", rows)
        result = usage.collect("claude", self.root)
        self.assertEqual(result["total"], 155)
        self.assertEqual(result["requests"], 1)
        self.assertEqual(result["estimated_tokens"], 0)

    def test_workbuddy_function_and_message_share_provider_message_id(self):
        self.jsonl("projects/session.jsonl", [
            {"id": "tool-block", "type": "function_call", "timestamp": 1790827200000,
             "providerData": {"messageId": "same", "model": "custom-model", "usage": {
                 "input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 90, "total_tokens": 120}}},
            {"id": "message-block", "type": "message", "role": "assistant", "timestamp": 1790827200000,
             "providerData": {"messageId": "same", "model": "custom-model", "usage": {
                 "input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 90, "total_tokens": 120}}},
        ])
        result = usage.collect("workbuddy", self.root)
        self.assertEqual(result["total"], 120)
        self.assertEqual(result["requests"], 1)

    def test_visible_text_is_explicitly_estimated_and_images_are_excluded(self):
        self.jsonl("projects/session.jsonl", [
            {"type": "user", "message": {"role": "user", "content": "你好abcd"}},
            {"type": "assistant", "timestamp": "2026-10-01T12:00:00+08:00", "message": {
                "id": "reply", "role": "assistant", "model": "byok", "content": [
                    {"type": "text", "text": "测试1234"}, {"type": "image", "data": "x" * 10000}]}}
        ])
        result = usage.collect("qoder", self.root)
        self.assertEqual(result["exact_tokens"], 0)
        self.assertEqual(result["estimated_tokens"], 6)
        self.assertIn("可见", result["estimate_method"])
        self.assertIn("隐藏", result["coverage"])

    def test_zcode_provider_total_and_real_timing_preserve_byok(self):
        path = self.root / "cli/db/db.sqlite"
        path.parent.mkdir(parents=True)
        with closing(sqlite3.connect(path)) as con, con:
            con.execute("CREATE TABLE model_usage(id TEXT,session_id TEXT,started_at INTEGER,model_id TEXT,provider_id TEXT, input_tokens INTEGER,output_tokens INTEGER,cache_read_input_tokens INTEGER,provider_total_tokens INTEGER,computed_total_tokens INTEGER,duration_ms INTEGER,time_to_first_token_ms INTEGER,status TEXT)")
            con.execute("INSERT INTO model_usage VALUES('r','s',1790827200000,'custom-model','custom-provider',100,20,90,120,210,2000,500,'completed')")
        result = usage.collect("zcode", self.root)
        self.assertEqual(result["total"], 120)
        self.assertEqual(result["timed_output_tokens"], 20)
        self.assertEqual(result["duration_ms"], 2000)
        self.assertEqual(result["ttft_ms"], 500)
        self.assertEqual(result["models"][0]["provider"], "custom-provider")

    def test_opencode_migrated_records_use_new_table_once_and_reasoning_is_separate(self):
        path = self.root / "opencode.db"
        with closing(sqlite3.connect(path)) as con, con:
            for table in ("message", "session_message"):
                con.execute("CREATE TABLE " + table + "(id TEXT,session_id TEXT,type TEXT,time_created INTEGER,data TEXT)")
            old = {"role": "assistant", "modelID": "model", "tokens": {"total": 999}}
            new = {"model": {"id": "model", "providerID": "custom"}, "tokens": {
                "input": 100, "output": 20, "reasoning": 5, "cache": {"read": 30, "write": 10}}}
            for table, obj in (("message", old), ("session_message", new)):
                con.execute("INSERT INTO " + table + " VALUES('same-id','s','assistant',1790827200000,?)", (json.dumps(obj),))
        result = usage.collect("opencode", self.root)
        self.assertEqual(result["total"], 165)
        self.assertEqual(result["requests"], 1)

    def test_minimax_uses_inner_timestamp_and_token_total(self):
        self.jsonl("v2/sessions/s/messages.jsonl", [{"message_id": "m", "message": {
            "role": "assistant", "timestamp": 1790827200000, "model": "custom",
            "usage": {"input": 100, "output": 20, "cacheRead": 30, "totalTokens": 150}}}])
        result = usage.collect("minimax", self.root)
        self.assertEqual(result["days"][0]["tokens"], 150)
        self.assertEqual(result["input_tokens"], 100)

    def test_cache_changes_after_append_and_never_contains_message_text(self):
        path = self.jsonl("projects/s.jsonl", [{"type": "assistant", "timestamp": "2026-10-01T12:00:00Z",
            "message": {"id": "first", "role": "assistant", "content": "private-message-marker"}}])
        directory = self.root / "cache"
        before = usage.collect("qoder", self.root, directory)
        self.assertEqual(before, usage.collect("qoder", self.root, directory))
        cache_text = next(directory.glob("*.json")).read_text(encoding="utf8")
        self.assertNotIn("private-message-marker", cache_text)
        with path.open("a", encoding="utf8") as f:
            f.write("\n" + json.dumps({"type": "assistant", "timestamp": "2026-10-02T12:00:00Z",
                "message": {"id": "second", "role": "assistant", "content": "abcd"}}))
        self.assertEqual(usage.collect("qoder", self.root, directory)["total"], before["total"] + 1)

    def test_blank_isolated_or_unsupported_roots_do_not_fall_back_to_native(self):
        self.assertIsNone(usage.collect("codex", ""))
        self.assertIsNone(usage.collect("codex", self.root))
        self.jsonl("projects/session.jsonl", [{"type": "assistant", "message": {"content": "not a full conversation"}}])
        self.assertIsNone(usage.collect("traework-cn", self.root))

    def test_qwenwork_agents_db_estimates_visible_text_only(self):
        db = self.root / "data" / "agents.db"
        db.parent.mkdir(parents=True, exist_ok=True)
        with closing(sqlite3.connect(db)) as con:
            con.execute(
                "CREATE TABLE messages (id TEXT, message_id TEXT, chat_id TEXT, sub_chat_id TEXT, "
                "sequence INTEGER, role TEXT, parts TEXT, metadata TEXT, created_at INTEGER)"
            )
            user_parts = json.dumps([
                {"type": "text", "text": "你好世界"},
                {"type": "data-image", "data": "base64" * 200},
            ], ensure_ascii=False)
            asst_parts = json.dumps([
                {"type": "text", "text": "abcd1234"},
                {"type": "tool-Read", "input": {"file_path": "a.txt"}, "output": "x" * 2000},
            ], ensure_ascii=False)
            meta = json.dumps({
                "sessionId": "qw-sess-1",
                "modelId": "deepseek-flash",
                "providerName": "opencode",
                "durationMs": 1200,
                "status": "completed",
            })
            con.execute(
                "INSERT INTO messages VALUES (?,?,?,?,?,?,?,?,?)",
                ("u1", "mu1", "c1", "sc1", 0, "user", user_parts, "{}", 1797868768),
            )
            con.execute(
                "INSERT INTO messages VALUES (?,?,?,?,?,?,?,?,?)",
                ("a1", "ma1", "c1", "sc1", 1, "assistant", asst_parts, meta, 1797868769),
            )
            con.commit()
        result = usage.collect("qwenwork", self.root)
        self.assertIsNotNone(result)
        self.assertEqual(result["exact_tokens"], 0)
        # "你好世界" = 4 CJK -> 4; "abcd1234" = 8 ASCII -> 2; total = 6
        self.assertEqual(result["estimated_tokens"], 6)
        self.assertEqual(result["requests"], 1)
        self.assertEqual(result["days"][0]["models"][0]["model"], "deepseek-flash")
        self.assertEqual(result["days"][0]["models"][0]["provider"], "opencode")
        self.assertEqual(result["_records"][0]["session"], "qw-sess-1")
        self.assertEqual(result["_records"][0]["request_duration_ms"], 1200)


if __name__ == "__main__":
    unittest.main()
