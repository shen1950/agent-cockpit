# -*- coding: utf-8 -*-
"""AgentCockpit WorkBuddy 账号卡限免额度采集（纯 Python 标准库，零网络/零模型请求）。

用法：
  python -I -B -u -X utf8 wb-free-quota.py --db <缓存sqlite路径> [--home-ai ...] [--home-cn ...] [--now-ms ...]

输出：stdout 单行 JSON，按 app(workbuddy-intl / workbuddy) 和 sessions.user_id 分账号给出：
  - 今日免费已省（credit=0 步骤的 original_credit 合计）、实付与任务轮次
  - 每个当前限免模型的当前额度窗口（官方 percent / reset_at、窗口原价用量、按本窗口比例估的剩余积分）
  - 历史硬触顶（businessCode=6004 / HTTP 429）样本中位数与区间
  - 今日最近任务明细（用于卡片展开）
"""
from __future__ import annotations

import argparse
import bisect
import datetime as dt
import hashlib
import json
import os
import re
import sqlite3
import sys
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

TZ_CN = dt.timezone(dt.timedelta(hours=8))
RESET_RE = re.compile(r"reset at (\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})\s*UTC\+8")
SKIP_FREE_IDS = {"quick-answer"}
PARSER_VERSION = "1"

APPS = (
    ("workbuddy-intl", "AI", "WorkBuddy AI"),
    ("workbuddy", "CN", "WorkBuddy 国内版"),
)


def parse_iso(s) -> int | None:
    if not s:
        return None
    try:
        return int(dt.datetime.fromisoformat(str(s)).timestamp())
    except Exception:
        return None


def norm_family(mid: str) -> tuple[str, int]:
    mid = (mid or "").strip()
    if mid.endswith("-paid") and len(mid) > 5:
        return mid[:-5], 1
    return mid, 0


def init_db(conn: sqlite3.Connection) -> None:
    conn.executescript(
        """
        PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
        CREATE TABLE IF NOT EXISTS file_offsets (path TEXT PRIMARY KEY, offset INTEGER);
        CREATE TABLE IF NOT EXISTS events (
            app TEXT NOT NULL, event_id TEXT NOT NULL, session_id TEXT, uid TEXT,
            family TEXT, paid_var INTEGER, ts INTEGER NOT NULL, day TEXT NOT NULL,
            turn_id TEXT, orig_credit REAL, paid_credit REAL DEFAULT 0, tokens INTEGER DEFAULT 0,
            pct REAL, reset_at INTEGER DEFAULT 0, is_official INTEGER DEFAULT 1,
            PRIMARY KEY (app, event_id)
        );
        CREATE INDEX IF NOT EXISTS idx_wbf_day ON events(app, uid, day);
        CREATE INDEX IF NOT EXISTS idx_wbf_win ON events(app, uid, family, reset_at, ts);
        CREATE TABLE IF NOT EXISTS limit_hits (
            app TEXT NOT NULL, hit_id TEXT NOT NULL, session_id TEXT, uid TEXT,
            ts INTEGER NOT NULL, turn_id TEXT, req_model_id TEXT, served_model TEXT,
            reset_ts INTEGER, PRIMARY KEY (app, hit_id)
        );
        """
    )
    conn.commit()
    row = conn.execute("SELECT value FROM meta WHERE key='parser_version'").fetchone()
    if not row or row[0] != PARSER_VERSION:
        conn.executescript("DELETE FROM events; DELETE FROM limit_hits; DELETE FROM file_offsets;")
        conn.execute("INSERT OR REPLACE INTO meta(key,value) VALUES ('parser_version', ?)", (PARSER_VERSION,))
        conn.commit()


def current_uid(home: Path) -> str:
    p = home / "local_storage" / "wb_entry_a07dfdfabc3c310f15bf1144c592c5d1.info"
    try:
        arr = json.loads(p.read_text(encoding="utf-8"))
        key = str(arr[0].get("key") or "")
        if "|" in key:
            return key.split("|")[0]
    except Exception:
        pass
    try:
        for child in home.iterdir():
            if child.is_dir() and child.name.startswith("user-") and child.name.endswith("-personal"):
                return child.name[len("user") + 1 : -len("-personal")]
    except OSError:
        pass
    return ""


def free_config_from_entry(data: dict, now_s: int) -> dict:
    models = data.get("models") or []
    promos = data.get("modelPromotions") or []
    primary_ids = {m.get("id") for m in models if m.get("id")}
    model_names = {m["id"]: (m.get("name") or m["id"]) for m in models if m.get("id")}
    model_rates = {m["id"]: (m.get("credits") or "") for m in models if m.get("id")}

    free_promo: dict[str, dict] = {}
    promo_zero_governed = set()
    for p in promos:
        if p.get("enabled") is False:
            continue
        disc = p.get("discount") or {}
        factor = disc.get("factor")
        dc = str(disc.get("discountedCredits") or "").strip().lower()
        if not (factor == 0 or dc in ("0x", "x0.00", "0.00x", "0")):
            continue
        promo_zero_governed.update(p.get("modelIds") or [])
        sched = p.get("schedule") or {}
        vf, vu = parse_iso(sched.get("validFrom")), parse_iso(sched.get("validUntil"))
        if (vf is not None and now_s < vf) or (vu is not None and now_s >= vu):
            continue
        badge = (p.get("badge") or {}).get("label") or "限时免费"
        hover = (p.get("hover") or {}).get("textZh") or ""
        for mid in (p.get("modelIds") or []):
            if mid not in primary_ids or mid in SKIP_FREE_IDS:
                continue
            old_vu = (free_promo.get(mid) or {}).get("until_ts") or 0
            new_vu = vu or 0
            if mid not in free_promo or (new_vu and (not old_vu or new_vu < old_vu)):
                free_promo[mid] = {"badge": badge, "hover": hover, "until_ts": vu}

    for m in models:
        mid = m.get("id")
        # 有 0 折促销排期的模型由 validFrom/validUntil 管着，过期后不能因旧缓存 models 里的 x0.00 复活
        if not mid or mid in SKIP_FREE_IDS or mid in promo_zero_governed:
            continue
        cr = str(m.get("credits") or "").lower().replace("credits", "").strip()
        if cr in ("x0.00", "0.00x", "0x", "0") and mid not in free_promo:
            free_promo[mid] = {"badge": "免费 (0x)", "hover": "当前配置费率 x0.00", "until_ts": None}

    out = {}
    for mid, pr in free_promo.items():
        name = model_names.get(mid) or mid
        paid_rate = None
        for cand in models:
            cid = str(cand.get("id") or "")
            if cid != mid and (cid == mid + "-paid" or (cand.get("name") == name and str(cand.get("credits")) != "x0.00" and cand.get("credits"))):
                if cid.endswith("-paid") or paid_rate is None:
                    paid_rate = cand.get("credits")
        out[mid] = {
            "id": mid, "name": name, "rate": model_rates.get(mid) or "x0.00",
            "badge": pr["badge"], "hover": pr["hover"], "until_ts": pr["until_ts"],
            "paid_fallback_rate": paid_rate,
        }
    return {"free": out, "official_ids": primary_ids, "names": model_names, "rates": model_rates}


