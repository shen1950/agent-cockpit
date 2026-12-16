"""WorkBuddy 成长计划任务清单（ci_workbuddy 附带取数）的离线回归测试。

不联网：登录态、签到状态接口、成长计划接口全部用替身顶掉。
"""
import os
from pathlib import Path
import sys
import types
import unittest

SCRIPT = Path(os.environ.get("AGENTHUB_TEST_SCRIPT",
                             Path(__file__).resolve().parents[1] / "src-tauri" / "vendor" / "agenthub.py"))
SOURCE = compile(SCRIPT.read_text(encoding="utf-8"), str(SCRIPT), "exec")

RAW_TASKS = {"tasks": [
    {"task_code": "RichMeow_Chat", "title": "桌面端对话1次", "task_desc": "和猫猫聊一句",
     "accept_status": "not_accepted", "reward_credit": 50, "reward_energy": 5,
     "is_new": True, "locked": False, "task_type": "single",
     "valid_end": "2026-12-17T23:59:00+08:00", "jump_url": "workbuddy://chat"},
    {"task_code": "first_buddy", "title": "领取一只 Buddy", "description": "新建对话",
     "accept_status": "claimed", "reward_credit": 300, "reward_energy": 8},
    {"task_code": "", "title": "没有 code 的坏条目"},
    "not-a-dict",
]}


class WorkBuddyGrowthTasksTests(unittest.TestCase):
    def stub(self, tasks=None, tasks_err="", claim=False):
        mod = types.ModuleType("wb_growth_fixture")
        mod.__file__ = str(SCRIPT)
        sys.modules["wb_growth_fixture"] = mod
        exec(SOURCE, mod.__dict__)
        calls = []

        mod._wb_read_login = lambda intl=False, auth_file=None: (
            {"token": "t", "domain": "www.workbuddy.cn", "uid": "1", "nickname": "古零"}, None)

        def fake_ci_req(url, headers, body=None, timeout=15, tag="", tries=2):
            calls.append(("req", url))
            if "daily-checkin" in url:
                return {"code": 0, "data": {"credit": 100}}, ""
            return {"code": 0, "data": {
                "active": True, "today_checked_in": False, "streak_days": 3, "daily_credit": 100,
                "today_credit": 100, "total_credits": 500, "checkin_dates": ["2026-12-16"],
                "end_time": "2026-12-31",
            }}, ""

        def fake_cn_api(path, body=None, write=False, auth_file=None):
            calls.append(("cn", path, auth_file))
            if tasks_err:
                return None, tasks_err
            return (tasks if tasks is not None else RAW_TASKS), ""

        mod._ci_req = fake_ci_req
        mod._wb_cn_api = fake_cn_api
        return mod, calls

    def test_growth_tasks_helper_trims_and_keeps_needed_fields(self):
        mod, calls = self.stub()
        out, err = mod._wb_growth_tasks()
        self.assertEqual(err, "")
        self.assertEqual([t["task_code"] for t in out], ["RichMeow_Chat", "first_buddy"])
        first = out[0]
        self.assertEqual(first["title"], "桌面端对话1次")
        self.assertEqual(first["desc"], "和猫猫聊一句")
        self.assertEqual(first["accept_status"], "not_accepted")
        self.assertEqual(first["reward_credit"], 50)
        self.assertEqual(first["reward_energy"], 5)
        self.assertTrue(first["is_new"])
        self.assertFalse(first["locked"])
        self.assertNotIn("jump_url", first)
        self.assertEqual(out[1]["desc"], "新建对话")
        self.assertEqual(calls, [("cn", "/v2/activity/growth/tasks", None)])

    def test_growth_tasks_helper_rejects_bad_payload(self):
        mod, _ = self.stub(tasks={"oops": 1})
        out, err = mod._wb_growth_tasks()
        self.assertIsNone(out)
        self.assertIn("tasks", err)

    def test_domestic_status_includes_growth_tasks(self):
        mod, calls = self.stub()
        r = mod.ci_workbuddy(intl=False, claim=False)
        self.assertIsNone(r.get("error"))
        self.assertTrue(r["signed_today"] is False and r["claimable"] is True)
        self.assertEqual(len(r["growth_tasks"]), 2)
        self.assertNotIn("growth_tasks_error", r)
        self.assertIn(("cn", "/v2/activity/growth/tasks", None), calls)

    def test_growth_failure_never_breaks_checkin_status(self):
        mod, calls = self.stub(tasks_err="成长计划接口超时")
        r = mod.ci_workbuddy(intl=False, claim=False)
        self.assertIsNone(r.get("error"))
        self.assertTrue(r["claimable"])
        self.assertNotIn("growth_tasks", r)
        self.assertEqual(r["growth_tasks_error"], "成长计划接口超时")

    def test_intl_status_and_claim_do_not_fetch_growth_tasks(self):
        mod, calls = self.stub()
        r = mod.ci_workbuddy(intl=True, claim=False)
        self.assertNotIn("error", r)
        self.assertNotIn("growth_tasks", r)
        mod.ci_workbuddy(intl=False, claim=True)
        self.assertFalse(any(c[0] == "cn" for c in calls), "领取路径不该多打成长计划接口")


if __name__ == "__main__":
    unittest.main()
