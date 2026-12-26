"""千问办公逐包对账。仅使用内存中的钱包和账单，不访问网络或真实台账。"""
import datetime as dt
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src-tauri" / "vendor"))
import agenthub as a


def wallet(src, start, end, balance, period="monthly_credits"):
    return dict(source=src, valid_from=start, valid_to=end, balance=str(balance),
                period_type=period, credit_name="trial_credits", lifecycle="expired")


def row(day, title, amount):
    return (a._iso_ms(day + "+08:00"), title, amount)


class Grants(unittest.TestCase):
    def collect(self, wallets, bills, ledger=None):
        def fetch(tok, sign, day, deadline):
            return bills.get((sign, str(day)), [])

        with patch.object(a, "_qwenwork_dirs", return_value=["test"]), \
             patch.object(a, "_qwenwork_login", return_value=(dict(token="test", kind="", expires_at="",
                                                                    **{"from": "fixture"}), None)), \
             patch.object(a, "_qwenwork_get", return_value=({}, None)), \
             patch.object(a, "_qwenwork_v2_wallets", return_value=(wallets, "")), \
             patch.object(a, "_qwenwork_bills", side_effect=fetch), \
             patch.object(a.time, "time", return_value=1797868800):
            data = a.qwenwork_credit()["data"]
        now = dt.datetime(2026, 12, 22)
        groups = a.credit_groups(a.credit_buckets(data), now=now)
        return a.quota_ledger_merge("qwenwork", "test", groups, now=now,
                                    led=ledger if ledger is not None else {"packs": {}})[0]

    def test_task_delay_and_ledger_reuse(self):
        w = wallet("marketing:task-center-bonus-A", "2026-12-21T13:24:56.797Z",
                   "2027-01-21T13:24:56.797Z", 7.8547)
        w["lifecycle"] = "active"
        ledger = {"packs": {}}
        g = self.collect([w], {("positive", "2026-12-21"): [row("2026-12-21T21:25:42", "积分发放", 30)]}, ledger)
        self.assertEqual((g["total"], g["used"], g["left"]), (30, 22.1453, 7.8547))
        w.update(balance="0", lifecycle="expired")
        g = self.collect([w], {}, ledger)
        self.assertEqual((g["total"], g["used"], g["live_count"]), (30, 30, 1))
        self.assertEqual(g["items"][0]["detail"], "已用完")

    def test_midnight_settlements(self):
        end = "2026-10-31T16:00:00Z"
        ws = [wallet("monthly_gift", "2026-09-30T16:00:00Z", end, 0),
              wallet("daily_refresh", "2026-10-30T16:00:00Z", end, 0, "daily_credits")]
        bills = {("positive", "2026-10-01"): [row("2026-10-01T00:00:00", "每日奖励", 20),
                                              row("2026-10-01T00:00:00", "每月奖励", 100)],
                 ("positive", "2026-10-31"): [row("2026-10-31T00:00:00", "每日奖励", 100)],
                 ("negative", "2026-10-31"): [row("2026-10-31T23:59:59", "每月积分过期", 97.4742)],
                 ("negative", "2026-11-01"): [row("2026-11-01T00:00:00", "每日积分过期", 100)]}
        g = self.collect(ws, bills)
        self.assertEqual([(x["used"], x["voided"]) for x in g["items"]], [(2.5258, 97.4742), (0, 100)])
        bills["negative", "2026-11-01"] = None
        self.assertIsNone(self.collect(ws, bills)["items"][1]["used"])

    def test_campaign_and_welcome(self):
        ws = [wallet("campaign_260803", "2026-08-08T16:00:00Z", "2026-08-09T15:59:59Z", 0, "daily_credits"),
              wallet("user_registration", "2026-07-27T03:58:45.662Z", "2026-10-27T03:58:45Z",
                     1058.7052, "longterm_credits")]
        g = self.collect(ws, {("positive", "2026-08-09"): [row("2026-08-09T19:32:45", "限时活动赠送", 500)],
                              ("positive", "2026-07-27"): [row("2026-07-27T11:58:45", "欢迎奖励", 2000)]})
        self.assertEqual([x["used"] for x in g["items"]], [500, 941.2948])
        self.assertEqual(g["left"], 0)

    def test_one_grant_cannot_fund_two_wallets(self):
        ws = [wallet("marketing:" + k, "2026-12-21T13:24:56Z", "2027-01-21T13:24:56Z", 0) for k in "AB"]
        g = self.collect(ws, {("positive", "2026-12-21"): [row("2026-12-21T21:25:42", "积分发放", 30)]})
        self.assertTrue(all(x["total"] is None for x in g["items"]))

    def test_cursor_and_incomplete_page(self):
        pages = [({"items": [], "has_more": True, "next_cursor": "a+/="}, None),
                 ({"items": [{"created_at": "2026-10-01T00:00:00Z", "amount": 42, "detail": {"title": "奖励"}}],
                   "has_more": False}, None)]
        with patch.object(a, "_qwenwork_get", side_effect=pages) as get:
            self.assertEqual(a._qwenwork_bills("", "positive", "2026-10-01", time.monotonic()+5)[0][2], 42)
            self.assertEqual(get.call_args.args[0], "/user/v2/billings?cursor=a%2B%2F%3D")
        with patch.object(a, "_qwenwork_get", return_value=({"items": [], "has_more": True}, None)):
            self.assertIsNone(a._qwenwork_bills("", "negative", "2026-10-01", time.monotonic()+5))


if __name__ == "__main__":
    unittest.main()
