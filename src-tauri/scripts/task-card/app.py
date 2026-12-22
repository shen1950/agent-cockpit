#!/usr/bin/env python3
"""任务便签 · 任务清单自动生成器（独立本地小应用，零第三方依赖）。

只读本机两个数据源，自动抽取「我发出的任务」：
  1. AgentFind 会话索引  ~/.agentfind/index.sqlite
     - 每个会话的首条有效用户消息（kind=first）
     - 会话中途明显的独立指令消息（kind=followup，每个会话至多 4 条）
     - 没有用户消息时退回会话标题（kind=title）
  2. agenthub 共同记忆  ~/.agenthub/memory.sqlite
     - dispatches 表（子 Agent 派工记录）
     - notes 表 kind='dispatch'（派工型记忆）

用户的勾选/忽略/置顶/手动便签保存在本目录 data/state.json，不写任何源库。
服务只监听 127.0.0.1。
"""
from __future__ import annotations

import argparse
import difflib
import hashlib
import json
import os
import re
import socket
import sqlite3
import threading
import time
import urllib.error
import urllib.request
import uuid
import webbrowser
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, quote, urlparse

HERE = Path(__file__).resolve().parent
HOME = Path.home()
AGENTFIND_DB = HOME / ".agentfind" / "index.sqlite"
AGENTFIND_PORT_FILE = HOME / ".agentfind" / "running.port"
AGENTHUB_DB = HOME / ".agenthub" / "memory.sqlite"
STATE_FILE = HERE / "data" / "state.json"
INDEX_HTML = HERE / "index.html"

MAX_WINDOW_DAYS = 90
MAX_FOLLOWUPS = 4
TEXT_LIMIT = 600
CACHE_TTL = 20.0
DEFAULT_PORT = 8793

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
    "trae-cn": "TraeWork CN",
    "qwenworkcn": "QwenWork",
    "dsh": "DSH",
    "antigravity": "Antigravity",
    "raccoon": "商汤小浣熊",
    "codebuddy": "CodeBuddy",
    "user": "我",
}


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
    """此刻是否算「进行中」：等你回复 / 进行中 / 空（不算）。"""
    if signal:
        kind, ts = signal
        if kind == "choice" and ts >= now - LIVE_WAITING_MAX_AGE:
            return "waiting"
        if kind == "running" and ts >= now - LIVE_RUNNING_MAX_AGE:
            return "running"
    if ended and ended >= now - LIVE_RECENT_MAX_AGE:
        return "running"
    if last_ts and last_ts >= now - LIVE_RECENT_MAX_AGE:
        return "running"
    return ""


def _extract_agentfind(cutoff: float, now: float):
    tasks = []
    live = []
    info = {"id": "agentfind", "label": "AgentFind 会话索引", "ok": False, "count": 0, "note": ""}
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
            if is_noise(t):
                continue
            ts = float(r["ts"] or 0)
            bucket = buckets.setdefault(sid, {"first": None, "followups": [], "last": None, "live": None})
            bucket["last"] = (t, ts)  # 按 seq 顺序扫描，最后一次赋值即该会话最新指令
            if bucket["first"] is None:
                bucket["first"] = (t, ts)
                bucket["live"] = (t, ts)
            elif looks_like_followup(t):
                # 「正在进行」行取最近一条像任务的指令；短回复/追问不顶掉任务描述
                bucket["live"] = (t, ts)
                if len(bucket["followups"]) < MAX_FOLLOWUPS:
                    if not similar(t, bucket["first"][0]) and not any(
                        similar(t, f[0]) for f in bucket["followups"]
                    ):
                        bucket["followups"].append((t, ts))

        for sid, s in sessions.items():
            label = s["label"] or s["source"] or "Agent"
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

            # 「此刻正在进行」：每个会话只出一行，取最近一条像任务的用户指令（没有就用会话标题）
            if bucket:
                last = bucket.get("live") or bucket.get("last")
            else:
                last = None
            last_text, last_ts = last if last else ("", 0.0)
            if not last_text:
                last_text, last_ts = title, started
            live_state = _live_status(signal, ended, last_ts, now)
            if live_state and last_text and not is_noise(last_text):
                src_file = str(s["src_file"] or "")
                base_name = Path(src_file).name if src_file else ""
                # TraeWork 每个回合记成一条 session，但同一场对话共用同一个 session_memory 文件
                group = src_file if base_name.startswith("session_memory_") else sid
                live.append({
                    "id": _make_id("session", sid, last_text),
                    "sid": sid,
                    "group": group,
                    "text": last_text,
                    "agent": label,
                    "project": project,
                    "session_title": title,
                    "status": live_state,
                    "ts": last_ts or started,
                    "active_ts": max(last_ts or 0.0, ended, signal[1] if signal else 0.0),
                })

        # 同一场对话只留最新一条；不同会话但任务文本相同（重复开的会话）也只留最新一条
        by_group = {}
        for row in live:
            g = row.pop("group", row["sid"])
            cur = by_group.get(g)
            if cur is None or (row["active_ts"], row["ts"]) > (cur["active_ts"], cur["ts"]):
                by_group[g] = row
        merged_live = []
        seen_text = set()
        for row in sorted(by_group.values(), key=lambda r: (-r["active_ts"], -r["ts"])):
            key = norm_key(row["text"])
            if key and key in seen_text:
                continue
            if key:
                seen_text.add(key)
            merged_live.append(row)
        live = merged_live
        info["ok"] = True
        info["note"] = f"{len(sessions)} 个会话"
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


