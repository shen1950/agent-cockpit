#!/usr/bin/env python3
"""任务便签 · AgentCockpit 内置任务清单。

只读本机两个数据源，自动抽取「我发出的任务」：
  1. AgentFind 会话索引  ~/.agentfind/index.sqlite
     - 每个会话的首条有效用户消息（kind=first）
     - 会话中途明显的独立指令消息（kind=followup，每个会话至多 4 条）
     - 没有用户消息时退回会话标题（kind=title）
  2. agenthub 共同记忆  ~/.agenthub/memory.sqlite
     - dispatches 表（子 Agent 派工记录）
     - notes 表 kind='dispatch'（派工型记忆）

任务卡片的本地快照、勾选/忽略/置顶/手动便签保存在本目录 data/state.json，不写任何源库。
服务只监听 127.0.0.1。
"""
from __future__ import annotations

import difflib
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, quote, urlparse

HERE = Path(__file__).resolve().parent
HOME = Path.home()
CODEX_HOME = HOME / ".codex"
AGENTFIND_DB = HOME / ".agentfind" / "index.sqlite"
AGENTFIND_PORT_FILE = HOME / ".agentfind" / "running.port"
AGENTHUB_DB = HOME / ".agenthub" / "memory.sqlite"
STATE_FILE = HERE / "data" / "state.json"
INDEX_HTML = HERE / "index.html"

MAX_WINDOW_DAYS = 90
MAX_FOLLOWUPS = 4
MAX_HISTORY = 20
HISTORY_TEXT_LIMIT = 240
TEXT_LIMIT = 600
CACHE_TTL = 20.0
# 卡片 ID 改为按会话稳定后，老 state.json 里的同会话多卡需要归并一次。
CARD_SCHEMA_VERSION = 2

# ---------------------------------------------------------------- 文本清洗

INJ_RE = re.compile(
    r"^\s*<(INSTRUCTIONS|user_instructions|environment_context|turn_context|"
    r"user_action|system_warning|permissions_input|persisted-file|qoder_[a-z_]+|"
    r"message_quote|system-reminder|user_query|attached_files|skill_[a-z_]+)\b",
    re.I,
)
TAG_START_RE = re.compile(r"^<[A-Za-z_][\w:-]*[\s>]")
IMG_TAG_RE = re.compile(r"<image_local_path>.*?</image_local_path>", re.S | re.I)
IMAGE_ANY_RE = re.compile(r"</?image[^>]*>", re.I)
QUOTE_BLOCK_RE = re.compile(
    r"<(conversation_quote|message_quote|original_text)\b[^>]*>.*?(?:</\1>|$)",
    re.S | re.I,
)
AT_IMAGE_RE = re.compile(r"@image#\d+:[^\s]+")
SECRET_RE = re.compile(
    r"(sk-[A-Za-z0-9_\-]{8,}|ghp_[A-Za-z0-9]{10,}|gho_[A-Za-z0-9]{10,}|"
    r"xox[baprs]-[A-Za-z0-9\-]{10,}|AIza[0-9A-Za-z_\-]{20,}|"
    r"Bearer\s+[A-Za-z0-9._\-]{16,})"
)
NOISE_RE = re.compile(
    r"^(好的?|好|行|可以|嗯+|哦+|ok|okay|继续|谢谢|感谢|收到|对|是的|不用了?|算了|"
    r"没问题|嗯嗯|去吧|开始吧|执行吧|试试|重试|再来|继续吧|hello|hi|go|yes|no|y|n|"
    r"thx|thanks)[。.!！?？~～…、，,\s]*$",
    re.I,
)
INJECTED_PREFIX_RE = re.compile(
    r"^(#\s*AGENTS\.md instructions|\[Request interrupted|\[Interrupted|Caveat:|"
    r"<environment_context|#\s*Context from my IDE|#\s*Files mentioned by the user|"
    r"#\s*Environment\b|#\s*Response annotations|"
    r"You are (implementing|working|powered by|a |an |an? assistant)|"
    r"Read-only (research|static analysis|code review|investigation)|"
    r"Codebase and user instructions are shown below|"
    r"This session is being continued|"
    r"The TodoWrite tool hasn't been used|"
    r"Use the \w+ tool|"
    r"\[Truncated:|Today's date is |Available agent types for|"
    r"The following skills are available|"
    r"\[@[^\]]+\]\(plugin://|@plugin#)",
    re.I,
)
DISPATCH_NOISE_RE = re.compile(r"(连通性测试|派工连通性|只回复一行字|不要做任何其他事)")
MEM_TASK_HINT_RE = re.compile(
    r"(占用目录|占用 projects/|开工|新建|目标[:：=]|目录[:：]?\s*projects/|工作目录 projects/|"
    r"项目目录 projects/|项目路径 projects/|新建 projects/|新建独立项目|项目[:：]\s*\S|"
    r"排查|核对|诊断|修复|开发|实现|迁移|盘点|复核|只读|整理|分析|验证|核实)"
)
MEM_NOISE_RE = re.compile(
    r"(并行冲突|协同编译|保留.*(改动|修改|原段|其他)|wsweep|已恢复|已写入|已部署|已归档|"
    r"已合入|已通过|已完成|已发布|批次\s*b-|替代仅显示|已按|已核对|已由|已单独|已先登记|"
    r"已开发并发布|已拆分|占用并完成)"
)
FOLLOW_RE = re.compile(
    r"(帮我|帮忙|请你|麻烦|给我|能不能|能否|可不可以|"
    r"把.{0,40}(改|换|加|删|去|调|挪|移|修)|"
    r"改一下|改成|改为|修改|修复|修一下|修好|修掉|新增|添加|加上|加一个|加个|去掉|删除|移除|"
    r"实现|做一个|写一个|写个|生成|创建|整理|梳理|排查|检查|测试|验证|核对|对比|分析|调研|总结|"
    r"查一下|查查|看看|看一下|找一下|搜一下|搜索|运行|部署|安装|下载|提交|清理|优化|重构|更新|"
    r"复现|定位|处理|解决|完成|试试|试一下|跑一下|继续改|再来|重试|重新|换一个|换成|调一下|调整|"
    r"补一下|补充|搞一下|弄一下|同步|迁移|升级|回滚|备份|归档|发布|编译|重启|配置|设置)"
)
REQUEST_WORD_RE = re.compile(r"(帮我|帮忙|请你|麻烦|给我|能不能|能否|可不可以|请)")
GENERIC_TITLE_RE = re.compile(
    r"^(询问当前情况|新对话|新的对话|新会话|未命名|无标题|untitled|new chat|hello|hi|"
    r"你好|测试|test|对话|默认会话|继续)$",
    re.I,
)
AGENT_LABELS = {
    "codex": "Codex",
    "claude": "Claude",
    "qoder-cn": "Qoder CN",
    "qoder": "Qoder",
    "zcode": "ZCode",
    "workbuddy": "WorkBuddy",
    "trae-cn": "TraeCN",
    "catpaw": "妙手",
    "meituan-catpaw": "妙手",
    "qwenworkcn": "QwenWork",
    "dsh": "DeepSeek Harness",
    "antigravity": "Antigravity",
    "raccoon": "商汤小浣熊",
    "codebuddy": "CodeBuddy",
    "user": "我",
}


