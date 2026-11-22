"""Whole-machine/direct-API collector regression fixtures. Execute through agsync."""
import importlib.util
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from compression import zstd

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("machine_usage", ROOT / "src-tauri/scripts/usage-local.py")
usage = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(usage)
BASE = 1795250400000


class MachineUsage(unittest.TestCase):
    def setUp(self):
        folder = ROOT / ".agent-sync/machine-usage-fixtures"
        folder.mkdir(parents=True, exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="fixture-", dir=folder)
        self.root = Path(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def log(self, rows, session="one", compressed=True, profile=False):
        base = self.root / "profiles/web/sessions" if profile else self.root / "sessions"
        file = base / "workspace" / session / ("session.v4.jsonl.zstd" if compressed else "session.v4.jsonl")
        file.parent.mkdir(parents=True, exist_ok=True)
        raw = "\n".join(json.dumps(row) for row in rows).encode()
        file.write_bytes(zstd.compress(raw) if compressed else raw)
        return file

    def ev(self, kind, at, **data):
        return {"type": kind, "time": BASE + at, "seq": at, "data": data}

    def message(self, at=2000, first=500, response="resp-shared"):
        return self.ev("assistant/message", at, turn=1, step=1,
            usage={"inputTokens": 10, "cacheReadTokens": 20, "outputTokens": 5, "totalTokens": 35},
            message={"id": "message-shared", "role": "assistant", "source": {"kind": "model", "provider": "direct-byok",
                "model": "custom-model", "replayState": {"response": {"responseId": response, "stopReason": "stop"}}}},
            stream=[{"type": "text-chunks", "time0": BASE + first, "texts": ["answer"]}])

    def test_dsh_direct_request_has_real_provider_model_and_timing_without_gateway(self):
        self.log([self.ev("request/context", 0, provider="direct-byok", model="custom-model"),
                  self.ev("step/start", 0, turn=1, step=1), self.message()])
        result = usage.collect("dsh", self.root)
        row = result["_records"][0]
        self.assertEqual(result["total"], 35)
        self.assertEqual(row["provider"], "direct-byok")
        self.assertEqual(row["model"], "custom-model")
        self.assertEqual(row["request_duration_ms"], 2000)
        self.assertEqual(row["first_content_ms"], 500)
        self.assertEqual(row["observed_output_tokens"], 5)
        self.assertEqual(row["outcome"], "completed")
        self.assertFalse(row["phase_timing_compatible"], "visible chunks cannot time hidden reasoning output")

    def test_profile_stores_and_uncompressed_sessions_are_also_discovered(self):
        self.log([self.message(response="one")], compressed=False)
        self.log([self.message(response="two")], session="two", profile=True)
        result = usage.collect("dsh", self.root)
        self.assertEqual(result["files"], 2)
        self.assertEqual(result["total"], 70)
        self.assertTrue(all(r["request_duration_ms"] is None for r in result["_records"]))

    def test_retry_attempt_is_visible_and_backoff_is_not_charged_to_success_timing(self):
        self.log([self.ev("request/context", 0, provider="direct-byok", model="custom-model"),
            self.ev("step/start", 0, turn=1, step=1),
            self.ev("assistant/attempt", 1900, turn=1, step=1, stream=[]),
            self.ev("llm/retry", 2000, turn=1, step=1, retryId="retry-a", provider="direct-byok", failure={"status": 429}),
            self.ev("llm/retry-started", 3000, turn=1, step=1, retryId="retry-a"),
            self.message(5000, 3500)])
        rows = usage.collect("dsh", self.root)["_records"]
        self.assertEqual(len(rows), 2)
        failed = next(r for r in rows if r["outcome"] == "failed")
        complete = next(r for r in rows if r["outcome"] == "completed")
        self.assertEqual(failed["status_code"], 429)
        self.assertIsNone(failed["observed_output_tokens"])
        self.assertEqual(complete["request_duration_ms"], 2000)
        self.assertEqual(complete["first_content_ms"], 500)

    def test_abort_during_retry_backoff_is_not_an_additional_api_request(self):
        self.log([self.ev("step/start", 0, turn=1, step=1),
            self.ev("llm/retry", 2000, turn=1, step=1, retryId="r", failure={"status": 500}),
            self.ev("turn/end", 2500, turn=1, reason={"kind": "aborted"})])
        result = usage.collect("dsh", self.root)
        self.assertEqual(result["record_count"], 1)
        self.assertEqual(result["requests"], 1)

    def test_forked_copied_dsh_history_is_deduplicated_by_response_identity(self):
        self.log([{"type": "session", "id": "parent"}, self.message()], session="parent")
        self.log([{"type": "session", "id": "fork"}, self.message()], session="fork")
        result = usage.collect("dsh", self.root)
        self.assertEqual(result["requests"], 1)
        self.assertEqual(result["total"], 35)

    def test_pending_log_is_a_record_without_invented_usage_or_zero_timing(self):
        self.log([self.ev("request/context", 0, provider="byok", model="m"), self.ev("step/start", 0, turn=1, step=1)])
        result = usage.collect("dsh", self.root)
        row = result["_records"][0]
        self.assertEqual(row["outcome"], "in_progress")
        self.assertIsNone(row["observed_output_tokens"])
        self.assertIsNone(row["request_duration_ms"])
        self.assertFalse(result["has_usage"])

    def test_unknown_output_and_explicit_zero_are_different(self):
        unknown = usage.event("a", "s", BASE, usage={"input_tokens": 10}, duration=1000)
        zero = usage.event("b", "s", BASE, usage={"input_tokens": 10, "output_tokens": 0}, duration=1000, ttft=0)
        self.assertIsNone(unknown["observed_output_tokens"])
        self.assertEqual(zero["observed_output_tokens"], 0)
        self.assertEqual(zero["timing_samples"], 1)
        self.assertEqual(zero["ttft_samples"], 1)
        self.assertEqual(zero["first_content_ms"], 0)

    def test_model_provider_objects_cannot_export_credentials(self):
        row = usage.event("a", "s", BASE, model={"id": "m", "apiKey": "private-key"}, provider={"name": "p", "credentials": "private-key"})
        wire = json.dumps(row)
        self.assertNotIn("private-key", wire)
        self.assertEqual(row["model"], "m")
        self.assertEqual(row["provider"], "p")

    def test_discovered_client_can_use_a_recognized_message_format(self):
        file = self.root / "projects/session.jsonl"
        file.parent.mkdir(parents=True)
        file.write_text(json.dumps({"type": "assistant", "timestamp": BASE, "message": {"id": "r", "role": "assistant", "model": "direct-model", "usage": {"input_tokens": 10, "output_tokens": 4}, "stop_reason": "end_turn", "duration_ms": 1000}}))
        result = usage.collect("newly-discovered-client", self.root)
        self.assertEqual(result["total"], 14)
        self.assertEqual(result["_records"][0]["outcome"], "completed")
        self.assertEqual(result["_records"][0]["request_duration_ms"], 1000)

    def test_generic_request_database_retains_direct_api_timing_and_real_zero(self):
        file = self.root / "state.sqlite"
        with closing(sqlite3.connect(file)) as con, con:
            con.execute("CREATE TABLE model_usage(id,session_id,started_at,model_id,provider_id,input_tokens,output_tokens,provider_total_tokens,duration_ms,time_to_first_token_ms,status)")
            con.execute("INSERT INTO model_usage VALUES('r','s',?,'direct','custom',10,0,10,1000,0,'completed')", (BASE,))
        row = usage.collect("discovered-db-client", self.root)["_records"][0]
        self.assertEqual(row["outcome"], "completed")
        self.assertEqual(row["observed_output_tokens"], 0)
        self.assertEqual(row["first_content_ms"], 0)

    def test_codex_provider_from_session_metadata_is_not_lost(self):
        file = self.root / "sessions/a.jsonl"
        file.parent.mkdir(parents=True)
        rows = [{"type": "session_meta", "payload": {"id": "s", "model_provider": "direct-relay"}},
                {"type": "turn_context", "payload": {"model": "m"}},
                {"type": "event_msg", "timestamp": BASE, "payload": {"type": "token_count", "info": {"last_token_usage": {"input_tokens": 10, "output_tokens": 3}}}}]
        file.write_text("\n".join(json.dumps(r) for r in rows))
        row = usage.collect("codex", self.root)["_records"][0]
        self.assertEqual(row["provider"], "direct-relay")
        self.assertIsNone(row["request_duration_ms"])
        self.assertIsNone(row["first_content_ms"])


if __name__ == "__main__":
    unittest.main()