def extract_all(now: float):
    with _CACHE_LOCK:
        if _CACHE["tasks"] and now - _CACHE["at"] < CACHE_TTL:
            return _CACHE["tasks"], _CACHE["sources"], _CACHE["live"]
    cutoff = now - MAX_WINDOW_DAYS * 86400
    session_tasks, af_info, live_rows = _extract_agentfind(cutoff, now)
    dispatch_tasks, memory_tasks, d_info, m_info = _extract_agenthub(cutoff)

    # 全局去重：会话 > 派工 > 共同记忆，先到先得
    seen = {}
    merged = []
    for t in session_tasks + dispatch_tasks + memory_tasks:
        key = norm_key(t["text"])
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
    except (OSError, ValueError):
        data = {}
    if not isinstance(data, dict):
        data = {}
    if not isinstance(data.get("overrides"), dict):
        data["overrides"] = {}
    if not isinstance(data.get("manual"), list):
        data["manual"] = []
    data["version"] = 1
    return data


def save_state(state):
    STATE_FILE.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE_FILE.with_name(f"state.{os.getpid()}.tmp")
    tmp.write_text(json.dumps(state, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, STATE_FILE)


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
        elif op in ("done", "undone", "ignore", "unignore", "pin", "unpin"):
            if not tid:
                return {"ok": False, "error": "缺少任务 ID"}
            field = {
                "done": "done", "undone": "done",
                "ignore": "ignored", "unignore": "ignored",
                "pin": "pinned", "unpin": "pinned",
            }[op]
            rec = overrides.setdefault(tid, {})
            rec[field] = op in ("done", "ignore", "pin")
            if field == "done" and rec[field]:
                rec["done_at"] = time.time()
            if not any(rec.get(k) for k in ("done", "ignored", "pinned")):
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


def live_payload():
    """此刻正在进行的任务：每个活跃会话一行（等你回复 / 进行中），加上未完成的手动便签。"""
    now = time.time()
    _, _, live_rows = extract_all(now)
    state = load_state()
    overrides = state["overrides"]
    base = agentfind_base()
    out = []
    for r in live_rows:
        rec = overrides.get(r["id"]) or {}
        if rec.get("done") or rec.get("ignored"):
            continue
        item = dict(r)
        item["done"] = False
        item["ignored"] = False
        item["manual"] = False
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
    out.sort(key=lambda x: (0 if x["status"] == "waiting" else 1, -x["active_ts"], -x["ts"]))
    return {
        "ok": True,
        "tasks": out,
        "count": len(out),
        "waiting": sum(1 for x in out if x["status"] == "waiting"),
        "running": sum(1 for x in out if x["status"] == "running"),
        "generated_at": now,
        "agentfind_url": base,
    }


def jump_to_agent(sid: str):
    """跳到对应的 Agent：复用 AgentFind 的 /api/open（能进会话的进会话，否则唤起应用）。"""
    sid = (sid or "").strip()
    if not sid:
        return {"ok": False, "error": "这条任务没有可跳转的会话"}
    req = urllib.request.Request(
        agentfind_base() + "/api/open",
        data=json.dumps({"sid": sid}).encode("utf-8"),
        headers={"Content-Type": "application/json", "X-Requested-With": "agentfind"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=8) as r:
            data = json.loads(r.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        return {"ok": False, "error": f"AgentFind 返回 HTTP {e.code}"}
    except (urllib.error.URLError, OSError, ValueError) as e:
        return {"ok": False, "error": f"AgentFind 服务未响应：{e}"}
    if isinstance(data, dict) and data.get("error"):
        return {"ok": False, "error": str(data["error"])}
    return {
        "ok": True,
        "level": data.get("level", ""),
        "text": data.get("text", "已跳到 Agent"),
        "copy": data.get("copy", ""),
    }


def build_payload(days: int):
    now = time.time()
    days = max(1, min(int(days or 7), MAX_WINDOW_DAYS))
    cutoff = now - days * 86400
    tasks, sources, _ = extract_all(now)
    state = load_state()
    overrides = state["overrides"]
    base = agentfind_base()
    out = []
    for t in tasks:
        if t["ts"] < cutoff:
            continue
        rec = overrides.get(t["id"]) or {}
        item = dict(t)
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
    out.sort(key=lambda x: (-(1 if x["pinned"] else 0), -x["ts"]))

    counts = {}
    for item in out:
        counts[item["source"]] = counts.get(item["source"], 0) + 1
    src_out = []
    for s in sources:
        row = dict(s)
        row["count"] = counts.get({"agentfind": "session"}.get(s["id"], s["id"]), 0)
        src_out.append(row)
    src_out.append({
        "id": "manual", "label": "手动便签", "ok": True,
        "count": counts.get("manual", 0), "note": "保存在本地 data/state.json",
    })

    today = _day_of(now)
    stats = {
        "total": len(out),
        "pending": sum(1 for x in out if not x["done"] and not x["ignored"]),
        "waiting": sum(1 for x in out if x["status"] == "waiting" and not x["done"] and not x["ignored"]),
        "active": sum(1 for x in out if x["status"] == "active" and not x["done"] and not x["ignored"]),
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
        except OSError as e:
            return self._json({"ok": False, "error": f"保存失败：{e}"}, 500)
        return self._json(result, 200 if result.get("ok") else 400)


def _existing_service(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.4) as s:
            s.sendall(f"GET /api/health HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode())
            data = s.recv(512)
            return b"task-notes" in data
    except OSError:
        return False


def main():
    ap = argparse.ArgumentParser(description="任务便签 · 本地任务清单自动生成器")
    ap.add_argument("--port", type=int, default=int(os.environ.get("TASK_NOTES_PORT", DEFAULT_PORT)))
    ap.add_argument("--no-open", action="store_true", help="启动后不自动打开浏览器")
    ap.add_argument("--dump", type=int, default=0, metavar="DAYS",
                    help="只在终端打印抽取结果摘要后退出")
    ap.add_argument("--dump-live", action="store_true", help="只打印此刻正在进行的任务后退出")
    args = ap.parse_args()

    if args.dump_live:
        payload = live_payload()
        print(f"此刻正在进行 {payload['count']} 条（等你回复 {payload['waiting']} · 进行中 {payload['running']}）")
        for t in payload["tasks"]:
            print(f"  - [{t['status']:7s} {t['agent']} · {t['project']}] {t['text'][:90]}  (sid={t['sid']})")
        return

    if args.dump:
        payload = build_payload(args.dump)
        print(f"窗口 {payload['days']} 天 · 共 {payload['stats']['total']} 条任务 · "
              f"待处理 {payload['stats']['pending']} · 等你回复 {payload['stats']['waiting']}")
        for s in payload["sources"]:
            print(f"  [{s['label']}] ok={s['ok']} count={s['count']} {s['note']}")
        by_kind = {}
        for t in payload["tasks"]:
            by_kind[t["source"] + "/" + t["kind"]] = by_kind.get(t["source"] + "/" + t["kind"], 0) + 1
        print("  类型分布:", json.dumps(by_kind, ensure_ascii=False))
        for t in payload["tasks"][: int(os.environ.get("TASK_NOTES_DUMP_N", "25"))]:
            print(f"  - [{t['day']} {t['source']}/{t['kind']} {t['agent']} {t['status']}] "
                  f"{t['text'][:100]}")
        return

    port = args.port
    for candidate in range(args.port, args.port + 20):
        if _existing_service(candidate):
            url = f"http://127.0.0.1:{candidate}/"
            print(f"任务便签已在运行 → {url}")
            if not args.no_open:
                webbrowser.open(url)
            return
        try:
            server = ThreadingHTTPServer(("127.0.0.1", candidate), Handler)
            port = candidate
            break
        except OSError:
            continue
    else:
        print("没有可用端口（%d-%d 都被占用）" % (args.port, args.port + 19))
        raise SystemExit(1)

    url = f"http://127.0.0.1:{port}/"
    print(f"任务便签已启动 → {url}  （Ctrl+C 或关闭窗口停止）")
    if not args.no_open:
        threading.Timer(0.5, lambda: webbrowser.open(url)).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n已停止")
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