def session_label(sid, fallback):
    source = (sid or "").partition("|")[0].lstrip(".")
    if source in ("trae-cn", "catpaw", "meituan-catpaw", "qoder", "dsh"):
        return AGENT_LABELS[source]
    return fallback


def clean_text(raw: str) -> str:
    t = raw or ""
    t = QUOTE_BLOCK_RE.sub(" ", t)
    t = IMG_TAG_RE.sub(" ", t)
    t = IMAGE_ANY_RE.sub(" ", t)
    t = AT_IMAGE_RE.sub("[图片]", t)
    t = SECRET_RE.sub("[密钥已隐藏]", t)
    t = t.replace("\r", " ").replace("\n", " ").replace("\t", " ")
    t = re.sub(r"\s+", " ", t).strip()
    if len(t) > TEXT_LIMIT:
        t = t[:TEXT_LIMIT].rstrip() + "…"
    return t


def is_noise(t: str) -> bool:
    if len(t) < 4:
        return True
    if INJ_RE.match(t) or INJECTED_PREFIX_RE.match(t) or TAG_START_RE.match(t):
        return True
    if NOISE_RE.match(t):
        return True
    core = re.sub(r"\[图片\]", "", t)
    if not re.search(r"[\w\u4e00-\u9fff]", core):
        return True
    return False


def norm_key(t: str) -> str:
    return re.sub(r"[^0-9a-z\u4e00-\u9fff]+", "", (t or "").lower())


def similar(a: str, b: str) -> bool:
    na, nb = norm_key(a), norm_key(b)
    if not na or not nb:
        return a == b
    if na == nb:
        return True
    short, long_ = (na, nb) if len(na) <= len(nb) else (nb, na)
    if len(short) >= 12 and short in long_:
        return True
    if len(short) >= 8 and difflib.SequenceMatcher(None, na, nb).ratio() >= 0.88:
        return True
    return False


def looks_like_followup(t: str) -> bool:
    if is_noise(t):
        return False
    if len(t) < 10:
        return False
    if not FOLLOW_RE.search(t):
        return False
    if t.rstrip().endswith(("?", "？")) and not REQUEST_WORD_RE.search(t):
        return False
    return True


# ---------------------------------------------------------------- 数据抽取


def _connect_ro(path: Path) -> sqlite3.Connection:
    con = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True, timeout=15)
    con.row_factory = sqlite3.Row
    return con


def _day_of(ts: float) -> str:
    try:
        return time.strftime("%Y-%m-%d", time.localtime(ts))
    except (OverflowError, OSError, ValueError):
        return ""


def _parse_ts(value) -> float:
    if isinstance(value, (int, float)):
        return float(value)
    s = str(value or "").strip()
    if not s:
        return 0.0
    for fmt in ("%Y-%m-%dT%H:%M:%S.%f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"):
        try:
            return datetime.strptime(s, fmt).timestamp()
        except ValueError:
            continue
    try:
        return datetime.fromisoformat(s).timestamp()
    except ValueError:
        return 0.0


SOURCE_PREFIX = {"session": "s", "dispatch": "d", "memory": "r", "manual": "u"}


def _make_id(source: str, key: str, text: str) -> str:
    raw = f"{source}|{key}|{norm_key(text)[:120]}"
    prefix = SOURCE_PREFIX.get(source, "t")
    return prefix + ":" + hashlib.sha1(raw.encode("utf-8")).hexdigest()[:12]


def _card_id(sid: str) -> str:
    """卡片 ID 只跟会话走。以前把最新指令文本混进 ID，会话每换一条指令就多一张卡。"""
    return "s:" + hashlib.sha1((sid or "").encode("utf-8")).hexdigest()[:12]


def _history_item(text: str, ts: float) -> dict:
    t = (text or "").strip()
    if len(t) > HISTORY_TEXT_LIMIT:
        t = t[:HISTORY_TEXT_LIMIT].rstrip() + "…"
    return {"text": t, "ts": float(ts or 0)}


def _merge_history(*groups) -> list:
    """合并多组历史提问，按时间正序，文本近似去重。"""
    out = []
    for group in groups:
        for item in group or []:
            if not isinstance(item, dict):
                continue
            text = str(item.get("text") or "").strip()
            if not text:
                continue
            if any(similar(text, x["text"]) for x in out):
                continue
            out.append(_history_item(text, item.get("ts") or 0))
    out.sort(key=lambda x: x["ts"])
    if len(out) > MAX_HISTORY:
        out = out[-MAX_HISTORY:]
    return out


def _make_task(source, kind, text, ts, agent, agent_id, project, status, sid="", title="", key=""):
    ts = float(ts or 0)
    return {
        "id": _make_id(source, key or sid or "", text),
        "source": source,
        "kind": kind,
        "text": text,
        "ts": ts,
        "day": _day_of(ts),
        "agent": agent or "",
        "agent_id": agent_id or "",
        "project": project or "",
        "session_sid": sid or "",
        "session_title": title or "",
        "status": status,
        "search_q": text[:28],
    }


def _session_status(ended, signal, now: float) -> str:
    if signal:
        kind, ts = signal
        if kind == "choice" and ts >= now - 72 * 3600:
            return "waiting"
    last = max(float(ended or 0), float(signal[1]) if signal else 0.0)
    if last >= now - 1800:
        return "active"
    return "idle"


LIVE_WAITING_MAX_AGE = 72 * 3600
LIVE_RUNNING_MAX_AGE = 2 * 3600
LIVE_RECENT_MAX_AGE = 15 * 60


def _live_status(signal, ended: float, last_ts: float, now: float) -> str:
    """时间只改变活动标签。停止活动不等同于用户已经验收。"""
    if signal:
        kind, ts = signal
        if kind == "complete" and ts >= last_ts:
            return "review"
        if kind == "choice" and ts >= now - LIVE_WAITING_MAX_AGE:
            return "waiting"
        if kind == "running" and ts >= now - LIVE_RUNNING_MAX_AGE:
            # running 信号可能是残留（如 WorkBuddy 旧解析没认出收尾）：若 ended/last_ts
            # 明显晚于信号且已静默超过 15 分钟，说明早停了，不能靠信号把卡片挂 2 小时。
            last_activity = max(float(ended or 0), float(last_ts or 0))
            if not (last_activity > ts and last_activity < now - LIVE_RECENT_MAX_AGE):
                return "running"
    if ended and ended >= now - LIVE_RECENT_MAX_AGE:
        return "running"
    if last_ts and last_ts >= now - LIVE_RECENT_MAX_AGE:
        return "running"
    return "review"


TRAE_CN_ROOT = Path(os.environ.get("APPDATA") or str(HOME / "AppData/Roaming")) / "Trae CN"
_TRAE_STATUS_TTL = 4.0
_TRAE_STATUS_CACHE = {"at": 0.0, "data": {}}
_TRAE_MEM_RE = re.compile(r"session_memory_([0-9a-f]{24})\.jsonl$")


