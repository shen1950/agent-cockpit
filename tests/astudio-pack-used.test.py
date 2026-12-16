"""AStudio 逐包已用真值不许被清空（离线，不读不写真实 quota-ledger.json）。

2026-12-07 用户报「已过期那 37 笔的记录怎么又没了」：
上午给 AStudio 加了「按官方余额反推逐笔剩余」之后，
厂商的消耗流水缺账（反代只扣余额、不写明细）→ 本轮算不出 used 变成常态，
于是台账 merge 里那段「推算值算不出来就把台账里的 used 清掉」的逻辑被频繁触发，
把 31 笔**已过期**包的已用真值清成了 null，界面退回「获得 100 积分」。

三条判据：
  ① 已过期包的 used（厂商流水核实过的真值）不许被清；
  ② 左侧/剩余同理；
  ③ 按余额反推出来的估算值**仍然**不许固化进终态（否则余额回升也不改）。

运行：python tests/astudio-pack-used.test.py
"""
import ast
import datetime as dt
import sys
from pathlib import Path

SRC = Path(__file__).resolve().parents[1] / "src-tauri" / "vendor" / "agenthub.py"
NAMES = {"quota_ledger_merge", "_ledger_item", "_f", "_astudio_alloc_by_balance",
         "_pack_sig", "_pack_ident", "_pack_period_rolled", "_pack_archive_period",
         "_quota_ledger_migrate", "_exp_is_past"}
ns = {"dt": dt, "_QUOTA_LEDGER_SEP": "\x1f", "EXPIRY_UNKNOWN": "未给出",
      "QUOTA_LEDGER_VERSION": 2,
      "GROUP_ORDER": ["套餐基础积分", "平台奖励积分", "购买积分", "其他"],
      "TRAE_GROUP_ALIAS": {},
      "_DERIVED_LEFT_PRODUCTS": frozenset({"astudio"})}


def _exp_ms_of(text):
    return int(dt.datetime.strptime(text, "%Y-%m-%d %H:%M:%S").timestamp() * 1000)
tree = ast.parse(SRC.read_text(encoding="utf-8-sig"))
for node in tree.body:
    if isinstance(node, ast.FunctionDef) and node.name in NAMES:
        exec(compile(ast.Module(body=[node], type_ignores=[]), str(SRC), "exec"), ns)

merge = ns["quota_ledger_merge"]
FAILS = []


def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""))
    if not cond:
        FAILS.append(name)


def pack(expires_on, total=100.0, used=None, left=None, voided=None, expired=True):
    return {
        "product": "astudio", "account": "acct", "group": "通用积分",
        "label": "每日登录赠送", "unit": "积分", "expires_on": expires_on,
        "total": total, "used": used, "left": left, "voided": voided,
        "expired": expired, "granted_on": "2026-10-01 10:00", "granted_src": "vendor",
        "granted_est": False, "resource_id": None,
        "first_seen": "2026-11-01 10:00", "last_seen": "2026-11-01 10:00",
    }


def item_of(rec):
    """厂商这一轮返回的一笔：没有 used/left（厂商不给逐笔剩余）。"""
    return {
        "label": rec["label"], "total": rec["total"], "used": None, "left": None,
        "unit": rec["unit"], "expires_on": rec["expires_on"], "expired": rec["expired"],
        "granted_on": rec["granted_on"], "granted_src": rec["granted_src"],
        "granted_est": rec["granted_est"], "resource_id": rec["resource_id"],
        "voided": None,
    }


def build():
    led = {"packs": {}}
    for idx, (exp, used, left, voided) in enumerate([
        ("2026-11-02 23:56:28", 100.0, 0.0, None),      # 用光
        ("2026-11-03 00:01:08", 0.0, 100.0, 100.0),      # 过期作废
        ("2026-11-22 16:28:30", 3503.0, 1497.0, 1497.0),
    ]):
        rec = pack(exp, used=used, left=left, voided=voided)
        rec["total"] = 5000.0 if used == 3503.0 else 100.0
        key = f"astudio\x1facct\x1fs\x1f{exp}\x1f{rec['total']:.6f}"
        led["packs"][key] = rec
    groups = [{"name": "通用积分", "scope": "", "unit": "积分", "official_pool": True,
               "total": 0, "left": 0, "used": 0,
               "items": [item_of(r) for r in led["packs"].values()]}]
    return led, groups