def load_configs(home: Path, now_s: int) -> dict:
    ls = home / "local_storage"
    cur_uid = current_uid(home)
    by_entry_uid: dict[str, dict] = {}
    files = [ls / "wb_entry_d43e96994f944cfb77961c2ea7d04605.info", ls / "entry_d43e96994f944cfb77961c2ea7d04605.info"]
    files = sorted([p for p in files if p.exists()], key=lambda p: p.stat().st_mtime, reverse=True)
    for p in files:
        try:
            arr = json.loads(p.read_text(encoding="utf-8"))
        except Exception:
            continue
        for ent in arr:
            uid = ent.get("userId")
            if uid and uid not in by_entry_uid:
                by_entry_uid[uid] = free_config_from_entry(ent.get("data") or {}, now_s)
    fallback = by_entry_uid.get(cur_uid) or next(iter(by_entry_uid.values()), {"free": {}, "official_ids": set(), "names": {}, "rates": {}})
    all_uids = set(by_entry_uid.keys()) | ({cur_uid} if cur_uid else set())
    per_uid = {u: by_entry_uid.get(u, fallback) for u in all_uids}
    return {"current_uid": cur_uid, "per_uid": per_uid, "fallback": fallback}


def _find_limit_error(obj, depth=0):
    if depth > 5:
        return None
    if isinstance(obj, dict):
        err = obj.get("error")
        if isinstance(err, dict) and (err.get("code") == 6004 or "usage exceeds frequency limit" in str(err.get("message") or "")):
            return str(err.get("message") or "")
        bc = obj.get("businessCode")
        bc_code = obj.get("code") if isinstance(obj.get("code"), int) else None
        if bc == 6004 or bc_code == 6004:
            inner = err.get("message") if isinstance(err, dict) else ""
            return str(obj.get("message") or inner or "")
        for v in obj.values():
            if isinstance(v, (dict, list)):
                r = _find_limit_error(v, depth + 1)
                if r is not None:
                    return r
    elif isinstance(obj, list):
        for v in obj[:10]:
            if isinstance(v, (dict, list)):
                r = _find_limit_error(v, depth + 1)
                if r is not None:
                    return r
    return None


def parse_line(line: bytes, official_ids: set, sid_uid: dict) -> tuple[tuple | None, tuple | None, str, str]:
    has_usage = b'"rawUsage"' in line
    has_limit = b'"6004"' in line or b'"businessCode":6004' in line or b'"businessCode": 6004' in line or b'frequency limit' in line
    if not has_usage and not has_limit:
        return None, None, "", ""
    try:
        d = json.loads(line.decode("utf-8", errors="replace"))
    except Exception:
        return None, None, "", ""
    tms = d.get("timestamp") or 0
    if not isinstance(tms, (int, float)) or tms < 1_600_000_000_000:
        return None, None, "", ""
    sid = str(d.get("sessionId") or "")
    uid = sid_uid.get(sid, "")
    eid = str(d.get("id") or hashlib.sha1(line[:256]).hexdigest())
    pd = d.get("providerData") if isinstance(d.get("providerData"), dict) else {}
    msg_pd = (d.get("message") or {}).get("providerData") if isinstance(d.get("message"), dict) else None
    turn_id = str(pd.get("conversationRequestId") or (msg_pd.get("conversationRequestId") if isinstance(msg_pd, dict) else "") or "")
    req_mid = str(pd.get("requestModelId") or pd.get("model") or "")
    model_name = str(pd.get("requestModelName") or pd.get("model") or req_mid or "")
    served = str(pd.get("model") or req_mid)

    hit = None
    if has_limit:
        msg = _find_limit_error(d)
        if msg is not None:
            reset_ts = None
            m = RESET_RE.search(msg)
            if m:
                try:
                    reset_ts = int(dt.datetime.strptime(m.group(1), "%Y-%m-%d %H:%M:%S").replace(tzinfo=TZ_CN).timestamp())
                except Exception:
                    pass
            hit = (eid, sid, uid, int(tms), turn_id, req_mid, served, reset_ts)

    ev = None
    if has_usage:
        ru = pd.get("rawUsage")
        if isinstance(ru, dict) and ("credit" in ru or "original_credit" in ru or "quota" in ru or "credits" in ru):
            q = ru.get("quota") if isinstance(ru.get("quota"), dict) else {}
            qm = q.get("model") if isinstance(q.get("model"), str) else ""
            if qm and ("·" in qm or " " in qm):
                qm = ""
            cr = ru.get("credit")
            if not isinstance(cr, (int, float)):
                cr = ru.get("credits") if isinstance(ru.get("credits"), (int, float)) else 0
            ocr = ru.get("original_credit")
            if not isinstance(ocr, (int, float)):
                ocr = ru.get("originalCredit") if isinstance(ru.get("originalCredit"), (int, float)) else None
            pct = q.get("percent") if isinstance(q.get("percent"), (int, float)) else None
            try:
                reset_at = int(q.get("reset_at") or 0)
            except Exception:
                reset_at = 0
            fam, paid_var = norm_family(qm or req_mid or served)
            if not fam:
                fam, paid_var = norm_family(req_mid or served)
            is_off = 1
            if "custom-local:" in req_mid or req_mid.startswith("group/") or "·" in model_name:
                is_off = 0
            elif not qm and official_ids and req_mid and req_mid not in official_ids:
                is_off = 0
            day = dt.datetime.fromtimestamp(tms / 1000).strftime("%Y-%m-%d")
            toks = int(ru.get("prompt_tokens") or 0) + int(ru.get("completion_tokens") or 0)
            ev = (
                fam, paid_var, int(tms), day, turn_id or f"{sid}:{day}",
                float(ocr) if ocr is not None else None, float(cr or 0), toks,
                float(pct) if pct is not None else None, reset_at, is_off, req_mid,
            )
    return ev, hit, eid, sid