def _trae_statuses():
    """Trae 摘要只在回合结束落盘，运行中会话的 ended 会停在几小时前。
    改读客户端实时 renderer.log 事件和 state.vscdb 会话快照：
    status=3 运行中，8 等待用户确认（waiting_confirm，卡片显示「等你回复」），
    4/5/6 已停止、完成或失败；按日志先后覆盖，忽略无 status 的未读标记。
    收尾 status=5 的 payload.updated_at 会退回本轮开始时间，且 state.vscdb 快照实测会残留
    status=3，所以以日志行序和 done finalized stream 为准，快照仅在明显更新时才覆盖。"""
    now = time.time()
    if _TRAE_STATUS_CACHE["at"] and now - _TRAE_STATUS_CACHE["at"] < _TRAE_STATUS_TTL:
        return _TRAE_STATUS_CACHE["data"]
    best = {}

    def valid(key, st, ms):
        return (isinstance(key, str) and bool(re.fullmatch(r"[0-9a-f]{24}", key))
                and isinstance(st, int) and not isinstance(st, bool)
                and isinstance(ms, (int, float)) and ms > 0)

    def line_epoch(line):
        try:
            return datetime.fromisoformat(line.split(" ", 1)[0]).timestamp()
        except (ValueError, TypeError):
            return 0.0

    root = TRAE_CN_ROOT
    try:
        logs = []
        for p in (root / "logs").glob("*/window*/renderer*.log"):
            try:
                logs.append((p.stat().st_mtime, p))
            except OSError:
                continue
        marker = "Handle event: session_updated "
        done_marker = "done finalized stream "
        # 旧日志在前、新日志在后，同文件按行序：后出现的状态事件直接覆盖先出现的。
        for _, path in sorted(logs, key=lambda x: x[0])[-4:]:
            try:
                with path.open("rb") as fp:
                    fp.seek(max(0, path.stat().st_size - 3_000_000))
                    data = fp.read(3_000_000).decode("utf-8", errors="replace")
            except OSError:
                continue
            for line in data.splitlines():
                pos = line.find(marker)
                if pos >= 0 and '"chat_session_id"' in line:
                    try:
                        ev = json.loads(line[pos + len(marker):])
                    except ValueError:
                        ev = None
                    if isinstance(ev, dict):
                        key, st, ms = ev.get("chat_session_id"), ev.get("status"), ev.get("updated_at")
                        if valid(key, st, ms):
                            best[key] = (st, max(float(ms) / 1000.0, line_epoch(line)))
                    continue
                pos = line.find(done_marker)
                if pos >= 0:
                    try:
                        ev = json.loads(line[pos + len(done_marker):])
                    except ValueError:
                        continue
                    key = ev.get("sessionId") if isinstance(ev, dict) else None
                    # 流式回合结束（完成/失败/停止）即不再运行；之后若开新回合，后续 status=3 会再覆盖。
                    if isinstance(key, str) and re.fullmatch(r"[0-9a-f]{24}", key):
                        best[key] = (5, max(line_epoch(line), 1.0))
    except OSError:
        pass
    db_path = root / "User/globalStorage/state.vscdb"
    try:
        if db_path.is_file():
            con = sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True, timeout=.3)
            try:
                for (raw,) in con.execute("select value from ItemTable where key like 'solo-lite-mode-state-map-%'"):
                    try:
                        for mode in json.loads(raw).values():
                            s = (mode or {}).get("session") or {}
                            key, st, ms = s.get("sessionId"), s.get("status"), s.get("updateAt")
                            # 快照可能滞后（实测已结束后仍残留 status=3），仅当比日志事件新 1 秒以上才采信。
                            if valid(key, st, ms) and (key not in best or ms / 1000.0 > best[key][1] + 1.0):
                                best[key] = (st, float(ms) / 1000.0)
                    except (ValueError, AttributeError):
                        continue
            finally:
                con.close()
    except (OSError, sqlite3.Error):
        pass
    _TRAE_STATUS_CACHE["at"] = now
    _TRAE_STATUS_CACHE["data"] = best
    return best


def _codex_internal():
    """只用显式的子会话关系判断，不按相同标题或文本猜测。"""
    ids = set()
    for path in CODEX_HOME.glob("state_[0-9]*.sqlite"):
        try:
            con = sqlite3.connect(path.as_uri()+"?mode=ro", uri=True, timeout=.25)
        except (sqlite3.Error, ValueError):
            continue
        try:
            for sql in (
                "select child_thread_id from thread_spawn_edges where parent_thread_id <> ''",
                "select id from threads where thread_source in ('subagent','guardian_review')",
                "select id from threads where attached_thread_parent_id <> ''",
                "select id from threads where json_valid(source) and json_type(source,'$.subagent')='object'",
            ):
                try:
                    ids.update("codex|"+row[0] for row in con.execute(sql) if isinstance(row[0],str))
                except sqlite3.Error:
                    continue  # 不同版本的表结构可能缺少某一列
        finally:
            con.close()
    return ids


def _boundary(text):
    return (text or "").strip().lower().startswith("side conversation boundary.")