# ① 已过期的真值不许被清
led, groups = build()
before = {k: v.get("used") for k, v in led["packs"].items()}
merge("astudio", "acct", groups, led=led)
after = {k: v.get("used") for k, v in led["packs"].items()}
kept = sum(1 for k, v in before.items() if v is not None and after.get(k) == v)
check("expired_used_survives_merge", kept == 3, f"保住了 {kept}/3")
kept_left = sum(1 for k, v in led["packs"].items() if v.get("left") is not None)
check("expired_left_survives_merge", kept_left == 3, f"保住了 {kept_left}/3")
kept_voided = sum(1 for k, v in led["packs"].items() if v.get("voided") is not None)
check("expired_voided_survives_merge", kept_voided == 2, f"保住了 {kept_voided}/2")

# ② 这些值要真的回到明细里（界面才显示「已用 100 / 100」而不是「获得 100」）
out = merge("astudio", "acct", groups, led=led)
shown = [i for g in out for i in g.get("items") or [] if i.get("used") is not None]
check("expired_items_show_used", len(shown) == 3, f"明细里带 used 的 {len(shown)}/3")

# ③ 估算值不许固化进终态
rec = pack("2026-12-08 13:40:31", total=100.0, expired=False)
rec["used"] = 47.0
rec["left"] = 53.0
rec["astudio_settled_est"] = True
led2 = {"packs": {"astudio\x1facct\x1fs\x1f2026-12-08 13:40:31\x1f100.000000": rec}}
item = item_of(dict(rec, used=None, left=None))
item["used_derived"] = True
item["used"] = 47.0
item["left"] = 53.0
groups2 = [{"name": "通用积分", "scope": "", "unit": "积分", "official_pool": True,
            "total": 0, "left": 0, "used": 0, "items": [item]}]
merge("astudio", "acct", groups2, led=led2)
key = "astudio\x1facct\x1fs\x1f2026-12-08 13:40:31\x1f100.000000"
check("estimate_never_settled",
      not led2["packs"][key].get("astudio_settled"),
      "估算值被固化成终态了——余额回升也不会再变")

# ④ 按余额反推：加总必须等于官方余额；容量不够时宁可拒绝摊派
grants = []
for i in range(3):
    grants.append({"asset": "GENERAL_POINTS", "total": 100.0,
                   "_grant_ms": 1_700_000_000_000 + i * 86_400_000,
                   "_exp_ms": 1_800_000_000_000 + i * 86_400_000})
alloc = ns["_astudio_alloc_by_balance"]
res = alloc(grants, "GENERAL_POINTS", 150.0, 1_750_000_000_000)
check("alloc_sums_to_official",
      res and abs(sum(left for _, left in res.values()) - 150.0) < 1e-9,
      f"合计 {sum(left for _, left in res.values()) if res else None}")
# 官方余额 400 > 全部有效笔的发放额 300：摊不出来，必须拒绝，
# 不能给一个「加起来对不上官方」的数（那是界面上两张嘴打架）。
check("alloc_rejects_over_capacity",
      alloc(grants, "GENERAL_POINTS", 400.0, 1_750_000_000_000) == {},
      "摊了一个加总与官方余额对不上的数")
# 官方余额 250 能摊，且加总仍是 250
res250 = alloc(grants, "GENERAL_POINTS", 250.0, 1_750_000_000_000)
check("alloc_partial_sums_to_official",
      res250 and abs(sum(left for _, left in res250.values()) - 250.0) < 1e-9)

# ⑤ 摊派方向不许倒挂（2026-12-07 用户截图：01-03 已用 47、01-04 已用 100）
# FEFO = 先到期先扣 → 消耗集中在**最早到期**的笔，剩余积在最晚那几笔。
# 任何「更早到期的笔剩余 > 更晚到期的笔剩余」的序列都是方向反了。
grants5 = []
for i in range(5):
    grants5.append({"asset": "GENERAL_POINTS", "total": 100.0,
                    "_grant_ms": 1_700_000_000_000 + i * 86_400_000,
                    "_exp_ms": 1_800_000_000_000 + i * 86_400_000})
