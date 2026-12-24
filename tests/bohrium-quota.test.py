"""玻尔·科学空间（Bohrium / SciX）额度与逐包明细的离线回归测试。

不联网：cookie 罐写到临时目录，接口用替身顶掉。报文形状照 2026-12-15 本机
实测那几份抄（account/info、benefits/quota/info、membership/info、integral_page）。
"""
import argparse
import base64
import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import time
import types
import unittest

SCRIPT = Path(os.environ.get("AGENTHUB_TEST_SCRIPT",
                             Path(__file__).resolve().parents[1] / "src-tauri" / "vendor" / "agenthub.py"))
SOURCE = compile(SCRIPT.read_text(encoding="utf-8"), str(SCRIPT), "exec")
UID = 4804434

ACCOUNT = {"userId": UID, "orgId": 4796027, "userName": "Reinforcement-Learning",
           "phone": "132****6609", "extend": {"nickName": ""}}
# ⚠ 厂商四个数的口径（2026-12-15 两次实测对出来的）：
#   quotaTotal = 当月套餐**发放额**；quotaAvailable = 套餐**还剩**；
#   extraTotal = 额外光子**还剩**；total = 账户**当前剩余余额** = quotaAvailable + extraTotal。
# 所以 extraTotal 与 total 都不是"发放总额"——总额只能靠发放流水求和。
# 汇总与发放差 426，所列消费不完整，不能直接认定 426 都是消费。
# 退还（任务中止退分）不是新发放：它冲销的是一笔消耗，绝不能算进"共获得"。
# 夹具里放一笔 200 的退还，验证它既不进逐包、也不进总额。
EXTRA_GRANTED = 20000 + 10000 + 300 + 2000 + 5000          # 37,300（不含退还）
EXTRA_SPENT = 426
QUOTA = {"userId": UID, "userType": "bohrVersion", "total": 3826 + 36874,
         "quotaTotal": 4000, "quotaAvailable": 3826,
         "extraTotal": EXTRA_GRANTED - EXTRA_SPENT, "extraExpireTime": "",
         "extraNextExpireAmount": 0, "extraExpire7DayAmount": 0, "nextResetDate": ""}
MEMBERSHIP = {"level": "Plus", "isFree": True, "expireDate": "2027-01-15",
              "photonNumber": 4000, "display": True}


def _pack(amount, remark, created, expire, rid, event=1, source=1):
    return {"id": rid, "changeNum": amount, "createTime": created, "eventType": event,
            "expireAt": expire, "rechargeSource": source, "remark": remark,
            "remarkEn": remark}


# 九条示例流水，包括两条消费和一条退还。
PACKS = {"items": [
    _pack(4000, "Plus会员权益", "2026-12-15T18:07:14+08:00", "2027-01-14", 62820201),
    _pack(20000, "学术写作升级赠送", "2026-12-15T18:09:16+08:00", "2027-03-15", 62820202),
    _pack(10000, "客户端注册赠送", "2026-12-15T18:25:29+08:00", "2027-03-15", 62820203),
    _pack(300, "Carsi用户专属权益", "2026-12-15T18:46:48+08:00", "2026-12-16", 62820204),
    _pack(2000, "玻尔社区每日任务", "2026-12-15T19:41:01+08:00", "2027-01-14", 62820205),
    _pack(5000, "邀请送光子", "2026-12-15T20:07:31+08:00", "2027-03-15", 62820206),
    # 退还：eventType=1 但它是冲销，不是发放
    _pack(200, "学术搜索-AI小导师-退还", "2026-12-15T19:01:48+08:00", "", 62820209),
    _pack(17, "Bohrium 模型网关按量结算（每份0.01元）", "2026-12-15T21:00:03+08:00", "", 62820207,
          event=2, source=2),
    _pack(1, "Bohrium 模型网关按量结算（每份0.01元）", "2026-12-15T21:00:06+08:00", "", 62820208,
          event=2, source=2),
], "page": 1, "pageSize": 200, "total": 9, "totalPage": 1}


def _b64(obj):
    raw = json.dumps(obj, separators=(",", ":")).encode()
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def fake_jwt(exp=None, uid=UID):
    exp = int(time.time()) + 300 * 86400 if exp is None else exp
    return ".".join([_b64({"alg": "RS256", "typ": "JWT"}),
                     _b64({"exp": exp, "identity": {"bizCode": "bohr", "bizUserId": uid,
                                                    "orgId": 4796027, "userId": uid,
                                                    "userType": "bohrVersion", "env": "prod"}}),
                     "signature-not-verified"])


class BohriumQuotaTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name) / "com.bohrium.scix"
        self.root.mkdir(parents=True)
        self.answer = {"account/info": dict(ACCOUNT),
                       "benefits/quota/info": dict(QUOTA),
                       "membership/info": dict(MEMBERSHIP),
                       "expire_page?page=1&pageSize=100": dict(items=[], total=0, page=1)}
        self.errs = {}
        self.post_err = ""
        self.calls = []
        self.write_cookies()

    def tearDown(self):
        self.tmp.cleanup()

    # 每条用例都重新装载模块：runpy 每次是一份独立命名空间，**替身必须挂进
    # 函数自己那份 globals**，否则读的是本机真登录态、还真联网（这条踩过）。
    def stub(self):
        mod = types.ModuleType("bohrium_quota_fixture")
        mod.__file__ = str(SCRIPT)
        sys.modules["bohrium_quota_fixture"] = mod
        exec(SOURCE, mod.__dict__)
        mod._quota_ledger_path = lambda: self.root / "quota-ledger.json"
        mod._bohrium_req = self.fake_req
        mod._bohrium_post = self.fake_post
        self.assertTrue(mod.bohrium_credit.__globals__ is mod.__dict__)
        self.ns = mod.__dict__
        return self.ns

    def fake_req(self, path=None, jar=None, timeout=15, **kw):
        self.calls.append((path, kw))
        # 真实现是 `_bohrium_req(BOHRIUM_MAIN + path, headers)`：第一个参数是**整个 URL**，
        # cookie 罐在第二个参数。判据按"路径后缀"认，别按等值比。
        route = next((k for k in self.answer if str(path).endswith(k)), "")
        if route in self.errs:
            return None, self.errs[route]
        for key, data in self.answer.items():
            if str(path).endswith(key):
                return dict(data), ""
        return None, f"HTTP 404 {path}"

    def fake_post(self, path=None, jar=None, body=None, timeout=20, **kw):
        self.calls.append((path, kw))
        if self.post_err:
            return None, self.post_err
        if str(path).endswith("/account/user/integral_page"):
            return json.loads(json.dumps(PACKS)), ""
        return None, f"HTTP 404 {path}"

    def credit(self, **kw):
        return self.stub()["bohrium_credit"](profile=str(self.root), **kw)

    def write_cookies(self, token=None):
        token = token or fake_jwt()
        rows = [{"raw_cookie": f"brmToken={token}; Path=/; Max-Age=31536000",
                 "path": ["/", True], "domain": {"Suffix": "bohrium.com"},
                 "expires": {"AtUtc": "2027-03-15T10:33:41Z"}},
                {"raw_cookie": "sessionId=0000; Path=/", "domain": {"Suffix": "bohrium.com"},
                 "expires": {"AtUtc": "2027-12-15T10:26:37Z"}}]
        (self.root / ".cookies").write_text(json.dumps(rows), encoding="utf-8")

    def buckets(self, out):
        return {g["name"]: g for g in out["data"]["vendorGroups"]}

    # ---- 离线：只读本机 ----
    def test_offline_reads_identity_from_jwt(self):
        ns = self.stub()
        out = ns["botanist_credit_offline"](profile=str(self.root))
        self.assertEqual(out["data"]["userId"], str(UID))
        self.assertEqual(out["source"], "local-cache")
        self.assertEqual(out["data"]["vendorGroups"], [], "离线不该编额度")

    # ---- 联网：两档汇总 + 账号名 ----
    def test_online_reads_account_and_two_rows(self):
        out = self.credit()
        self.assertNotIn("error", out)
        d, who = out["data"], out["who"]
        self.assertEqual(who["name"], "Reinforcement-Learning")
        self.assertEqual(d["userId"], str(UID))
        groups = self.buckets(out)
        self.assertEqual(set(groups), {"本月套餐光子", "额外光子"})
        plan = groups["本月套餐光子"]
        self.assertEqual((plan["used"], plan["total"], plan["remaining"]), (174, 4000, 3826))
        self.assertEqual(plan["unit"], "光子")
        self.assertEqual(out["source"], "server")

    def test_extra_total_is_grants_not_the_remainder(self):
        """extraTotal 是**额外还剩多少**，不是总额。
        额外档的总额要用发放流水合计——否则会显示成「已用 0」（那是在说没花过）。"""
        out = self.credit()
        extra = self.buckets(out)["额外光子"]
        flow_total = sum(it["total"] for it in extra["items"])
        self.assertEqual(extra["total"], flow_total)
        self.assertEqual(extra["total"], EXTRA_GRANTED)
        self.assertIsNone(extra["used"], "流水不平不能将差额归为消费")
        self.assertEqual(extra["remaining"], QUOTA["extraTotal"])

    def test_plan_bucket_is_the_subscription_grant_only(self):
        """套餐档 = 当期订阅发放那一笔（金额等于 quotaTotal）；
        「学术写作升级赠送」这类活动赠送不能算进套餐（会与厂商的套餐 4000 对不上）。"""
        out = self.credit()
        plan = self.buckets(out)["本月套餐光子"]
        self.assertEqual(len(plan["items"]), 1)
        self.assertEqual(plan["items"][0]["total"], QUOTA["quotaTotal"])
        self.assertEqual(plan["total"], QUOTA["quotaTotal"])
        self.assertEqual(plan["items"][0]["label"], "Plus会员权益")

    def test_packs_skip_charges(self):
        """eventType=2 是扣费（模型网关按量结算），changeNum 也是正数——
        只看符号会把扣费当成发放混进逐包明细。"""
        out = self.credit()
        items = [it for g in out["data"]["vendorGroups"] for it in (g.get("items") or [])]
        self.assertTrue(items, "该有逐笔明细")
        self.assertFalse([it for it in items if "按量结算" in it["label"]], "扣费不该进发放明细")
        self.assertFalse([it for it in items if "退还" in it["label"]])

    def replay(self, rows, left, upcoming=(), at="2026-12-17 00:23:00"):
        ns = self.stub()
        extra = dict(name="额外光子", remaining=left, official_pool=True)
        ns["_bohrium_reconcile"]([extra], rows, upcoming, ns["_bohrium_time"](at))
        return extra, {p["resource_id"]: p for p in extra["items"]}

    def test_consolidated_return_uses_new_balance_and_keeps_history(self):
        rows = PACKS["items"] + [
            _pack(81000, "光子退回", "2026-12-22T23:32:04+08:00", "2027-01-21", 99)]
        ns = self.stub()
        now = ns["_bohrium_time"]("2026-12-24 12:00:00")
        plan = dict(name="本月套餐光子", total=4000, remaining=3826, used=174, expiresAt=0)
        extra = dict(name="额外光子", remaining=81000)
        groups = [plan, extra]
        for left in (81000, 80990, 80990):
            extra["remaining"] = left
            _, refunds = ns["_bohrium_reconcile"](groups, rows[::-1], [], now)
            self.assertEqual([r["amount"] for r in refunds], [200])
            self.assertEqual((plan["items"][0]["used"], plan["remaining"]), (174, 3826))
            self.assertEqual((extra["used"], extra["total"]), (81000-left, 81000))
            live = [p for p in extra["items"] if not p.get("expired")]
            self.assertEqual([(p["resource_id"], p["left"]) for p in live], [("99", left)])
            self.assertEqual(live[0]["expires_on"], "2027-01-21 23:59:59")
            self.assertEqual(len(extra["items"]), 6)

    def test_return_expiry_and_later_grants(self):
        rows = [_pack(81000, "光子退回", "2026-12-22T23:32:04+08:00", "2027-01-21", 99),
                _pack(300, "活动", "2027-01-20 10:00:00", "2027-02-01", 100)]
        g, by = self.replay(rows, 81300, at="2027-01-21 23:59:59")
        self.assertEqual((g["total"], g["used"]), (81300, 0))
        g, by = self.replay(rows, 290, at="2027-01-22 00:00:00")
        self.assertTrue(by["99"]["expired"])
        self.assertIsNone(by["99"]["used"])
        self.assertEqual((g["total"], g["used"], by["100"]["left"]), (300, 10, 290))

    def test_midnight_and_new_grant(self):
        rows = [
            _pack(2000, "社区", "2026-12-15 10:00:00", "2027-01-14", 1),
            _pack(700, "消费", "2026-12-16 10:00:00", "", 2, 2),
            _pack(300, "Carsi用户专属权益", "2026-12-16T23:45:25+08:00", "2026-12-17", 3),
            _pack(39, "消费", "2026-12-16 23:55:00", "", 4, 2),
        ]
        g, by = self.replay(rows[::-1], 1561, at="2026-12-16 23:58:00")
        self.assertEqual((by["1"]["used"], by["3"]["used"], by["3"]["left"]), (700, 39, 261))
        self.assertTrue(by["1"]["used_est"])
        g, by = self.replay(rows, 1561, at="2026-12-17 00:00:00")
        self.assertTrue(by["3"]["expired"])
        self.assertIsNone(by["3"]["used"])
        rows.extend([
            _pack(261, "过期光子", "2026-12-17 00:18:00", "2026-12-17", 5, 3),
            _pack(300, "Carsi用户专属权益", "2026-12-17 00:22:02", "2026-12-18", 6),
        ])
        g, by = self.replay(rows, 1600)
        self.assertEqual((g["used"], by["3"]["used"], by["3"]["voided"]), (739, 39, 261))
        self.assertEqual((by["6"]["used"], by["6"]["left"]), (0, 300))
        self.assertNotIn("5", by)

    def daily_refresh(self, ledger, at, remaining=None, zero_at=None, void=None, account="sample", rid=3):
        ns = self.ns
        now = ns["_bohrium_time"](at)
        rows = [_pack(300, "Carsi用户专属权益", "2026-12-17T00:22:02+08:00", "2026-12-18", rid),
                _pack(2000, "长期", "2026-12-15 18:00:00", "2027-01-14", 2),
                _pack(100, "消费", "2026-12-15 19:00:00", "", 4, 2)]
        if void:
            rows.append(_pack(void, "过期", "2026-12-18 00:18:00", "2026-12-18", 5, 3))
        upcoming = [] if remaining is None else [
            dict(createdTime="2026-12-17 00:22:02", expireTime="2026-12-18 00:00:00", remaining=remaining)]
        extra = dict(name="额外光子", remaining=1800, official_pool=True, category="平台奖励积分", unit="光子")
        ns["_bohrium_reconcile"]([extra], rows, upcoming, now, zero_window_at=ns["_bohrium_time"](zero_at))
        groups = ns["credit_groups"](ns["credit_buckets"]({"vendorGroups": [extra]}), now=now)
        g, = ns["quota_ledger_merge"]("bohrium", account, groups, now=now, led=ledger)
        daily, other = g["items"]
        self.assertEqual((other["used"], g["left"]), (100, 1800))
        if daily["expired"]:
            self.assertEqual(g["expired_used"], daily["used"])
        return daily

    def test_daily_disappears_before_midnight_and_stays_spent(self):
        self.stub()
        ledger = {"packs": {}}
        refresh = self.daily_refresh
        refresh(ledger, "2026-12-17 23:51:41", remaining=165)
        # 临期页失败或汇总早于到账，不能当作耗尽，不能用流水推算的 0 覆盖 135。
        for zero in (None, "2026-12-17 00:22:01"):
            p = refresh(ledger, "2026-12-17 23:53:00", zero_at=zero)
            self.assertEqual((p["used"], p["left"]), (135, 165))
        p = refresh(ledger, "2026-12-17 23:59:15", zero_at="2026-12-17 23:59:10")
        self.assertEqual((p["used"], p["left"]), (300, 0))
        for at in ("2026-12-18 00:00:00", "2026-12-18 00:09:00"):
            p = refresh(ledger, at)
            self.assertEqual((p["used"], p["voided"], p["left"]), (300, 0, 0))
        for kw in (dict(account="other"), dict(rid=99)):
            self.assertIsNone(refresh(ledger, "2026-12-18 00:10:00", **kw)["used"])
        p = refresh(ledger, "2026-12-18 00:18:10", void=5)
        self.assertEqual((p["used"], p["voided"]), (295, 5))

    def test_partial_daily_waits_for_late_expiry_and_does_not_fake_zero(self):
        self.stub()
        ledger = {"packs": {}}
        self.daily_refresh(ledger, "2026-12-17 23:59:45", remaining=261)
        for zero in ("2026-12-17 23:59:59", "2026-12-18 00:01:00"):
            p = self.daily_refresh(ledger, "2026-12-18 00:01:10", zero_at=zero)
            self.assertEqual((p["used"], p["voided"], p["from_ledger"]), (39, None, True))
        p = self.daily_refresh(ledger, "2026-12-18 00:18:10", void=250)
        self.assertEqual((p["used"], p["voided"]), (50, 250))
        self.assertFalse(p.get("from_ledger"))

    def test_confirmed_daily_is_specific_and_official_expiry_wins(self):
        self.stub()
        ledger = {"packs": {}}
        p = self.daily_refresh(ledger, "2026-12-18 00:09:00")
        self.assertIsNone(p["used"])
        rec = next(x for x in ledger["packs"].values() if x["resource_id"] == "3")
        rec["bohrium_daily"] = dict(source="user", used=300, at="2026-12-18 00:10:00")
        p = self.daily_refresh(ledger, "2026-12-18 00:12:00")
        self.assertEqual((p["used"], p["voided"], p["detail"]), (300, 0, "用户确认"))
        p = self.daily_refresh(ledger, "2026-12-18 00:19:00", void=20)
        self.assertEqual((p["used"], p["voided"]), (280, 20))
        p = self.daily_refresh(ledger, "2026-12-18 00:20:00")
        self.assertEqual((p["used"], p["voided"]), (280, 20))

    def test_verified_amounts_survive_unmatched_expiry_and_missing_spend(self):
        rows = [
            _pack(20000, "赠送", "2026-12-15 10:00:00", "2027-01-14", 1),
            _pack(300, "Carsi用户专属权益", "2026-12-16T23:45:25+08:00", "2026-12-17", 2),
            _pack(261, "过期光子", "2026-12-17 00:18:00", "2026-12-17", 3, 3),
            _pack(300, "Carsi用户专属权益", "2026-12-17T00:22:02+08:00", "2026-12-18", 4),
        ] + [_pack(5000, "过期光子", "2026-12-17 00:15:00", "2026-12-16", i, 3) for i in range(5, 8)]
        official = dict(createdTime="2026-12-17 00:22:02", expireTime="2026-12-18 00:00:00",
                        grantAmount=300, remaining=300, id=500)
        g, by = self.replay(rows, 5104, [official])
        self.assertIsNone(g["used"])
        self.assertIsNone(by["1"]["left"])
        self.assertEqual((by["2"]["used"], by["2"]["voided"]), (39, 261))
        self.assertEqual((by["4"]["used"], by["4"]["left"]), (0, 300))
        self.assertIn("15,000", g["detail"])
        self.assertIn("235", g["detail"])
        g, by = self.replay(rows, 5065, [dict(official, remaining=261)])
        self.assertEqual((by["4"]["used"], by["4"]["left"]), (39, 261))
        g, by = self.replay(rows, 5065, [dict(official, remaining=301)])
        self.assertIsNone(by["4"]["left"])

    def test_spent_daily_with_unrelated_gap_and_oversized_expiry(self):
        rows = [
            _pack(4000, "Plus会员权益", "2026-12-15 17:00:00", "2027-01-14", 1),
            _pack(20000, "奖励", "2026-12-15 18:00:00", "2027-01-14", 2),
            _pack(300, "Carsi用户专属权益", "2026-12-15 18:46:48", "2026-12-16", 3),
            _pack(200, "任务", "2026-12-15 19:01:30", "", 4, 2),
            _pack(200, "任务-退还", "2026-12-15 19:01:48", "", 5),
            _pack(733, "消费", "2026-12-15 20:00:00", "", 6, 2),
            _pack(5000, "过期", "2026-12-17 00:15:29", "2026-12-16", 7, 3),
            _pack(300, "Carsi用户专属权益", "2026-12-16 23:45:25", "2026-12-17", 8),
        ]
        ns = self.stub()
        def ledger():
            plan = dict(name="本月套餐光子", total=4000, remaining=3826, used=174)
            extra = dict(name="额外光子", remaining=15000)
            ns["_bohrium_reconcile"]([plan, extra], rows[::-1], [], ns["_bohrium_time"]("2026-12-17 00:23:00"))
            self.assertIsNone(extra["used"])
            return {p["resource_id"]: p for p in extra["items"]}
        by = ledger()
        self.assertEqual((by["3"]["used"], by["3"]["left"], by["3"]["voided"]), (300, 0, 0))
        self.assertTrue(by["3"]["used_est"])
        self.assertIsNone(by["8"]["used"])
        # 733 净消费先抵日包 300，再按同日到期的到账顺序抵套餐 174，余 259。
        self.assertEqual((by["2"]["used"], by["2"]["left"]), (259, 19741))
        self.assertTrue(by["2"]["used_est"])
        rows[5]["changeNum"] = 473  # 退款抵销、套餐预留后只够 299
        self.assertIsNone(ledger()["3"]["used"])
        rows[5]["changeNum"] = 733
        rows[2]["createTime"] = "2026-12-15 20:00:01"
        self.assertIsNone(ledger()["3"]["used"])
        rows[2]["createTime"] = "2026-12-15 18:46:48"
        rows[5]["createTime"] = "2026-12-16 00:00:00"
        self.assertIsNone(ledger()["3"]["used"])
        rows[5]["createTime"] = "2026-12-15 20:00:00"
        rows[1]["expireAt"] = "2026-12-16"
        self.assertIsNone(ledger()["3"]["used"])
        rows[1]["expireAt"] = "2027-01-14"
        rows.append(_pack(30, "过期", "2026-12-17 00:16:00", "2026-12-16", 9, 3))
        self.assertIsNone(ledger()["3"]["used"])

    def test_gap_replay_uses_only_eligible_grants_and_recalibrates(self):
        rows = [
            _pack(1000, "长期", "2026-12-15 09:00:00", "2027-06-15", 1),
            _pack(220, "旧消费", "2026-12-15 11:00:00", "", 2, 2),
            _pack(300, "新包", "2026-12-16 18:30:00", "2026-12-21", 3),
            _pack(150, "新消费", "2026-12-16 18:31:00", "", 4, 2),
            _pack(50, "退款任务", "2026-12-16 18:32:00", "", 5, 2),
            _pack(80, "最后到账", "2026-12-16 20:30:00", "2026-12-19", 6),
            _pack(50, "退款任务-退还", "2026-12-16 21:00:00", "", 7),
            _pack(5000, "无对应包的作废", "2026-12-17 00:15:00", "2026-12-16", 8, 3),
        ]
        g, by = self.replay(rows[::-1], 999)
        self.assertEqual([by[k]["used"] for k in ("1", "3", "6")], [220, 150, 0])
        self.assertTrue(all(p["used_est"] for p in by.values()))
        self.assertIsNone(g["used"])
        self.assertEqual(g["remaining"], 999)
        official = dict(createdTime="2026-12-16 18:30:00", expireTime="2026-12-21 00:00:00",
                        grantAmount=300, remaining=260)
        _, by = self.replay(rows, 999, [official])
        # 官方确认只用了 40，另 110 在原消费时刻只能扣长期包。
        self.assertEqual([by[k]["used"] for k in ("1", "3", "6")], [330, 40, 0])
        self.assertEqual(by["3"]["left"], 260)
        self.assertFalse(by["3"].get("used_est"))
        # 临期余额反映出流水没有记录的用量，不能把早于新包发放的消费移过来。
        _, by = self.replay(rows, 949, [dict(official, remaining=100)])
        self.assertEqual([by[k]["used"] for k in ("1", "3", "6")], [220, 200, 0])

    def test_official_zero_and_later_daily_grant_do_not_revive_invalidated_rewards(self):
        rows = [
            _pack(70000, "奖励", "2026-12-15 09:00:00", "2027-03-15", 1),
            _pack(200, "消费", "2026-12-16 11:00:00", "", 2, 2),
            _pack(44805, "过期光子", "2026-12-20 00:15:14", "2026-12-19", 3, 3),
            _pack(16000, "过期光子", "2026-12-20 00:15:16", "2026-12-19", 4, 3),
            _pack(5000, "过期光子", "2026-12-20 00:15:23", "2026-12-19", 5, 3),
        ]
        g, by = self.replay(rows, 0, at="2026-12-20 23:43:00")
        self.assertEqual((g["remaining"], g["used"], by["1"]["left"], by["1"]["used"]), (0, None, 0, 200))
        self.assertFalse(by["1"].get("expired"))
        self.assertNotIn("voided", by["1"])
        self.assertIn("65,805", g["detail"])
        rows.append(_pack(300, "Carsi", "2026-12-21 00:01:00", "2026-12-22", 6))
        daily = dict(createdTime="2026-12-21 00:01:00", expireTime="2026-12-22 00:00:00", remaining=280)
        g, by = self.replay(rows, 280, [daily], at="2026-12-21 10:00:00")
        self.assertEqual((by["1"]["left"], by["6"]["left"], by["6"]["used"]), (0, 280, 20))
        g, by = self.replay(rows, 320, [daily], at="2026-12-21 10:00:00")
        self.assertFalse(by["1"].get("bohrium_unavailable"))
        self.assertEqual(g["remaining"], 320)

    def test_gap_replay_excludes_expired_and_unfunded_debits(self):
        rows = [
            _pack(500, "无有效包", "2026-12-15 09:00:00", "", 1, 2),
            _pack(300, "Carsi", "2026-12-15 20:00:00", "2026-12-16", 2),
            _pack(250, "先到", "2026-12-15 20:30:00", "2027-01-20", 3),
            _pack(300, "后到", "2026-12-15 21:00:00", "2027-01-20", 4),
            _pack(90, "跨日", "2026-12-16 00:00:00", "", 5, 2),
            _pack(230, "消费", "2026-12-16 01:00:00", "", 6, 2),
        ]
        _, by = self.replay(rows[::-1], 222)
        self.assertIsNone(by["2"]["used"])
        self.assertEqual((by["3"]["used"], by["4"]["used"]), (250, 70))

    def test_ambiguous_and_duplicate_expiry_records_are_not_matched(self):
        rows = [_pack(300, "奖励", "2026-12-17 00:22:02", "2026-12-18", i) for i in (1, 2)]
        entry = dict(createdTime="2026-12-17 00:22:02", expireTime="2026-12-18 00:00:00", remaining=300)
        for data, live in [(rows, [entry]), (rows[:1], [entry, entry])]:
            g, by = self.replay(data, len(data)*300, live)
            self.assertTrue(all(p["left"] is None for p in g["items"]))
        rows.append(_pack(261, "过期光子", "2026-12-18 00:18:00", "2026-12-18", 3, 3))
        g, by = self.replay(rows, 0, at="2026-12-18 00:19:00")
        self.assertTrue(all(p.get("voided") is None for p in g["items"]))

    def test_refund_restores_original_and_does_not_charge_newer_grant(self):
        rows = [
            _pack(500, "会员活动", "2026-12-15 10:00:00", "2027-01-15", 1),
            _pack(200, "任务", "2026-12-16 22:30:00", "", 2, 2),
            _pack(300, "Carsi用户专属权益", "2026-12-16 23:00:00", "2026-12-17", 3),
            _pack(200, "任务-退还", "2026-12-17 00:01:00", "", 4),
            _pack(300, "过期光子", "2026-12-17 00:10:00", "2026-12-17", 5, 3),
        ]
        g, by = self.replay(rows, 500)
        self.assertEqual((g["total"], g["used"], by["1"]["left"], by["3"]["used"]), (800, 0, 500, 0))

    def test_ordinary_expiry_day_and_future_grants(self):
        rows = [_pack(500, "A", "2026-12-15 10:00:00", "2026-12-17", 1),
                _pack(250, "B", "2026-12-16 11:00:00", "2026-12-19", 2),
                _pack(200, "消费", "2026-12-17 00:10:00", "", 3, 2)]
        _, by = self.replay(rows, 550)
        self.assertEqual((by["1"]["left"], by["2"]["left"]), (300, 250))
        rows[2]["createTime"] = "2026-12-14 00:00:00"
        _, by = self.replay(rows, 550)
        self.assertIsNone(by["1"]["left"])
        self.assertIsNone(by["2"]["left"])

    def test_missing_expiry_page_and_old_ledger_never_supply_fake_zero(self):
        self.errs["expire_page?page=1&pageSize=100"] = "HTTP 502"
        out = self.credit()
        self.assertEqual(out["source"], "partial")
        ns = self.ns
        groups = ns["credit_groups"](ns["credit_buckets"](out["data"]))
        extra = next(g for g in groups if g["name"] == "平台奖励积分")
        self.assertEqual(extra["left"], QUOTA["extraTotal"])
        self.assertIsNone(extra["used"])
        ledger = {"packs": {}}
        ns["quota_ledger_merge"]("bohrium", "fixture", groups, led=ledger)
        for rec in ledger["packs"].values():
            rec.update(used=rec["total"], left=0, expired=True)
        merged = ns["quota_ledger_merge"]("bohrium", "fixture", groups, led=ledger)
        items = next(g["items"] for g in merged if g["name"] == "平台奖励积分")
        self.assertTrue(all(p["left"] is None and p["used"] is None for p in items))

    def test_duplicate_pages_fail_closed(self):
        ns = self.stub()
        ns["_bohrium_post"] = lambda path, jar, body: (dict(items=PACKS["items"][:1],
            page=body["page"], totalPage=2, total=2), "")
        result = ns["bohrium_credit"](profile=str(self.root))
        extra = self.buckets(result)["额外光子"]
        self.assertEqual(extra["remaining"], QUOTA["extraTotal"])
        self.assertIsNone(extra["total"])
        self.assertEqual(extra["items"], [])
        self.assertIn("重复", result["live_error"])

    def test_refund_is_not_counted_as_a_grant(self):
        """「…-退还」是任务中止退分，冲销一笔消耗，不是新到账的光子。

        把它当包，会让"共获得"凭空多 200、逐包明细里多一个没有到期日的包，
        而且与厂商的 extraTotal 对不上（本机实测：含退还差 4,622，剔除后 622 才平）。
        """
        out = self.credit()
        items = [it for g in out["data"]["vendorGroups"] for it in (g.get("items") or [])]
        self.assertFalse([it for it in items if "退还" in it["label"]],
                         "退还不得作为逐包显示")
        extra = self.buckets(out)["额外光子"]
        self.assertEqual(extra["total"], EXTRA_GRANTED, "共获得里不能含退还的 200")
        self.assertIn("200", extra["detail"])
        self.assertLessEqual(len(extra["note"]), 40)
        self.assertIn("退还", extra.get("detail") or "")

    def test_refund_words_are_recognised_in_other_languages(self):
        """厂商换语言/换措辞也要认出来（refund / return / 返还 / 退回）。"""
        ns = self.stub()
        for label in ("学术搜索-AI小导师-退还", "Refund for aborted task",
                      "task return", "积分返还", "已退回"):
            self.assertTrue(ns["_bohrium_is_refund"](label), label)
        for label in ("邀请送光子", "Plus会员权益", "玻尔社区每日任务"):
            self.assertFalse(ns["_bohrium_is_refund"](label), label)

    def test_pack_unit_is_photon_not_credits(self):
        """逐笔必须自带 unit="光子"。

        漏了它，驱动层默认填 "credits"，界面再把 credits 翻成「积分」——
        玻尔的"光子"就被写成"积分"了（2026-12-16 用户指出）。
        """
        out = self.credit()
        items = [it for g in out["data"]["vendorGroups"] for it in (g.get("items") or [])]
        self.assertTrue(items)
        for it in items:
            self.assertEqual(it.get("unit"), "光子", f"{it['label']} 单位错了")

    def test_pack_expiry_keeps_vendor_day_precision(self):
        """厂商的到期日**只给到日**（expireAt='2027-01-14'），我们不许补时分秒。

        早先这里补了 " 23:59:59"，界面显示成「2027-01-14 23:59」，看上去像厂商
        精确到分钟——那是我编的（2026-12-16 用户追问"这个是从哪拿到的，还是你自己编的"）。
        原样保留 10 个字符即可；"当天结束才作废"的语义由判定层处理，不写进数据。
        """
        out = self.credit()
        items = [it for g in out["data"]["vendorGroups"] for it in (g.get("items") or [])]
        dated = [it for it in items if it.get("expires_on")]
        self.assertTrue(dated)
        for it in dated:
            if "Carsi" in it["label"]:
                self.assertTrue(it["expires_on"].endswith(" 00:00"))
                continue
            self.assertRegex(it["expires_on"], r"^\d{4}-\d{2}-\d{2}$")

    def test_day_granularity_is_declared_and_used(self):
        """产品要声明"到期日只到日"，档位与产品级文本都只显示日期。"""
        out = self.credit()
        self.assertEqual(out["data"].get("expiryGranularity"), "day")
        for g in out["data"]["vendorGroups"]:
            exp = g.get("expires") or ""
            self.assertNotIn(":", exp, f"档位到期日不该带时分：{exp}")

    def test_pack_grant_time_keeps_vendor_precision(self):
        out = self.credit()
        items = [it for g in out["data"]["vendorGroups"] for it in (g.get("items") or [])]
        got = [it["granted_on"] for it in items if it.get("granted_on")]
        self.assertTrue(got)
        self.assertTrue(any(g.startswith("2026-12-15T") for g in got), got[:2])

    def test_missing_packs_keeps_the_two_summary_rows(self):
        """流水读不到时**不能**丢掉汇总：明细缺就只出两档，不能画成 0。"""
        self.post_err = "HTTP 502"
        out = self.credit()
        groups = self.buckets(out)
        self.assertEqual(len(groups), 2)
        self.assertEqual(groups["本月套餐光子"]["remaining"], QUOTA["quotaAvailable"])
        self.assertIn("HTTP 502", out.get("live_error", ""))
        self.assertEqual(out["source"], "partial")

    def test_membership_expiry_is_day_only(self):
        """会员到期日厂商只给 '2027-01-15'：毫秒是当天 00:00，显示也只到日。

        早先这里补成当天 23:59:59.999 再显示「23:59」——时刻是我编的。
        现在：毫秒按当天 00:00 存，"当天结束才作废"由判定层处理（见 quota::expiry），
        给界面看的文本走 day_text()，一个时分的字符都不多给。
        """
        ns = self.stub()
        out = ns["bohrium_credit"](profile=str(self.root))
        self.assertEqual(out["data"]["expiresAt"] % 1000, 0, "不该补到 23:59:59.999")
        self.assertEqual(ns["day_text"](out["data"]["expiresAt"]), "2027-01-15")
        self.assertEqual(ns["exp_text"](out["data"]["expiresAt"]), "2027-01-15 00:00",
                         "exp_text 是通用格式化，会带时分；产品层不该用它")

    def test_account_name_falls_back_to_masked_phone_then_uid(self):
        self.answer["account/info"] = {**ACCOUNT, "userName": "", "extend": {"nickName": ""}}
        self.assertEqual(self.credit()["who"]["name"], "132****6609")
        self.answer["account/info"] = {**ACCOUNT, "userName": "", "phone": "", "extend": {}}
        self.assertTrue(self.credit()["who"]["name"].startswith("玻尔账号"))

    # ---- 读不到时的三种说法 ----
    def test_missing_jar_says_not_logged_in(self):
        (self.root / ".cookies").unlink()
        out = self.credit()
        self.assertIn("没找到玻尔", out["error"])
        self.assertNotIn("HTTP", out["error"])

    def test_jar_without_brm_token_is_not_a_login(self):
        (self.root / ".cookies").write_text(json.dumps([
            {"raw_cookie": "acw_tc=abc; Path=/", "domain": {"HostOnly": "www.bohrium.com"}}]),
            encoding="utf-8")
        self.assertIn("brmToken", self.credit()["error"])

    def test_server_down_falls_back_to_identity_not_zero(self):
        self.errs = {"benefits/quota/info": "HTTP 502", "account/info": "HTTP 502"}
        out = self.credit()
        self.assertEqual(out["data"]["vendorGroups"], [], "读不到额度就只有账号，绝不画 0")
        self.assertEqual(out["data"]["userId"], str(UID))
        self.assertEqual(out["source"], "local-cache")
        self.assertIn("HTTP 502", out["live_error"])

    def test_partial_reads_keep_what_came_back(self):
        self.errs = {"membership/info": "HTTP 502"}
        out = self.credit()
        self.assertEqual(out["source"], "partial")
        self.assertEqual(self.buckets(out)["本月套餐光子"]["remaining"], 3826)
        self.assertIn("HTTP 502", out["live_error"])

    # ---- 走 cmd_quota 的出口：左右合计要对得上 ----
    def test_cmd_quota_sums_buckets_and_reports_plan(self):
        ns = self.stub()
        args = argparse.Namespace(product="bohrium", profile=str(self.root), json=True,
                                  local=False, write=False)
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            ns["cmd_quota"](None, args)
        entry = json.loads(buf.getvalue())[0]
        self.assertEqual(entry["account"], "Reinforcement-Learning")
        self.assertEqual(entry["plan"], "Plus（免费）")
        self.assertEqual(len(entry["groups"]), 2)
        # 合计 = 两档之和，且与厂商的账户当前余额对得上
        self.assertAlmostEqual(entry["left"], 3826 + QUOTA["extraTotal"], places=2)
        self.assertAlmostEqual(entry["total"], 4000 + EXTRA_GRANTED, places=2)
        self.assertEqual(len(entry["buckets"]), 2)


if __name__ == "__main__":
    unittest.main()