def _extract_agentfind(cutoff: float, now: float):
    tasks = []
    live = []
    info = {"id": "agentfind", "label": "AgentFind 会话索引", "ok": False, "count": 0, "note": ""}
    internal = info["_internal"] = _codex_internal()
    if not AGENTFIND_DB.exists():
        info["note"] = f"未找到索引文件 {AGENTFIND_DB}"
        return tasks, info, live
    try:
        con = _connect_ro(AGENTFIND_DB)
    except sqlite3.Error as e:
        info["note"] = f"索引无法只读打开：{e}"
        return tasks, info, live
    try:
        sessions = {}
        for r in con.execute(
            "select sid, source, label, title, project_name, started, ended, auto, src_file from session "
            "where auto=0 and coalesce(ended, started) >= ? order by coalesce(ended, started) desc",
            (cutoff,),
        ):
            if r["source"] == "codex" and _boundary(r["title"]):
                internal.add(r["sid"])
            if r["sid"] not in internal:
                sessions[r["sid"]] = r
        signals = {}
        try:
            for r in con.execute("select sid, ts, kind from desktop_signal"):
                signals[r["sid"]] = (r["kind"], float(r["ts"] or 0))
        except sqlite3.Error:
            pass

        buckets = {}
        for r in con.execute(
            "select sid, ts, body from msg_fts where role='user' "
            "order by sid, cast(seq as integer)"
        ):
            sid = r["sid"]
            if sid not in sessions:
                continue
            t = clean_text((r["body"] or "")[:4000])
            if sessions[sid]["source"] == "codex" and _boundary(t):
                internal.add(sid)
                sessions.pop(sid)
                buckets.pop(sid, None)
                continue
            if is_noise(t):
                continue
            ts = float(r["ts"] or 0)
            # 索引里偶发未来时间（时区错乱或脏数据），不拿它当最新指令污染卡片 ts/active_ts
            if ts > now + 60:
                continue
            bucket = buckets.setdefault(sid, {"first": None, "followups": [], "last": None,
                                              "live": None, "history": []})
            bucket["last"] = (t, ts)  # 按 seq 顺序扫描，最后一次赋值即该会话最新指令
            if bucket["first"] is None:
                bucket["first"] = (t, ts)
                bucket["live"] = (t, ts)
                bucket["history"].append((t, ts))
            elif looks_like_followup(t):
                # 「正在进行」行取最近一条像任务的指令；短回复/追问不顶掉任务描述
                bucket["live"] = (t, ts)
                if len(bucket["followups"]) < MAX_FOLLOWUPS:
                    if not similar(t, bucket["first"][0]) and not any(
                        similar(t, f[0]) for f in bucket["followups"]
                    ):
                        bucket["followups"].append((t, ts))
            # 先后提过的每一条提问都留痕，展开后按时间列出；与已有条目近似则不重复收。
            if not any(similar(t, h[0]) for h in bucket["history"]):
                bucket["history"].append((t, ts))
                if len(bucket["history"]) > MAX_HISTORY:
                    bucket["history"] = bucket["history"][-MAX_HISTORY:]

        trae_states = _trae_statuses()
        trae_keys = {}
        for sid, s in sessions.items():
            label = session_label(s["sid"], s["label"] or s["source"] or "Agent")
            project = s["project_name"] or ""
            ended = float(s["ended"] or 0)
            signal = signals.get(sid)
            status = _session_status(ended, signal, now)
            title = clean_text((s["title"] or "")[:600])
            started = float(s["started"] or 0)
            bucket = buckets.get(sid)
            if bucket and bucket["first"]:
                text, ts = bucket["first"]
                tasks.append(_make_task(
                    "session", "first", text, ts or started, label, s["source"],
                    project, status, sid=sid, title=title, key=sid,
                ))
                for text, ts in bucket["followups"]:
                    tasks.append(_make_task(
                        "session", "followup", text, ts or started, label, s["source"],
                        project, status, sid=sid, title=title, key=sid,
                    ))
            elif (
                title
                and len(title) >= 8
                and not is_noise(title)
                and not GENERIC_TITLE_RE.match(title)
            ):
                tasks.append(_make_task(
                    "session", "title", title, started, label, s["source"],
                    project, status, sid=sid, title=title, key=sid,
                ))

            # 每次扫描每个会话提取一项，取最近一条像任务的用户指令（没有就用会话标题）
            if bucket:
                last = bucket.get("live") or bucket.get("last")
            else:
                last = None
            last_text, last_ts = last if last else ("", 0.0)
            if not last_text:
                last_text, last_ts = title, started
            extra_active_ts = 0.0
            trae_key = ""
            live_state = _live_status(signal, ended, last_ts, now)
            if s["source"] == "trae-cn":
                m = _TRAE_MEM_RE.search(Path(str(s["src_file"] or "")).name)
                trae_key = m[1] if m else ""
                if trae_key:
                    trae_keys[sid] = trae_key
                st = trae_states.get(trae_key) if trae_key else None
                if st and st[0] in (3, 4, 5, 6, 8):
                    extra_active_ts = st[1]
                    live_state = ("running" if st[0] == 3 else
                                  "waiting" if st[0] == 8 else "review")
            if live_state and last_text and not is_noise(last_text) and (bucket or not GENERIC_TITLE_RE.match(last_text)):
                src_file = str(s["src_file"] or "")
                base_name = Path(src_file).name if src_file else ""
                # 同一场 Trae 对话会按日期拆到多个 session_memory_<chatid>.jsonl 并各记一条 session；
                # 必须按对话 chatid 合并，否则跨天会裂成多张卡、标签在新旧名字（TraeCN/TraeWork CN）间跳。
                if s["source"] == "trae-cn" and trae_key:
                    group = "trae:" + trae_key
                else:
                    group = src_file if base_name.startswith("session_memory_") else sid
                if bucket and bucket.get("history"):
                    history = [_history_item(t, ts) for t, ts in bucket["history"]]
                else:
                    # 没有任何用户消息、只靠会话标题入选的，展开时至少列出标题这一条。
                    history = [_history_item(last_text, last_ts or started)]
                live.append({
                    "id": _card_id(group),
                    "sid": sid,
                    "group": group,
                    "text": last_text,
                    "agent": label,
                    "project": project,
                    "session_title": title,
                    "status": live_state,
                    "ts": last_ts or started,
                    "active_ts": max(last_ts or 0.0, ended, signal[1] if signal else 0.0, extra_active_ts),
                    "history": history,
                })

        # 合并同一会话的多条索引。不同会话即使指令相同，也分别由用户验收。
        by_group = {}
        for row in live:
            g = row.pop("group", row["sid"])
            cur = by_group.get(g)
            if cur is None:
                by_group[g] = row
            elif (row["active_ts"], row["ts"]) > (cur["active_ts"], cur["ts"]):
                row["history"] = _merge_history(cur.get("history"), row.get("history"))
                by_group[g] = row
            else:
                cur["history"] = _merge_history(cur.get("history"), row.get("history"))
        live = list(by_group.values())
        info["ok"] = True
        info["note"] = f"{len(sessions)} 个会话"
        info["_trae_keys"] = trae_keys
    except sqlite3.Error as e:
        info["note"] = f"读取索引失败：{e}"
    finally:
        con.close()
    return tasks, info, live


def _extract_agenthub(cutoff: float):
    dispatch_tasks, memory_tasks = [], []
    d_info = {"id": "dispatch", "label": "agenthub 派工记录", "ok": False, "count": 0, "note": ""}
    m_info = {"id": "memory", "label": "agenthub 共同记忆", "ok": False, "count": 0, "note": ""}
    if not AGENTHUB_DB.exists():
        d_info["note"] = m_info["note"] = f"未找到记忆库 {AGENTHUB_DB}"
        return dispatch_tasks, memory_tasks, d_info, m_info
    try:
        con = _connect_ro(AGENTHUB_DB)
    except sqlite3.Error as e:
        d_info["note"] = m_info["note"] = f"记忆库无法只读打开：{e}"
        return dispatch_tasks, memory_tasks, d_info, m_info
    cutoff_iso = datetime.fromtimestamp(cutoff).strftime("%Y-%m-%dT%H:%M:%S")
    try:
        for r in con.execute(
            "select id, ts, product, cwd, prompt, exit_code from dispatches "
            "where ts >= ? order by ts desc",
            (cutoff_iso,),
        ):
            text = clean_text((r["prompt"] or "")[:4000])
            if is_noise(text) or DISPATCH_NOISE_RE.search(text):
                continue
            cwd = (r["cwd"] or "").strip()
            project = Path(cwd).name if cwd else ""
            product = (r["product"] or "").strip()
            agent = AGENT_LABELS.get(product, product or "子 Agent")
            ts = _parse_ts(r["ts"])
            if ts < cutoff:
                continue
            dispatch_tasks.append(_make_task(
                "dispatch", "dispatch", text, ts, agent, product, project, "idle",
                key=f"d{r['id']}",
            ))
        d_info["ok"] = True
        d_info["note"] = "已读取 dispatches 表"
    except sqlite3.Error as e:
        d_info["note"] = f"读取派工记录失败：{e}"
    try:
        for r in con.execute(
            "select id, ts, agent, project, topic, content from notes "
            "where kind='dispatch' and ts >= ? order by ts desc",
            (cutoff_iso,),
        ):
            text = clean_text((r["content"] or "")[:4000])
            if len(text) < 8 or is_noise(text):
                continue
            # 派工型记忆里混着大量进度/协调/收尾汇报，只保留像「任务起点」的条目
            if text.startswith("已") or MEM_NOISE_RE.search(text):
                continue
            if not MEM_TASK_HINT_RE.search(text):
                continue
            ts = _parse_ts(r["ts"])
            if ts < cutoff:
                continue
            raw_agent = (r["agent"] or "").strip()
            agent = AGENT_LABELS.get(raw_agent, raw_agent or "共同记忆")
            project = (r["project"] or "").strip()
            memory_tasks.append(_make_task(
                "memory", "dispatch_note", text, ts, agent, raw_agent, project, "idle",
                key=f"n{r['id']}",
            ))
        m_info["ok"] = True
        m_info["note"] = "已读取 kind=dispatch 记忆"
    except sqlite3.Error as e:
        m_info["note"] = f"读取共同记忆失败：{e}"
    finally:
        con.close()
    return dispatch_tasks, memory_tasks, d_info, m_info