res5 = alloc(grants5, "GENERAL_POINTS", 250.0, 1_750_000_000_000)
by_exp = sorted(res5.items(), key=lambda kv: grants5[kv[0]]["_exp_ms"])
lefts = [left for _, (used, left) in by_exp]
monotonic = all(lefts[i] <= lefts[i + 1] for i in range(len(lefts) - 1))
check("alloc_fefo_direction_not_reversed", monotonic,
      f"到期升序的剩余序列 {lefts}——早到期的笔反而剩得多，方向反了")

# ⑥ 锚点不许强制留余额：activityNextExpireTime 是「下一个过期时间点」，
# 不是「下一个还有余额的包」——已扣光但未到期的包照样出现在那里
# （2026-11-28 用户验证的记录：当时的锚点 12-26 就是被扣光的 30 笔之一）。
# 若强行给锚点留余额就得从后面借，剩余最多的 1000 分分包会被整笔写成已用。
grants6 = []
for i in range(3):
    grants6.append({"asset": "GENERAL_POINTS", "total": 100.0,
                    "_grant_ms": 1_700_000_000_000 + i * 86_400_000,
                    "_exp_ms": 1_750_000_000_000 + i * 100_000_000})
res6 = alloc(grants6, "GENERAL_POINTS", 5.0, 1_749_900_000_000, 1_750_100_000_000)
check("alloc_anchor_may_be_drained",
      res6 and res6[1][1] == 0.0 and res6[2][1] == 5.0,
      f"锚点 {res6.get(1)} / 末笔 {res6.get(2)}——锚点被强行留余额了")
check("alloc_sum_still_official_after_no_anchor_fix",
      res6 and abs(sum(l for _, l in res6.values()) - 5.0) < 1e-9)

# ⑦ 结转式：台账里核实过的历史已用（如 11-28 对过账的 252/748）不许被重算冲掉
led7 = {"packs": {
    "astudio\x1fuid\x1fs\x1f2027-01-03 23:56:30\x1f1000.000000": {
        "product": "astudio", "account": "uid", "group": "通用积分",
        "label": "客户端下载奖励", "unit": "积分", "expires_on": "2027-01-03 23:56:30",
        "total": 1000.0, "used": 252.0, "left": 748.0, "expired": False,
    },
    "astudio\x1fuid\x1fs\x1f2027-01-05 15:32:43\x1f100.000000": {
        "product": "astudio", "account": "uid", "group": "通用积分",
        "label": "每日登录赠送", "unit": "积分", "expires_on": "2027-01-05 15:32:43",
        "total": 100.0, "used": 0.0, "left": 100.0, "expired": False,
    },
}}
grants7 = [
    {"asset": "GENERAL_POINTS", "total": 1000.0,
     "_grant_ms": 1_700_000_000_000, "_exp_ms": _exp_ms_of("2027-01-03 23:56:30")},
    {"asset": "GENERAL_POINTS", "total": 100.0,
     "_grant_ms": 1_700_020_000_000, "_exp_ms": _exp_ms_of("2027-01-05 15:32:43")},
]
# 官方余额 748：待扣 352 = 台账已扣 252 + 新增 100 → 新增按 FEFO 落在更早到期的分包
# 关键断言：台账里的 252 是基准，新增消耗**往后推**（252→352），绝不重算冲成 0
res7 = ns["_astudio_alloc_by_balance"](grants7, "GENERAL_POINTS", 748.0,
                                       _exp_ms_of("2026-12-07 22:00:00"), 0, "uid")
check("carryforward_keeps_verified_used",
      res7 and abs(res7[0][0] - 352.0) < 1e-6 and abs(res7[0][1] - 648.0) < 1e-6,
      f"分包 {res7.get(0)}——应为台账 252 基础上推进到 352，而不是重算成 0")
check("carryforward_advances_delta",
      res7 and abs(res7[1][0] - 0.0) < 1e-6 and abs(res7[1][1] - 100.0) < 1e-6,
      f"第二笔 {res7.get(1)}——更晚到期的笔不该被扣")

print()
if FAILS:
    print(f"✗ {len(FAILS)} 项失败：{FAILS}")
    sys.exit(1)
print("ALL PASS")