def scan_file(args):
    path_str, app, offset, official_ids, sid_uid = args
    p = Path(path_str)
    try:
        size = p.stat().st_size
    except OSError:
        return path_str, offset, [], []
    if offset > size:
        offset = 0
    if offset == size:
        return path_str, offset, [], []
    evs, hits = [], []
    try:
        with open(p, "rb") as fh:
            fh.seek(offset)
            chunk = fh.read()
        last_nl = chunk.rfind(b"\n")
        if last_nl < 0:
            return path_str, offset, [], []
        complete = chunk[: last_nl + 1]
        new_offset = offset + last_nl + 1
        for line in complete.split(b"\n")[:-1]:
            if not line:
                continue
            ev, hit, eid, sid = parse_line(line, official_ids, sid_uid)
            if ev is not None:
                evs.append((
                    app, eid, sid, sid_uid.get(sid, ""), ev[0], ev[1], ev[2], ev[3],
                    ev[4], ev[5], ev[6], ev[7], ev[8], ev[9], ev[10],
                ))
            if hit is not None:
                hits.append((
                    app, hit[0], hit[1], sid_uid.get(hit[1], ""), hit[3], hit[4], hit[5], hit[6], hit[7],
                ))
    except OSError:
        return path_str, offset, [], []
    return path_str, new_offset, evs, hits


def read_sessions_db(home: Path) -> dict:
    """session_id -> (user_id, title)，只读打开。"""
    db = home / "workbuddy.db"
    out = {}
    if not db.exists():
        return out
    try:
        con = sqlite3.connect(f"file:{str(db).replace(chr(92), '/')}?mode=ro", uri=True, timeout=3)
        for sid, uid, title in con.execute("SELECT id, COALESCE(user_id,''), COALESCE(custom_title, title, '') FROM sessions"):
            if sid:
                out[str(sid)] = (str(uid or ""), str(title or ""))
        con.close()
    except Exception:
        pass
    return out