_CACHE_LOCK = threading.Lock()
_CACHE = {"at": 0.0, "tasks": [], "sources": [], "live": []}


def _refresh_live_statuses(live_rows, sources, now: float):
    """缓存有效期内不重新全量扫会话索引，只轻量重读桌面信号与 Trae 实时状态刷新标签。"""
    if not live_rows:
        return live_rows
    ended_map, signals = {}, {}
    try:
        if AGENTFIND_DB.exists():
            con = _connect_ro(AGENTFIND_DB)
            try:
                for r in con.execute("select sid, ended from session"):
                    ended_map[r["sid"]] = float(r["ended"] or 0)
                for r in con.execute("select sid, ts, kind from desktop_signal"):
                    signals[r["sid"]] = (r["kind"], float(r["ts"] or 0))
            finally:
                con.close()
    except sqlite3.Error:
        return live_rows
    trae_keys = next((s.get("_trae_keys") or {} for s in sources if s["id"] == "agentfind"), {})
    trae_states = _trae_statuses() if trae_keys else {}
    out = []
    for row in live_rows:
        nr = dict(row)
        sid = row.get("sid") or ""
        signal = signals.get(sid)
        ended = ended_map.get(sid, 0.0)
        key = trae_keys.get(sid)
        st = trae_states.get(key) if key else None
        if st and st[0] in (3, 4, 5, 6, 8):
            nr["status"] = "running" if st[0] == 3 else "waiting" if st[0] == 8 else "review"
            nr["active_ts"] = max(float(row.get("active_ts") or 0), float(st[1] or 0))
        elif signal or sid:
            nr["status"] = _live_status(signal, ended, float(row.get("ts") or 0), now)
        out.append(nr)
    return out


def extract_all(now: float, *, force=False):
    with _CACHE_LOCK:
        if not force and _CACHE["tasks"] and now - _CACHE["at"] < CACHE_TTL:
            return _CACHE["tasks"], _CACHE["sources"], _refresh_live_statuses(_CACHE["live"], _CACHE["sources"], now)
    cutoff = now - MAX_WINDOW_DAYS * 86400
    session_tasks, af_info, live_rows = _extract_agentfind(cutoff, now)
    dispatch_tasks, memory_tasks, d_info, m_info = _extract_agenthub(cutoff)

    # 全局去重：会话 > 派工 > 共同记忆，先到先得
    seen = {}
    merged = []
    for t in session_tasks + dispatch_tasks + memory_tasks:
        text = norm_key(t["text"])
        key = (t["project"], t["agent"], text) if text else None
        if key and key in seen:
            continue
        if key:
            seen[key] = t["id"]
        merged.append(t)
    merged.sort(key=lambda x: -x["ts"])
    sources = [af_info, d_info, m_info]
    with _CACHE_LOCK:
        _CACHE.update(at=now, tasks=merged, sources=sources, live=live_rows)
    return merged, sources, live_rows


# ---------------------------------------------------------------- 状态存储

_STATE_LOCK = threading.Lock()


def load_state():
    data = {}
    try:
        data = json.loads(STATE_FILE.read_text(encoding="utf-8"))
    except FileNotFoundError:
        pass
    except (OSError, ValueError) as exc:
        raise ValueError("无法读取本地任务记录，已保留原文件") from exc
    if not isinstance(data, dict) or not isinstance(data.get("cards", {}), dict):
        raise ValueError("本地任务记录格式异常，已保留原文件")
    if not isinstance(data.setdefault("overrides", {}), dict) or not isinstance(data.setdefault("manual", []), list):
        raise ValueError("本地任务状态格式异常，已保留原文件")
    data["version"] = 1
    return data


