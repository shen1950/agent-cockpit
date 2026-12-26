"""Offline only. Never load a real account, hit a network, or write the shared ledger."""
import contextlib
import datetime as dt
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "src-tauri/vendor/agenthub.py"
spec = importlib.util.spec_from_file_location("offline_hub", SCRIPT)
h = importlib.util.module_from_spec(spec)
spec.loader.exec_module(h)
DAY = "2026-12-26"
NOW = DAY + " 14:00:00"
STAMP = dt.datetime.fromisoformat(NOW).replace(tzinfo=h._RACCOON_TZ).timestamp()


def balance(reward=0, daily=0):
    return dict(available_points=reward+daily, reward_points=reward, daily_points=daily,
                monthly_points=0, topup_points=0)


def grant(pid, expiry, amount=100, group="活动奖励", when="2026-12-20 00:00:00"):
    return dict(pid=pid, origin="订单", group=group, label=pid, total=amount,
                granted_on=when, expires_on=expiry+" 23:59:59")


class Ledger(unittest.TestCase):
    def setUp(self):
        work = ROOT / "_scratch" / dt.date.today().isoformat()
        work.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=work)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        def start(mock):
            self.addCleanup(mock.stop)
            return mock.start()
        start(patch.dict(os.environ, AGENT_COCKPIT_HOME=tmp.name, AGENTHUB_HOME=tmp.name))
        start(patch("socket.socket.connect", side_effect=AssertionError("network forbidden")))
        start(patch.object(h, "raccoon_identity", return_value=("fake", "offline", {}, {}, "subject")))
        start(patch.object(h, "daily_trend", return_value=None))
        self.time = start(patch.object(h.time, "time", return_value=STAMP))
        self.order = dict(status="paid", order_no="number", name="活动", resource_type="points",
                          point_amount=666, total_amount="0.00", created_at="2026-12-25T21:08:49+08:00",
                          point_expire_at="2027-12-25T23:59:59+08:00", redeem_code="never-copy")
        self.api = dict(balance=balance(666, 300), user_info={"id": "one", "name": "Test", "phone":"10000000000"},
                        entitlement_info={}, orders={"orders": [self.order]},
                        setting_info={"daily_point_claim": dict(status="claimed", points=300,
                                      business_date_timestamp=int((STAMP-14*3600)*1000))})
        def read(path, *args, **kw):
            key = path.split("?")[0].split("/")[-1]
            value = self.api[key]
            return (None, value) if isinstance(value, str) else (value, None)
        self.calls = start(patch.object(h, "_raccoon_req", side_effect=read))

    def quota(self):
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            h.cmd_quota(None, h.SimpleNamespace(product="raccoon", json=True))
        return json.loads(buf.getvalue())[0]

    def audit(self, **req):
        if "edits" in req and "snapshot" not in req:
            req["snapshot"] = self.audit()["snapshot"]
        res = subprocess.run([sys.executable, "-I", "-B", "-X", "utf8", str(SCRIPT), "raccoon-audit"],
                             input=json.dumps({"uid":"one", **req}), capture_output=True,
                             encoding="utf8", check=True)
        return json.loads(res.stdout)

    def test_order_is_merged_before_allocation_and_survives_restart(self):
        record = dict(product="raccoon", group="活动奖励", account="Test〈100****0000〉", label="活动", total=666,
                      left=666, used=0, expires_on="2027-12-25 23:59", granted_on="2026-12-25 21:08:49")
        old = h._quota_ledger_path()
        old.write_text(json.dumps({"packs": {"x":record, "y":dict(record,label="长名")}}))
        before = old.read_bytes()
        for n in range(2):
            self.time.return_value += 100
            row = self.quota()
            self.assertEqual(row.get("left"), 966, row.get("error"))
            self.assertEqual(len(row["groups"]), 2)
            self.assertEqual(sum(len(g["items"]) for g in row["groups"]), 2)
            for g in row["groups"]:
                self.assertEqual(sum(p["left"] for p in g["items"]), g["left"])
        book = self.audit()
        self.assertEqual(book["rev"], 2)
        self.assertNotIn("never-copy", str(book))
        self.assertEqual(before, old.read_bytes())
        self.assertEqual(next(p["expires_on"] for p in book["packs"] if p["group"]=="每日积分"),
                         "2027-01-01 23:59:59")
        self.assertFalse(self.audit(uid="two")["ok"])

    def test_later_short_pack_cannot_move_prior_spending(self):
        for prior in (0, 60):
            b = {"packs":[]}
            h._rc_sample(b, balance(100-prior), [grant("A","2027-02-01")], [], NOW)
            h._rc_sample(b, balance(140), [grant("B","2027-01-01")], [], NOW)
            self.assertEqual([p["left"] for p in b["packs"]], [100-prior,40+prior])

    def test_cross_day_claim_kept_once_then_expires(self):
        self.quota()
        self.time.return_value += 86400
        self.api["setting_info"]["daily_point_claim"]["business_date_timestamp"] += 86400000
        self.api["balance"] = balance(666,500)
        self.quota()
        rows = sorted(p["left"] for p in self.audit()["packs"] if p["group"]=="每日积分")
        self.assertEqual(rows, [200,300])
        self.time.return_value += 6*86400
        self.api["setting_info"]["daily_point_claim"]["status"] = "claimable"
        self.api["balance"] = balance(666,300)
        self.quota()
        self.assertEqual(self.audit()["history"][0]["entries"][0]["void"], 200)

    def test_manual_add_validate_stale_revision_and_resume(self):
        self.api["balance"] = balance(666,398)
        self.assertEqual(self.quota()["source"], "partial")
        b = self.audit()
        self.assertEqual(b["gaps"]["每日积分"],98)
        self.assertFalse(self.audit(rev=b["rev"], edits=[])["ok"])
        extra = dict(label="补录",group="每日积分",granted_on="2026-12-23",expires_on="2026-12-29",total=300,left=98)
        r = self.audit(rev=b["rev"], edits=[extra])
        self.assertTrue(r["ok"], r)
        self.assertFalse(self.audit(rev=b["rev"], edits=[extra])["ok"])
        self.time.return_value += 1800
        self.api["balance"] = balance(666,348)
        self.quota()
        self.assertEqual(next(p["left"] for p in self.audit()["packs"] if p["origin"]=="手工"),48)

    def test_order_failure_and_recovery(self):
        self.quota()
        self.time.return_value += 1800
        self.api["orders"] = "offline"
        self.assertEqual(self.quota()["source"], "partial")
        self.assertEqual(len(self.audit()["packs"]),2)
        self.time.return_value += 1800
        self.api["orders"] = {"orders":[self.order]}
        self.assertEqual(self.quota()["source"], "server")

    def test_inconsistent_balance_keeps_snapshot(self):
        self.quota()
        self.time.return_value += 1800
        self.api["balance"]["available_points"] = 12
        self.assertIn("error",self.quota())
        self.assertEqual(self.audit()["rev"],1)

    def test_legacy_expired_and_shorter_pack(self):
        rec = dict(product="raccoon", group="每日积分", account="test", label="历史", total=300,
                   expired=True, used=284, granted_on="2026-12-07", expires_on="2026-12-13")
        h._quota_ledger_path().write_text(json.dumps({"packs":{"one":rec}}))
        item = h._rc_import("test")[0]
        self.assertEqual((item["left"],item["voided"]),(0,16))
        b = {"packs":[]}
        facts = [grant("long","2027-05-01"), grant("short","2027-01-01",when="2026-12-24 00:00:00")]
        h._rc_sample(b, balance(140), facts, [], NOW)
        self.assertTrue(b["warnings"])
        self.assertEqual([p["left"] for p in b["packs"]],[100,40])

    def test_schedule_uses_only_read_sources_and_reads_balance_last(self):
        self.quota()
        self.assertEqual([c.args[0].split("?")[0] for c in self.calls.call_args_list], [
            "/api/web/auth/v1/user_info", "/api/web/auth/v1/entitlement_info",
            "/api/web/office/v3/setting_info", "/api/web/order/v1/orders",
            "/api/web/points/v1/balance"])
        self.assertIn("暂停", self.quota()["error"])
        self.assertEqual(self.calls.call_count,5)

    def test_wrong_account_snapshot_rejected(self):
        self.quota()
        self.assertFalse(self.audit(rev=1, snapshot="other", edits=[])["ok"])
        self.assertEqual(self.audit()["rev"],1)

    def test_gap_cannot_silently_disappear(self):
        self.api["balance"] = balance(766,300)
        self.assertEqual(self.quota()["source"], "partial")
        self.time.return_value += 1800
        self.api["balance"] = balance(666,300)
        self.assertEqual(self.quota()["source"], "partial")
        self.assertEqual(self.audit()["history"][0]["entries"][0]["unassigned"],100)

    def test_minute_manual_and_second_receipt_match_only_once(self):
        self.api["orders"] = {"orders":[]}
        self.assertEqual(self.quota()["source"], "partial")
        extra = dict(label="手工", group="活动奖励", granted_on="2026-12-25T21:08",
                     expires_on="2027-12-25", total=666, left=666)
        self.assertTrue(self.audit(rev=1, edits=[extra])["ok"])
        self.api["orders"] = {"orders":[self.order]}
        for _ in range(2):
            self.time.return_value += 1800
            self.assertEqual(self.quota()["source"], "server")
            rows = [p for p in self.audit()["packs"] if p["group"] == "活动奖励"]
            self.assertEqual([(p["left"], p["used"], p["receipt"]) for p in rows],
                             [(666, 0, "order:number")])
        self.time.return_value += 1800
        self.api["orders"]["orders"].append(dict(self.order,order_no="second"))
        self.api["balance"] = balance(1332,300)
        self.quota()
        self.assertEqual(sum(p["total"] == 666 for p in self.audit()["packs"]),2)

    def test_ambiguous_manual_match_does_not_add_or_spend(self):
        b = {"packs":[]}
        h._rc_sample(b, balance(200), [], [], NOW)
        entry = dict(label="补录", group="活动奖励", granted_on=DAY+"T13:50",
                     expires_on="2027-01-01", total=100, left=100)
        h._rc_correct(b, [entry, entry])
        f = grant("x", "2027-01-01", when=DAY+" 13:50:49")
        h._rc_sample(b, balance(200), [f], [], NOW)
        self.assertTrue(any("待核对" in w for w in b["warnings"]))
        self.assertEqual([p["left"] for p in b["packs"]],[100,100])

    def test_new_receipt_cannot_explain_earlier_gap_even_if_balance_flat(self):
        for minute, expected in (("13:58:00", 0), ("14:03:00", 100)):
            b = {"packs":[]}
            h._rc_sample(b, balance(200), [grant("old","2027-01-01")], [], NOW)
            change = h._rc_sample(b, balance(200),
                [grant("x","2027-02-01",when=DAY+" "+minute)], [], DAY+" 14:30:00")[0]
            self.assertEqual(change["unassigned"], expected)
            self.assertEqual(bool(b["warnings"]), bool(expected))
            self.assertEqual(change["net"],0)
            self.assertEqual(change["spent"],0)

    def test_manual_expired_split(self):
        self.quota()
        self.time.return_value += 8*86400
        self.api["setting_info"]["daily_point_claim"]["status"] = "claimable"
        self.api["balance"] = balance(666)
        self.quota()
        closed = self.audit()["closed"][0]
        result = self.audit(rev=2,edits=[dict(pid=closed["pid"],used=204)])
        self.assertEqual(result["closed"][0]["voided"],96)
        self.assertEqual(result["closed"][0]["left"],0)

    def test_rejection_stops_and_survives_restart(self):
        self.api["user_info"] = "HTTP 403"
        self.assertIn("暂停", self.quota()["error"])
        self.time.return_value += 1800
        self.assertIn("暂停", self.quota()["error"])
        self.assertEqual(self.calls.call_count,1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