def backfill_windows(conn: sqlite3.Connection, app: str, cur_uid: str) -> None:
    # 先补 uid 尚未识别（会话刚建、DB 稍晚落库）的历史事件，避免跨账号串账
    unknown_sids = [r[0] for r in conn.execute("SELECT DISTINCT session_id FROM events WHERE app=? AND uid='' AND session_id!=''", (app,)).fetchall()]
    if unknown_sids:
        sess = read_sessions_db_cached(home_for_app(app))
        for sid in unknown_sids:
            u = (sess.get(sid) or (cur_uid, ""))[0] or cur_uid
            conn.execute("UPDATE events SET uid=? WHERE app=? AND session_id=? AND uid=''", (u, app, sid))
            conn.execute("UPDATE limit_hits SET uid=? WHERE app=? AND session_id=? AND uid=''", (u, app, sid))
    # 再补没有 quota(reset_at=0) 的步骤到同账号同模型族的时间窗口内
    uids = [r[0] for r in conn.execute("SELECT DISTINCT uid FROM events WHERE app=? AND reset_at=0 AND is_official=1", (app,)).fetchall()]
    for uid in uids:
        fams = [r[0] for r in conn.execute("SELECT DISTINCT family FROM events WHERE app=? AND uid=? AND reset_at=0 AND is_official=1", (app, uid)).fetchall()]
        for fam in fams:
            winfo = conn.execute(
                "SELECT reset_at, MIN(ts) FROM events WHERE app=? AND uid=? AND family=? AND reset_at>0 GROUP BY reset_at ORDER BY reset_at",
                (app, uid, fam),
            ).fetchall()
            if not winfo:
                continue
            wins = [w[0] for w in winfo]
            spans = sorted((w - mts / 1000.0) for w, mts in winfo if mts)
            typ_span = spans[len(spans) // 2] if spans else 86400
            max_span = max(typ_span * 1.1, 3600)
            null_ts = [r[0] for r in conn.execute(
                "SELECT DISTINCT ts FROM events WHERE app=? AND uid=? AND family=? AND reset_at=0", (app, uid, fam)
            ).fetchall()]
            updates = []
            for tms in null_ts:
                t_sec = tms / 1000.0
                idx = bisect.bisect_left(wins, t_sec - 120)
                if idx < len(wins) and (wins[idx] - t_sec) <= max_span:
                    updates.append((wins[idx], app, uid, fam, tms))
            if updates:
                conn.executemany("UPDATE events SET reset_at=? WHERE app=? AND uid=? AND family=? AND ts=?", updates)
    conn.commit()


_HOME_MAP = {}


def home_for_app(app: str) -> Path:
    return _HOME_MAP[app]


def read_sessions_db_cached(home: Path) -> dict:
    key = str(home)
    cache = read_sessions_db_cached._cache
    mt = 0.0
    db = home / "workbuddy.db"
    try:
        mt = db.stat().st_mtime
    except OSError:
        pass
    ent = cache.get(key)
    if ent and ent[0] == mt:
        return ent[1]
    val = read_sessions_db(home)
    cache[key] = (mt, val)
    return val


read_sessions_db_cached._cache = {}


def fmt_hm(ms: int) -> str:
    return dt.datetime.fromtimestamp(ms / 1000).strftime("%H:%M")


def human_delta(ms: int) -> str:
    sec = max(0, int(ms // 1000))
    d, sec = divmod(sec, 86400)
    h, sec = divmod(sec, 3600)
    m = sec // 60
    if d > 0:
        return f"{d}天{h}小时"
    if h > 0:
        return f"{h}小时{m}分"
    return f"{m}分钟"


def win_label(reset_at: int, first_ts: int) -> str:
    """窗口时长（实测：官方 reset_at − 该窗口首次调用），写成「5小时额度 / 24小时额度」。"""
    span_h = max(0.0, (reset_at - first_ts / 1000.0) / 3600.0)
    span_r = round(span_h * 2) / 2
    if span_r >= 1:
        num = int(span_r) if span_r == int(span_r) else span_r
        return f"{num}小时额度"
    if span_r > 0:
        return f"{span_r}小时额度"
    return "限免额度"


def reset_pill_text(rw: int, today: str) -> str:
    """重置药丸：当天只写 HH:MM 重置，其余写 MM-DD HH:MM 重置（照 Antigravity/ChatGPT 的写法）。"""
    rdt = dt.datetime.fromtimestamp(rw)
    if rdt.strftime("%Y-%m-%d") == today:
        return rdt.strftime("%H:%M") + " 重置"
    return rdt.strftime("%m-%d %H:%M") + " 重置"


def build_for_uid(conn: sqlite3.Connection, app: str, uid: str, fcfg: dict, sess_titles: dict, now_ms: int, now_s: int, today: str, recent_free: set) -> dict:
    free_ids = set(fcfg["free"].keys())
    cand_free = free_ids | recent_free
    names = fcfg["names"]

    # 今日按 family 汇总免费与实付
    f_rows = conn.execute(
        """SELECT family, COUNT(*), COUNT(DISTINCT turn_id),
                  SUM(CASE WHEN paid_credit=0 THEN COALESCE(orig_credit,0) ELSE 0 END),
                  SUM(paid_credit), SUM(CASE WHEN paid_credit=0 AND orig_credit IS NOT NULL THEN 1 ELSE 0 END)
           FROM events WHERE app=? AND uid=? AND day=? AND is_official=1
           GROUP BY family""",
        (app, uid, today),
    ).fetchall()
    fam_map = {r[0]: r for r in f_rows}

    # 今日免费调用按 family 汇总（只算 credit=0 的免费步；含今日累计、窗口数）
    model_today = {}
    for f, cnt, turns, ocr_n, fo, win_cnt in conn.execute(
        """SELECT family, COUNT(*), COUNT(DISTINCT turn_id),
                  SUM(CASE WHEN orig_credit IS NOT NULL THEN 1 ELSE 0 END),
                  COALESCE(SUM(orig_credit),0),
                  COUNT(DISTINCT CASE WHEN reset_at>0 THEN reset_at END)
           FROM events WHERE app=? AND uid=? AND day=? AND paid_credit=0 AND is_official=1 AND paid_var=0
           GROUP BY family""",
        (app, uid, today),
    ).fetchall():
        model_today[f] = {"steps": cnt, "turns": turns or 0, "ocr_n": ocr_n or 0, "orig": float(fo or 0), "windows": win_cnt or 0}

    free_fams_today = {f for f in cand_free if f not in SKIP_FREE_IDS}
    free_turns = set()
    if free_fams_today:
        ph = ",".join("?" for _ in free_fams_today)
        free_turns = {r[0] for r in conn.execute(
            f"SELECT DISTINCT turn_id FROM events WHERE app=? AND uid=? AND day=? AND paid_credit=0 AND family IN ({ph})",
            (app, uid, today) + tuple(free_fams_today),
        ).fetchall()}

    today_orig = 0.0
    today_free_steps = 0
    today_ocr_steps = 0
    today_paid_free = 0.0
    today_paid_other = 0.0
    for f, cnt, turns, fo, paid, ocr_n in f_rows:
        if f in free_fams_today:
            mt = model_today.get(f) or {"steps": 0, "turns": 0, "ocr_n": 0, "orig": 0.0, "windows": 0}
            today_orig += mt["orig"]
            today_ocr_steps += mt["ocr_n"]
            today_free_steps += mt["steps"]
            today_paid_free += paid or 0
        else:
            today_paid_other += paid or 0

    hist_pct_fams = {r[0] for r in conn.execute(
        "SELECT DISTINCT family FROM events WHERE app=? AND uid=? AND is_official=1 AND pct IS NOT NULL",
        (app, uid),
    ).fetchall()}

    # 最近 48 小时硬触顶，按 (family, window reset_at) 取最早一次
    raw_hits = conn.execute(
        "SELECT ts, session_id, turn_id, req_model_id, served_model, reset_ts FROM limit_hits WHERE app=? AND uid=? ORDER BY ts ASC",
        (app, uid),
    ).fetchall()
    grouped = {}
    for h in raw_hits:
        hts, hsid, hturn, hreq, hserved, hreset = h
        gk = (hsid, hturn or (hreset and f"r{hreset}") or f"t{hts // 5000}")
        if gk not in grouped:
            grouped[gk] = [hts, hsid, hturn, hreq, hserved, hreset]
        else:
            g = grouped[gk]
            if not g[5] and hreset:
                g[5] = hreset
            if (not g[3]) and hreq:
                g[3] = hreq
            if (not g[4]) and hserved:
                g[4] = hserved
    seen_w = set()
    samples_by_fam = defaultdict(list)
    hits_by_win = defaultdict(list)
    for hts, hsid, hturn, hreq, hserved, hreset in sorted(grouped.values(), key=lambda x: x[0]):
        wrow = conn.execute(
            "SELECT family, reset_at FROM events WHERE app=? AND uid=? AND reset_at BETWEEN ? AND ? AND reset_at>0 GROUP BY family, reset_at ORDER BY ABS(reset_at-?) LIMIT 1",
            (app, uid, (hreset or 0) - 15, (hreset or 0) + 15, hreset or 0),
        ).fetchone() if hreset else None
        if wrow:
            hfam, wreset = wrow[0], wrow[1]
        else:
            base_h = hreq or hserved or ""
            hfam = ""
            if base_h and not base_h.startswith("custom-local:") and "·" not in base_h:
                hfam, _ = norm_family(base_h)
            if not hfam:
                le = conn.execute(
                    "SELECT family FROM events WHERE app=? AND uid=? AND session_id=? AND ts<=? ORDER BY ts DESC LIMIT 1",
                    (app, uid, hsid, hts),
                ).fetchone()
                hfam = le[0] if le else ""
            if not hfam:
                continue
            wr2 = conn.execute(
                "SELECT reset_at FROM events WHERE app=? AND uid=? AND family=? AND ts<=? AND reset_at*1000>=? GROUP BY reset_at ORDER BY MAX(ts) DESC LIMIT 1",
                (app, uid, hfam, hts, hts),
            ).fetchone()
            wreset = wr2[0] if wr2 else (hreset or 0)
        if (hfam, wreset) in seen_w:
            continue
        seen_w.add((hfam, wreset))
        cum = conn.execute(
            """SELECT SUM(COALESCE(orig_credit,0)), SUM(CASE WHEN orig_credit IS NOT NULL THEN 1 ELSE 0 END), COUNT(DISTINCT turn_id)
               FROM events WHERE app=? AND uid=? AND family=? AND reset_at=? AND paid_credit=0 AND ts<=?""",
            (app, uid, hfam, wreset, hts),
        ).fetchone()
        samp = {"orig": round(cum[0] or 0, 2), "ocr_n": cum[1] or 0, "turns": cum[2] or 0, "hit_ts": hts, "reset_ts": wreset}
        hits_by_win[(hfam, wreset)].append(samp)
        if samp["ocr_n"] > 0 and samp["orig"] > 0:
            samples_by_fam[hfam].append(samp["orig"])

    lim_stats = {}
    for fam, vals in samples_by_fam.items():
        vals = sorted(vals)
        n = len(vals)
        med = vals[n // 2] if n % 2 else round((vals[n // 2 - 1] + vals[n // 2]) / 2, 2)
        lim_stats[fam] = {"n": n, "median": round(med, 2), "min": vals[0], "max": vals[-1]}

    hit_today_by_fam = defaultdict(int)
    hit_by_day = defaultdict(int)
    hit_by_day_fam = defaultdict(int)
    for (hf, _wr), lst in hits_by_win.items():
        for x in lst:
            hd = dt.datetime.fromtimestamp(x["hit_ts"] / 1000).strftime("%Y-%m-%d")
            hit_by_day[hd] += 1
            hit_by_day_fam[(hd, hf)] += 1
            if hd == today:
                hit_today_by_fam[hf] += 1

    # 当前活跃窗口（reset_at > now_s，取该 family 下 reset_at 最大者）
    best_win = {}
    for wr in conn.execute(
        """SELECT family, reset_at, MIN(ts), MAX(ts),
                  SUM(CASE WHEN paid_credit=0 THEN 1 ELSE 0 END),
                  COUNT(DISTINCT CASE WHEN paid_credit=0 THEN turn_id END),
                  SUM(CASE WHEN paid_credit=0 THEN COALESCE(orig_credit,0) ELSE 0 END),
                  SUM(paid_credit), MAX(pct), SUM(CASE WHEN paid_credit=0 AND orig_credit IS NOT NULL THEN 1 ELSE 0 END),
                  SUM(CASE WHEN paid_credit=0 THEN tokens ELSE 0 END)
           FROM events WHERE app=? AND uid=? AND is_official=1 AND reset_at>? AND family!=''
           GROUP BY family, reset_at""",
        (app, uid, now_s),
    ).fetchall():
        if wr[0] not in best_win or wr[1] > best_win[wr[0]][1]:
            best_win[wr[0]] = wr

    # 窗口内首次官方已用达到 99% 的时刻（真实扣光时刻；未扣光返回 None，不编破折号）
    def depleted_full_ts(cid_: str, rw_: int):
        r_ = conn.execute(
            "SELECT MIN(ts) FROM events WHERE app=? AND uid=? AND family=? AND reset_at=? AND paid_credit=0 AND pct>=99",
            (app, uid, cid_, rw_),
        ).fetchone()
        if r_ and r_[0]:
            return dt.datetime.fromtimestamp(r_[0] / 1000).strftime("%Y-%m-%d %H:%M")
        return None

    # 卡片候选模型：当前免费 ∪ 近期有免费窗口且在官方名单内的模型
    card_ids = set(free_ids)
    for fam in recent_free:
        if fam in names and fam not in SKIP_FREE_IDS:
            card_ids.add(fam)
    cards = []
    for cid in card_ids:
        fc = fcfg["free"].get(cid)
        mname = (fc["name"] if fc else names.get(cid)) or cid
        w = best_win.get(cid)
        win = None
        if w:
            _, rw, min_ts, max_ts, fsteps, fturns, forig, wpaid, max_pct, ocr_n, wtoks = w
            lp = conn.execute(
                "SELECT pct FROM events WHERE app=? AND uid=? AND family=? AND reset_at=? AND pct IS NOT NULL ORDER BY ts DESC LIMIT 1",
                (app, uid, cid, rw),
            ).fetchone()
            pct = float(lp[0]) if lp and lp[0] is not None else float(max_pct or 0)
            pct_r = round(pct)
            rem_pct = max(0, 100 - pct_r)
            hit_list = hits_by_win.get((cid, rw), [])
            is_hit = bool(hit_list)
            orig_v = round(forig or 0, 2)
            has_ocr = (ocr_n or 0) > 0
            est_rem = None
            est_total = None
            est_basis = "unknown"
            # 分母统一按用户指定公式 C = A ➗ B%（A=窗口已用原价积分，B=后台官方整数占比 pct_r），不默认取中位数
            if (is_hit or pct_r >= 99) and has_ocr:
                est_total = orig_v
                est_rem = 0.0
                est_basis = "hit_actual"
            elif pct_r >= 1 and orig_v > 0 and has_ocr:
                est_total = round(orig_v * 100.0 / pct_r, 2)
                est_rem = round(max(0.0, est_total - orig_v), 1)
                est_basis = "ratio"
            span_h = max(0.0, (rw - min_ts / 1000.0) / 3600.0)
            span_r = round(span_h * 2) / 2
            rdt = dt.datetime.fromtimestamp(rw)
            sdt = dt.datetime.fromtimestamp(min_ts / 1000)
            win = {
                "pct": pct_r, "remain_pct": rem_pct, "reset_ts": rw,
                "reset_hm": rdt.strftime("%H:%M"),
                "reset_pill": reset_pill_text(rw, today),
                "reset_full": rdt.strftime("%m-%d %H:%M"),
                "reset_iso": rdt.strftime("%Y-%m-%d %H:%M"),
                "start_full": sdt.strftime("%Y-%m-%d %H:%M"),
                "depleted_full": depleted_full_ts(cid, rw),
                "start_text": sdt.strftime("%m-%d %H:%M"),
                "remain_ms": max(0, rw * 1000 - now_ms),
                "remain_text": human_delta(rw * 1000 - now_ms),
                "orig": orig_v, "used": (orig_v if has_ocr else None), "ocr_ok": has_ocr,
                "est_total": est_total, "est_rem": est_rem, "total": est_total, "est_basis": est_basis,
                "window_hours": span_r, "window_hours_label": win_label(rw, min_ts),
                "turns": fturns or 0, "steps": fsteps or 0, "tokens": int(wtoks or 0),
                "paid": round(wpaid or 0, 2),
                "is_hit": is_hit, "is_near": (not is_hit) and pct_r >= 99,
            }
        mt = model_today.get(cid) or {"steps": 0, "turns": 0, "ocr_n": 0, "orig": 0.0, "windows": 0}
        vu = fc.get("until_ts") if fc else None
        cards.append({
            "id": cid, "name": mname, "is_free_now": cid in free_ids,
            "until_ts": vu,
            "until_text": dt.datetime.fromtimestamp(vu).strftime("%Y-%m-%d %H:%M") if vu else "",
            "until_short": dt.datetime.fromtimestamp(vu).strftime("%m-%d") if vu else "",
            "hover": (fc.get("hover") or "") if fc else "",
            "limit": lim_stats.get(cid),
            "win": win,
            "today_orig": round(mt["orig"], 2),
            "today_orig_ok": (mt["steps"] == 0 or mt["ocr_n"] > 0),
            "today_turns": mt["turns"], "today_steps": mt["steps"], "today_windows": mt["windows"],
            "today_limit_hits": hit_today_by_fam.get(cid, 0),
        })

    # 排序：活跃窗口在前（窗口剩余少的排前，方便督促），其余按免费截止日近的在前
    cards.sort(key=lambda c: (0 if c["win"] else 1, c["win"]["remain_pct"] if c["win"] else (c["until_ts"] or 9e12), -(c["win"]["pct"] if c["win"] else 0)))

    # 每个限免模型的历史额度窗口（按 reset_at 分）：当前窗口 → 卡片行；过去窗口 → 「查看明细」的「已过期」页签
    for c in cards:
        cid = c["id"]
        all_wins = []
        for rw, first_ts, last_ts, worig, wmaxpct, wocr_n, wturns, wsteps in conn.execute(
            """SELECT reset_at, MIN(ts), MAX(ts),
                      SUM(CASE WHEN paid_credit=0 THEN COALESCE(orig_credit,0) ELSE 0 END),
                      MAX(pct),
                      SUM(CASE WHEN paid_credit=0 AND orig_credit IS NOT NULL THEN 1 ELSE 0 END),
                      COUNT(DISTINCT CASE WHEN paid_credit=0 THEN turn_id END),
                      SUM(CASE WHEN paid_credit=0 THEN 1 ELSE 0 END)
               FROM events WHERE app=? AND uid=? AND family=? AND is_official=1 AND reset_at>0
               GROUP BY reset_at ORDER BY MIN(ts)""",
            (app, uid, cid),
        ).fetchall():
            sdt = dt.datetime.fromtimestamp(first_ts / 1000)
            rdt = dt.datetime.fromtimestamp(rw)
            has_ocr = (wocr_n or 0) > 0
            orig_v = round(worig or 0, 2)
            max_pct = round(wmaxpct or 0)
            is_hit = (cid, rw) in hits_by_win
            if is_hit or max_pct >= 99:
                est_total = orig_v if has_ocr else None
            elif max_pct >= 3 and orig_v > 0:
                est_total = round(orig_v * 100.0 / max_pct, 1)
            else:
                est_total = None
            if rdt.strftime("%Y-%m-%d") == sdt.strftime("%Y-%m-%d"):
                span_txt = f"{sdt.strftime('%H:%M')}–{rdt.strftime('%H:%M')}"
            else:
                span_txt = f"{sdt.strftime('%H:%M')}–次日{rdt.strftime('%H:%M')}"
            all_wins.append({
                "reset_ts": rw, "reset_hm": rdt.strftime("%H:%M"),
                "reset_pill": reset_pill_text(rw, today),
                "reset_full": rdt.strftime("%m-%d %H:%M"),
                "reset_iso": rdt.strftime("%Y-%m-%d %H:%M"),
                "start_full": sdt.strftime("%Y-%m-%d %H:%M"),
                "depleted_full": depleted_full_ts(cid, rw),
                "start_text": sdt.strftime("%m-%d %H:%M"), "end_text": rdt.strftime("%m-%d %H:%M"),
                "span": span_txt, "day": sdt.strftime("%Y-%m-%d"),
                "orig": orig_v, "orig_ok": has_ocr, "used": (orig_v if has_ocr else None),
                "total": est_total, "est_total": est_total, "max_pct": max_pct,
                "window_hours_label": win_label(rw, first_ts),
                "hit": is_hit, "turns": wturns or 0, "steps": wsteps or 0,
                "is_current": bool(rw > now_s),
            })
        c["today_window_list"] = [w for w in all_wins if w["day"] == today]
        # 已过期：所有已结束的窗口，最新结束的排最上
        c["past_windows"] = sorted([w for w in all_wins if not w["is_current"]], key=lambda w: -w["reset_ts"])
        # 累计已省（全部窗口，含当前窗口已用）与已统计天数
        c["all_windows"] = all_wins

    # 每日历史（账本全量，按账号 uid 隔离）：每天每个限免模型的已省原价积分 / 任务数 / 窗口数 / 触顶数
    hist_fams = (set(samples_by_fam.keys()) | free_ids | hist_pct_fams) - SKIP_FREE_IDS
    day_models = defaultdict(list)
    if hist_fams:
        ph = ",".join("?" for _ in hist_fams)
        for day, fam, cnt, turns, ocr_n, orig, wins in conn.execute(
            f"""SELECT day, family, COUNT(*), COUNT(DISTINCT turn_id),
                       SUM(CASE WHEN orig_credit IS NOT NULL THEN 1 ELSE 0 END),
                       COALESCE(SUM(orig_credit),0),
                       COUNT(DISTINCT CASE WHEN reset_at>0 THEN reset_at END)
                FROM events WHERE app=? AND uid=? AND paid_credit=0 AND is_official=1 AND paid_var=0 AND family IN ({ph})
                GROUP BY day, family ORDER BY day DESC""",
            (app, uid) + tuple(hist_fams),
        ).fetchall():
            day_models[day].append({
                "id": fam, "name": names.get(fam) or fam,
                "orig": round(orig or 0, 2), "orig_ok": (ocr_n or 0) > 0,
                "steps": cnt, "turns": turns or 0, "windows": wins or 0,
                "limit_hits": hit_by_day_fam.get((day, fam), 0),
            })
        day_turn_sets = defaultdict(set)
        for d, fam, tid in conn.execute(
            f"SELECT DISTINCT day, family, turn_id FROM events WHERE app=? AND uid=? AND paid_credit=0 AND is_official=1 AND paid_var=0 AND family IN ({ph})",
            (app, uid) + tuple(hist_fams),
        ).fetchall():
            day_turn_sets[d].add(tid)
    else:
        day_turn_sets = defaultdict(set)
    paid_all = {d: float(p or 0) for d, p in conn.execute(
        "SELECT day, COALESCE(SUM(paid_credit),0) FROM events WHERE app=? AND uid=? AND is_official=1 GROUP BY day",
        (app, uid),
    ).fetchall()}
    paid_by_day_fam = defaultdict(float)
    for d, fam, p in conn.execute(
        "SELECT day, family, COALESCE(SUM(paid_credit),0) FROM events WHERE app=? AND uid=? AND is_official=1 GROUP BY day, family",
        (app, uid),
    ).fetchall():
        paid_by_day_fam[(d, fam)] = float(p or 0)

    history = []
    total_orig = 0.0
    total_turns = 0
    days_with_use = 0
    all_days = sorted(set(day_models.keys()) | set(hit_by_day.keys()) | {d for d, v in paid_all.items() if v > 0}, reverse=True)
    for day in all_days[:120]:
        mods = sorted(day_models.get(day, []), key=lambda x: (-x["orig"], x["name"]))
        hits_n = hit_by_day.get(day, 0)
        paid_free = sum(paid_by_day_fam.get((day, f), 0.0) for f in hist_fams)
        paid_other_d = round(max(0.0, paid_all.get(day, 0.0) - paid_free), 2)
        if not mods and hits_n == 0 and paid_other_d <= 0:
            continue
        day_orig = round(sum(m["orig"] for m in mods), 2)
        turns = len(day_turn_sets.get(day, set()))
        if mods:
            total_orig += day_orig
            days_with_use += 1
        total_turns += turns
        history.append({
            "day": day, "orig": day_orig,
            "orig_ok": (not mods) or any(m["orig_ok"] for m in mods) or any(m["steps"] == 0 for m in mods),
            "turns": turns, "free_steps": sum(m["steps"] for m in mods),
            "paid_other": paid_other_d, "limit_hits": hits_n, "models": mods,
        })
    days_used = [h["day"] for h in history if h["models"]]
    history_summary = {
        "total_orig": round(total_orig, 2), "total_turns": total_turns,
        "days_counted": days_with_use, "days_span": len(history),
        "first_day": min(days_used) if days_used else "",
        "last_day": max(days_used) if days_used else "",
        "truncated": len(all_days) > 120,
    }

    # 昨日汇总 + 各模型昨日用量 + 下个窗口可用估算（实测触顶中位优先，其次本窗口比例估算）
    yday = (dt.date.fromisoformat(today) - dt.timedelta(days=1)).isoformat()
    yday_models = day_models.get(yday, [])
    for c in cards:
        ym = next((x for x in yday_models if x["id"] == c["id"]), None)
        c["yesterday_orig"] = round(ym["orig"], 2) if ym else 0.0
        c["yesterday_orig_ok"] = bool(ym["orig_ok"]) if ym else True
        c["yesterday_turns"] = int(ym["turns"]) if ym else 0
        ls = lim_stats.get(c["id"])
        w = c.get("win")
        if ls:
            c["next_est"] = {"value": ls["median"], "basis": "limit_median", "n": ls["n"], "min": ls["min"], "max": ls["max"]}
        elif w and w.get("est_total") is not None:
            c["next_est"] = {"value": w["est_total"], "basis": "window_ratio", "n": 0}
        else:
            c["next_est"] = None
    yesterday = {
        "day": yday,
        "orig": round(sum(m["orig"] for m in yday_models), 2),
        "orig_ok": (not yday_models) or any(m["orig_ok"] for m in yday_models),
        "turns": len(day_turn_sets.get(yday, set())),
        "limit_hits": hit_by_day.get(yday, 0),
        "models": sorted(yday_models, key=lambda x: (-x["orig"], x["name"])),
    }

    # 每个模型：已统计天数（有用量的自然日）与累计已省（全部窗口的免费原价积分之和）
    for c in cards:
        days = {m_day["day"] for m_day in history if any(mm["id"] == c["id"] and (mm["orig"] > 0 or mm["turns"] > 0) for mm in m_day["models"])}
        c["days_counted"] = len(days)
        c["total_orig"] = round(sum((w["orig"] or 0) for w in c.get("all_windows", []) if w.get("orig_ok")), 2)
        c["total_windows"] = len(c.get("all_windows", []))

    return {
        "today_orig": round(today_orig, 2),
        "today_orig_ok": today_free_steps == 0 or today_ocr_steps > 0,
        "today_free_steps": today_free_steps,
        "today_paid_free": round(today_paid_free, 2),
        "today_paid_other": round(today_paid_other, 2),
        "today_turns": len(free_turns),
        "models": cards[:5],
        "yesterday": yesterday,
        "history": history,
        "history_summary": history_summary,
    }


def run_collect(db_path: Path, home_ai: Path, home_cn: Path, now_ms: int) -> dict:
    t0 = time.time()
    now_s = now_ms // 1000
    today = dt.datetime.fromtimestamp(now_ms / 1000).strftime("%Y-%m-%d")
    home_list = [(aid, short, home_ai if short == "AI" else home_cn) for aid, short, _ in APPS]
    for aid, _, h in home_list:
        _HOME_MAP[aid] = h

    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(db_path), timeout=15)
    out_apps = {}
    try:
        init_db(conn)
        for aid, short, home in home_list:
            cfg_pack = load_configs(home, now_s)
            sess_info = read_sessions_db(home)
            sid_uid = {s: v[0] for s, v in sess_info.items()}
            recent_cut = now_ms - 48 * 3600 * 1000
            # 已知有 quota percent 的近期免费窗口族（即使 promo 配置刚过期也算今日免费用量）
            # 与官方 primary_ids 的交集在解析时过滤 is_official=1

            files = []
            projs = home / "projects"
            if projs.is_dir():
                for sub in projs.iterdir():
                    if sub.is_dir():
                        files.extend(sub.glob("*.jsonl"))
            # 各 uid 的官方 model id 集合（取并集做官方直连判定）
            official_union = set(cfg_pack["fallback"]["official_ids"])
            for c in cfg_pack["per_uid"].values():
                official_union |= c["official_ids"]

            tasks_scan = []
            for p in files:
                ps = str(p)
                row = conn.execute("SELECT offset FROM file_offsets WHERE path=?", (ps,)).fetchone()
                off = row[0] if row else 0
                try:
                    if p.stat().st_size == off:
                        continue
                except OSError:
                    continue
                tasks_scan.append((ps, aid, off, official_union, sid_uid))
            if tasks_scan:
                done = 0
                with ThreadPoolExecutor(max_workers=6) as ex:
                    for path_str, new_off, evs, hits in ex.map(scan_file, tasks_scan):
                        if evs:
                            conn.executemany("INSERT OR IGNORE INTO events VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", evs)
                        if hits:
                            conn.executemany("INSERT OR IGNORE INTO limit_hits VALUES (?,?,?,?,?,?,?,?,?)", hits)
                        conn.execute("INSERT OR REPLACE INTO file_offsets(path,offset) VALUES (?,?)", (path_str, new_off))
                        done += 1
                        if done % 40 == 0:
                            conn.commit()
                conn.commit()

            cur_uid = cfg_pack["current_uid"]
            backfill_windows(conn, aid, cur_uid)
            conn.execute("UPDATE events SET uid=? WHERE app=? AND uid=''", (cur_uid, aid))
            conn.commit()

            recent_free = {r[0] for r in conn.execute(
                "SELECT DISTINCT family FROM events WHERE app=? AND ts>=? AND is_official=1 AND pct IS NOT NULL",
                (aid, recent_cut),
            ).fetchall()}

            known_uids = set(cfg_pack["per_uid"].keys()) | ({cur_uid} if cur_uid else set())
            known_uids |= {r[0] for r in conn.execute("SELECT DISTINCT uid FROM events WHERE app=? AND uid!=''", (aid,)).fetchall()}

            by_uid = {}
            for u in known_uids:
                fcfg = cfg_pack["per_uid"].get(u, cfg_pack["fallback"])
                by_uid[u] = build_for_uid(conn, aid, u, fcfg, sess_info, now_ms, now_s, today, recent_free)
            if cur_uid and cur_uid in by_uid:
                by_uid[""] = by_uid[cur_uid]
            out_apps[aid] = {
                "current_uid": cur_uid,
                "by_uid": by_uid,
            }
        return {
            "ok": True, "generated_at": now_ms, "today": today,
            "elapsed_ms": int((time.time() - t0) * 1000), "apps": out_apps,
        }
    finally:
        conn.close()


def main() -> int:
    ap = argparse.ArgumentParser()
    home_user = os.environ.get("USERPROFILE") or str(Path.home())
    ap.add_argument("--db", required=True)
    ap.add_argument("--home-ai", default=str(Path(home_user) / ".workbuddy-ai"))
    ap.add_argument("--home-cn", default=str(Path(home_user) / ".workbuddy"))
    ap.add_argument("--now-ms", type=int, default=0)
    args = ap.parse_args()
    now_ms = args.now_ms or int(time.time() * 1000)
    res = run_collect(Path(args.db), Path(args.home_ai), Path(args.home_cn), now_ms)
    sys.stdout.write(json.dumps(res, ensure_ascii=False, separators=(",", ":")) + "\n")
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