def save_state(state):
    STATE_FILE.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE_FILE.with_name(f"state.{os.getpid()}.tmp")
    tmp.write_text(json.dumps(state, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, STATE_FILE)


def snooze_deadline(choice, now):
    if choice in ("30m", "2h"):
        return now + (1800 if choice == "30m" else 7200)
    if choice == "tomorrow":
        return (datetime.fromtimestamp(now) + timedelta(days=1)).replace(
            hour=9, minute=0, second=0, microsecond=0).timestamp()
    return 0


def apply_order(items, overrides, now, *, desktop=False):
    """稍后只改变队列位置。到期自动恢复星标和活动排序，不修改任务状态。"""
    priority = {"waiting": 0, "running": 1, "review": 2}
    for item in items:
        rec = overrides.get(item["id"], {})
        item["pinned"] = bool(rec.get("pinned"))
        item["parked"] = bool(rec.get("parked") and not item["done"] and not item["ignored"])
        until = rec.get("snooze_until", 0)
        item["snooze_until"] = until if (isinstance(until, (float, int)) and now < until
                                        and not item["done"] and not item["ignored"]) else 0

    def key(item):
        until = item["snooze_until"]
        group = 3 if item["parked"] else 2 if until else 0 if item["pinned"] else 1
        status = priority.get(item["status"], 2) if desktop else 0
        return group, until, status, -item.get("active_ts", item["ts"]), -item["ts"]

    items.sort(key=key)


def apply_action(payload):
    op = str(payload.get("op") or "")
    tid = str(payload.get("id") or "")
    with _STATE_LOCK:
        state = load_state()
        overrides = state["overrides"]
        if op == "add":
            text = clean_text(str(payload.get("text") or ""))
            if len(text) < 2:
                return {"ok": False, "error": "便签内容太短"}
            ts = time.time()
            state["manual"].insert(0, {
                "id": "u:" + uuid.uuid4().hex[:10],
                "text": text[:300],
                "ts": ts,
                "day": _day_of(ts),
            })
        elif op == "delete":
            before = len(state["manual"])
            state["manual"] = [m for m in state["manual"] if m.get("id") != tid]
            if len(state["manual"]) == before:
                return {"ok": False, "error": "只能删除手动便签"}
            overrides.pop(tid, None)
        elif op in ("park", "snooze"):
            until = snooze_deadline(payload.get("when"), time.time())
            if not tid or (op == "snooze" and not until):
                return {"ok": False, "error": "请选择任务和稍后时间"}
            rec = overrides.setdefault(tid, {})
            if rec.get("done") or rec.get("ignored"):
                return {"ok": False, "error": "请先恢复已处理的任务"}
            if op == "park":
                rec.pop("snooze_until", None)
                rec["parked"] = True
            else:
                rec.pop("parked", None)
                rec["snooze_until"] = until
        elif op in ("done", "undone", "ignore", "unignore", "pin", "unpin", "resume"):
            if not tid:
                return {"ok": False, "error": "缺少任务 ID"}
            field = {
                "done": "done", "undone": "done",
                "ignore": "ignored", "unignore": "ignored",
                "pin": "pinned", "unpin": "pinned", "resume": "snooze_until",
            }[op]
            rec = overrides.setdefault(tid, {})
            rec[field] = op in ("done", "ignore", "pin")
            if field == "done" and rec[field]:
                rec["done_at"] = time.time()
            if op in ("done", "ignore", "resume"):
                rec.pop("parked", None)
                rec.pop("snooze_until", None)
            if not any(rec.get(k) for k in ("done", "ignored", "pinned", "snooze_until", "parked")):
                overrides.pop(tid, None)
        else:
            return {"ok": False, "error": "未知操作"}
        save_state(state)
    return {"ok": True}


# ---------------------------------------------------------------- 组装响应


def agentfind_base() -> str:
    port = ""
    try:
        port = AGENTFIND_PORT_FILE.read_text(encoding="utf-8").strip()
    except OSError:
        pass
    if not port.isdigit():
        port = "8790"
    return f"http://127.0.0.1:{port}"


def migrate_cards(state) -> bool:
    """把老版本按指令文本生成的卡片归并成「一个会话一张卡」。幂等，重复调用不再改动。"""
    if state.get("card_schema", 1) >= CARD_SCHEMA_VERSION:
        return False
    cards = state.get("cards", {})
    overrides = state.get("overrides", {})
    merged = {}
    for tid, row in cards.items():
        sid = str(row.get("sid") or "")
        if not sid:
            merged.setdefault(tid, dict(row))
            continue
        new_id = _card_id(sid)
        row = dict(row, id=new_id)
        cur = merged.get(new_id)
        if cur is None:
            # 单卡也要有 history：至少把当前这条指令记进去，展开时不至于空白。
            row["history"] = _merge_history(
                [_history_item(row.get("text", ""), row.get("ts", 0))], row.get("history"))
            merged[new_id] = row
            continue
        newer = (row.get("active_ts", 0), row.get("ts", 0)) > (cur.get("active_ts", 0), cur.get("ts", 0))
        keep, drop = (row, cur) if newer else (cur, row)
        keep = dict(keep)
        keep["history"] = _merge_history(
            [_history_item(drop.get("text", ""), drop.get("ts", 0))],
            keep.get("history"), drop.get("history"))
        if drop.get("internal"):
            keep["internal"] = True
        merged[new_id] = keep

    # 处理标记跟着新 ID 走。同一会话多张卡的标记取并集，宁可多留也不丢用户操作。
    new_over = {}
    for tid, rec in overrides.items():
        row = cards.get(tid)
        if row and str(row.get("sid") or ""):
            tid = _card_id(str(row["sid"]))
        cur = new_over.get(tid)
        if cur is None:
            new_over[tid] = dict(rec)
            continue
        for k in ("done", "ignored", "pinned", "parked"):
            if rec.get(k):
                cur[k] = True
        for k in ("snooze_until", "done_at"):
            if float(rec.get(k) or 0) > float(cur.get(k) or 0):
                cur[k] = rec[k]

    state["cards"] = merged
    state["overrides"] = new_over
    state["card_schema"] = CARD_SCHEMA_VERSION
    return True


def card_snapshot(rows, now, index_ok, sources):
    """首次只回填一天。此后按固定起点纳入新会话，已收录的条目不受索引窗口限制。"""
    with _STATE_LOCK:
        state = load_state()
        changed = migrate_cards(state)
        cards = state.setdefault("cards", {})
        # 失去活动信号或上游索引暂时缺行时，保留原文和跳转目标。
        internal = next((s.get("_internal", set()) for s in sources if s["id"]=="agentfind"), set())
        trae_keys = next((s.get("_trae_keys") or {} for s in sources if s["id"]=="agentfind"), {})
        # 历史遗留：同一场 Trae 对话曾按日期文件拆成多张卡（标签旧记录是 TraeWork CN、新记录是 TraeCN）。
        # 按对话 chatid 合并，保留最新一张（active_ts、ts 最大），历史提问并入，旧卡的勾选/暂放不继承。
        by_chat = {}
        for tid, row in cards.items():
            key = trae_keys.get(row.get("sid"))
            if key and not row.get("internal"):
                by_chat.setdefault(key, []).append(tid)
        for tids in by_chat.values():
            if len(tids) < 2:
                continue
            tids.sort(key=lambda t: (cards[t].get("active_ts", 0), cards[t].get("ts", 0)), reverse=True)
            keep, drop = tids[0], tids[1:]
            merged_history = cards[keep].get("history") or []
            for t in drop:
                merged_history = _merge_history(merged_history, cards[t].get("history") or [])
                cards.pop(t, None)
                state.get("overrides", {}).pop(t, None)
            cards[keep]["history"] = merged_history
            changed = True
        # 升级前已保存的子会话也要隐藏。原文和处理标记均保留，索引临时离线时不回流。
        current = {}
        for tid, row in cards.items():
            # 自愈：曾出现毫秒级时间戳写进 active_ts/ts，量纲错误会让
            # previous.active_ts > row.active_ts 永远成立，卡片状态再也更新不进去。
            for field in ("ts", "active_ts"):
                val = row.get(field)
                if isinstance(val, (int, float)) and val > 1e11:
                    row[field] = val / 1000.0
                    changed = True
            if row.get("sid") in internal or _boundary(row.get("text")) or _boundary(row.get("session_title")):
                if not row.get("internal"):
                    row["internal"] = True
                    changed = True
            if not row.get("internal"):
                current[tid] = dict(row, status="review")
        if not index_ok:
            if changed:
                save_state(state)
            return state, current
        first = "review_since" not in state
        since = state.setdefault("review_since", now - 86400)
        changed = changed or first
        blocked = {row["sid"] for row in cards.values() if row.get("internal")}
        # group（Trae 的对话 chatid）跨天稳定；已有卡按 sid 或 chatid 归位，避免裂成两张。
        sid_to_tid = {row.get("sid"): tid for tid, row in cards.items() if row.get("sid")}
        trae_tid = {}
        for tid, row in cards.items():
            key = trae_keys.get(row.get("sid"))
            if key:
                trae_tid[key] = tid
        for row in rows:
            if row["sid"] in blocked or row["sid"] in internal:
                continue
            row_key = trae_keys.get(row["sid"])
            tid = sid_to_tid.get(row["sid"]) or (trae_tid.get(row_key) if row_key else None) or row["id"]
            if tid not in cards and row["active_ts"] < since and row["status"] == "review":
                continue
            previous = cards.get(tid)
            # 早期版本可能只存了处理标记，没有卡片快照。等相同会话及原指令
            # 再次出现时才能推导旧 ID，已有新卡或新操作时以新状态为准。
            overrides = state["overrides"]
            legacy = _make_id("session", row["sid"], row["text"])
            if legacy != tid and legacy in overrides and legacy not in cards:
                decision = overrides.pop(legacy)
                if previous is None:
                    overrides.setdefault(tid, decision)
                changed = True
            if previous and previous["active_ts"] > row["active_ts"]:
                continue
            row = dict(row, id=tid)
            row["history"] = _merge_history(previous.get("history") if previous else [],
                                            row.get("history"))
            current[tid] = row
            sid_to_tid[row["sid"]] = tid
            if row_key:
                trae_tid[row_key] = tid
            # 只存清洗过的展示字段和跳转标识。瞬时运行状态不能跨重启充当验收结果。
            record = {k: row[k] for k in ("id", "sid", "text", "agent", "project",
                                           "session_title", "ts", "active_ts", "history")}
            if previous != record:
                cards[tid] = record
                changed = True
        # 验收之后来了真正的新用户指令才重开同一张卡：按用户提问时间（不是运行信号时间），
        # 忽略未来时间戳与验收前的旧提问；已忽略会话不自动重开；done_at 留档便于审计。
        overrides = state["overrides"]
        for tid, card in current.items():
            rec = overrides.get(tid)
            if not rec or not rec.get("done") or rec.get("ignored"):
                continue
            done_at = float(rec.get("done_at") or 0)
            user_ts = float(card.get("ts") or 0)
            if done_at > 0 and done_at < user_ts <= now:
                rec["done"] = False
                rec["parked"] = False
                changed = True
        if changed:
            save_state(state)
        return state, current


def live_payload(*, force=False):
    """已收录任务由用户验收或忽略，手动便签也沿用同一套处理记录。"""
    now = time.time()
    _, sources, live_rows = extract_all(now, force=force)
    failure = next((x for x in sources if x["id"] == "agentfind" and not x["ok"]), None)
    state, cards = card_snapshot(live_rows, now, failure is None, sources)
    overrides = state["overrides"]
    base = agentfind_base()
    out = []
    for r in cards.values():
        rec = overrides.get(r["id"]) or {}
        if rec.get("done") or rec.get("ignored"):
            continue
        item = dict(r)
        item["done"] = False
        item["ignored"] = False
        item["manual"] = False
        item["agent"] = session_label(r.get("sid"), item.get("agent"))
        item["jumpable"] = bool(r.get("sid"))
        item["url"] = base + "/?q=" + quote(r["text"][:28])
        out.append(item)
    for m in state["manual"]:
        rec = overrides.get(m.get("id")) or {}
        if rec.get("done") or rec.get("ignored"):
            continue
        ts = float(m.get("ts") or 0)
        out.append({
            "id": m.get("id"), "sid": "", "text": str(m.get("text") or ""),
            "agent": "我", "project": "", "session_title": "",
            "status": "running", "ts": ts, "active_ts": ts,
            "done": False, "ignored": False, "manual": True, "jumpable": False, "url": "",
        })
    apply_order(out, overrides, now, desktop=True)
    return {
        "ok": True,
        "tasks": out,
        "count": len(out),
        "waiting": sum(1 for x in out if x["status"] == "waiting"),
        "running": sum(1 for x in out if x["status"] == "running"),
        "review": sum(1 for x in out if x["status"] == "review"),
        "generated_at": now,
        "index_error": failure["note"] if failure else "",
        "agentfind_url": base,
    }


_AF_AUTOSTART_LOCK = threading.Lock()


def _agentfind_script_path() -> Path | None:
    # task-card-runtime 与 agentfind-runtime 同为驾驶舱运行时目录下的子目录。
    candidates = [
        HERE.parent / "agentfind-runtime" / "agentfind.py",
        HOME / ".agent-cockpit" / "agentfind-runtime" / "agentfind.py",
    ]
    for p in candidates:
        if p.is_file():
            return p
    return None


def _agentfind_alive() -> bool:
    try:
        with urllib.request.urlopen(agentfind_base() + "/api/agentfind", timeout=2) as r:
            data = json.loads(r.read().decode("utf-8"))
        return isinstance(data, dict) and data.get("service") == "AgentFind"
    except Exception:
        return False


def _ensure_agentfind_service(timeout: float = 18.0) -> bool:
    """跳转时 AgentFind 没在跑（例如只重启了驾驶舱没打开会话看板）就自动拉起并等它就绪。"""
    if _agentfind_alive():
        return True
    with _AF_AUTOSTART_LOCK:
        if _agentfind_alive():
            return True
        script = _agentfind_script_path()
        if not script:
            return False
        py = sys.executable or "python.exe"
        log_path = HOME / ".agentfind" / "agentfind.log"
        log_path.parent.mkdir(parents=True, exist_ok=True)
        flags = 0
        if os.name == "nt":
            # CREATE_NO_WINDOW | DETACHED_PROCESS：服务脱离卡片进程常驻，不被驾驶舱重启带走。
            flags = 0x08000000 | 0x00000008
        try:
            with log_path.open("ab") as logf:
                subprocess.Popen(
                    [py, "-I", "-B", "-u", "-X", "utf8", str(script), "--no-open"],
                    cwd=str(script.parent), stdin=subprocess.DEVNULL,
                    stdout=logf, stderr=logf, creationflags=flags, close_fds=True,
                )
        except OSError:
            return False
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            time.sleep(0.4)
            if _agentfind_alive():
                return True
        return False


def jump_to_agent(sid: str):
    """跳到对应的 Agent：复用 AgentFind 的 /api/open（能进会话的进会话，否则唤起应用）。"""
    sid = (sid or "").strip()
    if not sid:
        return {"ok": False, "error": "这条任务没有可跳转的会话"}
    def post_open(payload):
        req = urllib.request.Request(
            agentfind_base() + "/api/open",
            data=json.dumps(payload).encode("utf-8"),
            headers={"Content-Type": "application/json", "X-Requested-With": "agentfind"},
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=45) as r:
                return json.loads(r.read().decode("utf-8")), None
        except urllib.error.HTTPError as e:
            return None, f"AgentFind 返回 HTTP {e.code}"
        except (urllib.error.URLError, OSError, ValueError) as e:
            reason = getattr(e, "reason", e)
            if isinstance(reason, ConnectionRefusedError) or getattr(reason, "errno", None) in (10061, 111, 61):
                return None, "refused"
            # A timeout or broken response may follow a successful click. Never send it twice.
            return None, "未收到定位结果，已停止重试"

    body = {"sid": sid}
    if sid.startswith("trae-cn|"):
        body["level"] = "locate"  # Also works with the previous local service.
    data, err = post_open(body)
    if err == "refused" and _ensure_agentfind_service():
        data, err = post_open(body)
    if err:
        return {"ok": False, "error": "AgentFind 服务未响应" if err == "refused" else err}
    if not isinstance(data, dict):
        return {"ok": False, "error": "会话服务返回了无效结果"}
    if data.get("error") or not data.get("ok"):
        return {"ok": False, "error": data.get("error") or "未确认目标会话", "unverified": True}
    level = data.get("level")
    if data.get("unverified") or level in ("focus", "app") or (level == "locate" and not data.get("verified")):
        return {"ok": False, "unverified": True, "level": level,
                "error": data.get("text") if level == "focus" and data.get("unverified") else "仅打开应用，未确认目标会话"}
    return {"ok": True, "level": level, "verified": data.get("verified") is True,
            "text": data.get("text") or "已发送会话请求", "copy": ""}


def build_payload(days: int, *, force=False):
    now = time.time()
    # 0 表示仅查看全部卡片记录，包含超出源索引时间范围的历史条目。
    cards_only = days == 0
    days = 0 if cards_only else max(1, min(int(days or 7), MAX_WINDOW_DAYS))
    cutoff = 0 if cards_only else now - days * 86400
    tasks, sources, live = extract_all(now, force=force)
    index_ok = not any(x["id"] == "agentfind" and not x["ok"] for x in sources)
    state, cards = card_snapshot(live, now, index_ok, sources)
    # 卡片与便签墙复用同一个 ID 和状态。按最后活动时间找回旧会话里的新任务。
    blocked = {row["sid"] for row in state.get("cards", {}).values() if row.get("internal")}
    by_id = {} if cards_only else {t["id"]: t for t in tasks if t.get("session_sid") not in blocked}
    for tid, row in cards.items():
        item = _make_task("session", "card", row["text"], row["active_ts"], row["agent"], "",
                          row["project"], row["status"], row["sid"], row["session_title"])
        item["id"] = tid
        item["history"] = row.get("history") or []
        by_id[tid] = item
    tasks = by_id.values()
    overrides = state["overrides"]
    base = agentfind_base()
    out = []
    for t in tasks:
        if t["ts"] < cutoff:
            continue
        rec = overrides.get(t["id"]) or {}
        item = dict(t)
        item["agent"] = session_label(item.get("session_sid"), item.get("agent"))
        item["done"] = bool(rec.get("done"))
        item["ignored"] = bool(rec.get("ignored"))
        item["pinned"] = bool(rec.get("pinned"))
        item["manual"] = False
        item["url"] = base + "/?q=" + quote(t["search_q"]) if t["source"] == "session" else ""
        out.append(item)
    for m in state["manual"]:
        ts = float(m.get("ts") or 0)
        if ts < cutoff:
            continue
        rec = overrides.get(m.get("id")) or {}
        text = str(m.get("text") or "")
        out.append({
            "id": m.get("id"),
            "source": "manual",
            "kind": "manual",
            "text": text,
            "ts": ts,
            "day": m.get("day") or _day_of(ts),
            "agent": "我",
            "agent_id": "user",
            "project": "",
            "session_sid": "",
            "session_title": "",
            "status": "idle",
            "search_q": "",
            "url": "",
            "done": bool(rec.get("done")),
            "ignored": bool(rec.get("ignored")),
            "pinned": bool(rec.get("pinned")),
            "manual": True,
        })
    apply_order(out, overrides, now)

    counts = {}
    for item in out:
        counts[item["source"]] = counts.get(item["source"], 0) + 1
    src_out = []
    for s in sources:
        row = dict(s)
        row.pop("_internal", None)
        row["count"] = counts.get({"agentfind": "session"}.get(s["id"], s["id"]), 0)
        src_out.append(row)
    src_out.append({
        "id": "manual", "label": "手动便签", "ok": True,
        "count": counts.get("manual", 0), "note": "保存在本地 data/state.json",
    })

    today = _day_of(now)
    stats = {
        "total": len(out),
        "starred": sum(1 for x in out if x["pinned"] and not x["done"] and not x["ignored"]),
        "parked": sum(1 for x in out if x["parked"]),
        "later": sum(1 for x in out if x["snooze_until"]),
        "pending": sum(1 for x in out if not x["done"] and not x["ignored"]),
        "waiting": sum(1 for x in out if x["status"] == "waiting" and not x["done"] and not x["ignored"]),
        "review": sum(1 for x in out if x["status"] == "review" and not x["done"] and not x["ignored"]),
        "active": sum(1 for x in out if x["status"] in ("active", "running") and not x["done"] and not x["ignored"]),
        "done": sum(1 for x in out if x["done"]),
        "ignored": sum(1 for x in out if x["ignored"] and not x["done"]),
        "today": sum(1 for x in out if x["day"] == today),
    }
    return {
        "ok": True,
        "tasks": out,
        "sources": src_out,
        "stats": stats,
        "days": days,
        "generated_at": now,
        "agentfind_url": base,
    }


# ---------------------------------------------------------------- HTTP 服务


def _loopback(host: str) -> bool:
    return host in ("127.0.0.1", "localhost", "[::1]", "::1")


class Handler(BaseHTTPRequestHandler):
    server_version = "TaskNotes/1.0"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        pass

    def _send(self, code: int, body: bytes, ctype: str):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _json(self, obj, code: int = 200):
        self._send(code, json.dumps(obj, ensure_ascii=False).encode("utf-8"),
                   "application/json; charset=utf-8")

    def _host_ok(self) -> bool:
        host = (self.headers.get("Host") or "").split(":")[0]
        return _loopback(host)

    def do_GET(self):
        if not self._host_ok():
            return self._json({"ok": False, "error": "仅限本机访问"}, 403)
        u = urlparse(self.path)
        if u.path in ("/", "/index.html"):
            try:
                body = INDEX_HTML.read_bytes()
            except OSError:
                return self._json({"ok": False, "error": "缺少 index.html"}, 500)
            return self._send(200, body, "text/html; charset=utf-8")
        if u.path == "/api/health":
            return self._json({"ok": True, "service": "task-notes", "version": 1, "pid": os.getpid()})
        if u.path == "/api/tasks":
            q = parse_qs(u.query)
            try:
                days = int((q.get("days") or ["7"])[0])
            except ValueError:
                days = 7
            try:
                return self._json(build_payload(days))
            except Exception as e:  # noqa: BLE001 - 前端需要看到真实错误
                return self._json({"ok": False, "error": f"{type(e).__name__}: {e}"}, 500)
        if u.path == "/api/live":
            try:
                return self._json(live_payload())
            except Exception as e:  # noqa: BLE001
                return self._json({"ok": False, "error": f"{type(e).__name__}: {e}"}, 500)
        return self._json({"ok": False, "error": "not found"}, 404)

    def do_POST(self):
        if not self._host_ok():
            return self._json({"ok": False, "error": "仅限本机访问"}, 403)
        u = urlparse(self.path)
        if u.path not in ("/api/action", "/api/jump"):
            return self._json({"ok": False, "error": "not found"}, 404)
        origin = self.headers.get("Origin")
        if origin:
            o = urlparse(origin)
            if not _loopback(o.hostname or "") or o.port != self.server.server_port:
                return self._json({"ok": False, "error": "来源不受信任"}, 403)
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            length = 0
        if length <= 0 or length > 64 * 1024:
            return self._json({"ok": False, "error": "请求体无效"}, 400)
        try:
            payload = json.loads(self.rfile.read(length).decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            return self._json({"ok": False, "error": "JSON 解析失败"}, 400)
        if not isinstance(payload, dict):
            return self._json({"ok": False, "error": "请求体必须是对象"}, 400)
        if u.path == "/api/jump":
            result = jump_to_agent(str(payload.get("sid") or ""))
            return self._json(result, 200 if result.get("ok") else 400)
        try:
            result = apply_action(payload)
        except (OSError, ValueError) as e:
            return self._json({"ok": False, "error": f"保存失败：{e}"}, 500)
        return self._json(result, 200 if result.get("ok") else 400)
