#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AgentFind —— 本机多 Agent 对话全局检索。

线索进（关键词 / 产物文件名 / 项目名 / 日期），出「什么时候 · 哪个产品 · 哪个项目 · 哪个对话」。

用法:
    agentfind                     刷新索引，起本地网页并打开浏览器
    agentfind 锂电池 RUL           同上，搜索框预填关键词
    agentfind --status            打印各数据源会话数与索引状态
    agentfind --rebuild           全量重建索引
    agentfind --cli 关键词         终端里直接搜，不起服务
    agentfind --port 9000 --no-open

只读扫描各 Agent 的本地记录，不修改任何原始文件。索引落在 ~/.agentfind/index.sqlite。
"""
from __future__ import annotations

import argparse
import ctypes
from ctypes import wintypes as wt
import hashlib
import importlib.util
import json
import os
import re
import sqlite3
import subprocess
import sys
import threading
import time
import webbrowser
from dataclasses import dataclass, field
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, quote, unquote, urlparse
from urllib.request import build_opener, ProxyHandler

# 自己调自己的 127.0.0.1 接口必须绕过系统代理：Windows 上 urllib 不认 ProxyOverride 里的
# "127.*"/"<local>"，开着 Clash 这类本地代理时请求会被丢给代理，直接挂住或误判"服务已在运行"。
LOCAL_OPENER = build_opener(ProxyHandler({}))


def local_open(url, timeout=60):
    return LOCAL_OPENER.open(url, timeout=timeout)

HOME = Path.home()
APP_DIR = Path(os.environ.get("AGENTFIND_HOME") or (HOME / ".agentfind"))
DB_PATH = APP_DIR / "index.sqlite"
LOG_PATH = APP_DIR / "agentfind.log"
PORT_FILE = APP_DIR / "running.port"
# 8765 已经让出去了：qwenwork-bridge（驾驶舱的千问办公反代）默认端口就是它，
# 两边都写死 8765 时谁先起谁赢，输的那个还察觉不到。
DEFAULT_PORT = int(os.environ.get("AGENTFIND_PORT", 8790))
PORT_SPAN = 10            # 首选口被影子绑定时往后试几个
VERIFY_TRIES = 3          # 自证探活：每个候选端口探几次
VERIFY_TIMEOUT = 6        # 秒，单次探活的超时（首次 /api/meta 冷启动实测 2.9s）

MAX_MSG_CHARS = 20000   # 单条消息入库上限
TRIGRAM_MIN = 3         # fts5 trigram 分词器要求的最短子串长度
IDX_LOCK = threading.RLock()


class _NoLock:
    """读路径用的空锁。SQLite 开了 WAL，"一写多读"本来就允许并发，
    让查询排在首轮约 20s 的扫描后面，是"每次刚打开都卡半天"的真正原因。
    写路径（refresh / rebuild）仍然用 IDX_LOCK 独占。"""

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


NO_LOCK = _NoLock()


def _script_fingerprint():
    """FNV-1a over this file's bytes. The desktop launcher compares it before
    reusing a live service, so a leftover older build cannot keep serving a
    stale UI. Must stay byte-identical to script_fingerprint() in agentfind.rs."""
    h = 0xcbf29ce484222325
    components = (Path(__file__), Path(__file__).with_name("wordcloud_core.py"))
    for component in components:
        for b in component.read_bytes() if component.exists() else b"":
            h = ((h ^ b) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return f"{h:016x}"


SCRIPT_FINGERPRINT = _script_fingerprint()
SESSIONS_CONTRACT = 2 if Path(__file__).with_name("wordcloud_core.py").is_file() else 0
_WORDCLOUD_MODULE = None
_WORDCLOUD_IMPORT_LOCK = threading.Lock()


def conversation_wordcloud(params):
    """Load the bundled offline analyzer by path, including under Python -I."""
    global _WORDCLOUD_MODULE
    with _WORDCLOUD_IMPORT_LOCK:
        if _WORDCLOUD_MODULE is None:
            path = Path(__file__).with_name("wordcloud_core.py")
            if not path.is_file():
                raise RuntimeError("本地词云组件缺失，请更新驾驶舱后重新连接会话看板。")
            spec = importlib.util.spec_from_file_location("agentfind_wordcloud_core", path)
            module = importlib.util.module_from_spec(spec)
            sys.modules[spec.name] = module
            spec.loader.exec_module(module)
            _WORDCLOUD_MODULE = module
    return _WORDCLOUD_MODULE.query(DB_PATH, params)


# --------------------------------------------------------------------------
# 运行环境
# --------------------------------------------------------------------------

def attach_log():
    """pythonw / 快捷方式启动时没有控制台，sys.stdout 是 None，print 会直接崩。"""
    if getattr(sys, "frozen", False) or sys.stdout is None or sys.stderr is None:
        try:
            APP_DIR.mkdir(parents=True, exist_ok=True)
            stream = open(LOG_PATH, "a", encoding="utf-8", buffering=1)
        except OSError:
            stream = open(os.devnull, "w", encoding="utf-8")
        sys.stdout = sys.stderr = stream


def _identity_at(port, timeout=3.0):
    """轻量身份接口：不碰数据库。自证/探活都走它——/api/meta 要现算 overview()，
    索引库大或出错时慢到超时甚至回 500，曾把归我们的好端口误判成"影子绑定"、
    漂完 10 口进程自杀（2026-11-19 实录：overview 里一处 NameError 就放倒了整个服务）。"""
    try:
        with local_open(f"http://127.0.0.1:{port}/api/agentfind", timeout=timeout) as r:
            info = json.loads(r.read().decode("utf-8"))
        return info if isinstance(info, dict) and info.get("service") == "AgentFind" else None
    except Exception:
        return None


def already_running(port):
    """本机端口上已有 AgentFind 在跑就返回 True（避免重复启动去抢同一个端口）。"""
    for _ in range(2):
        if _identity_at(port):
            return True
    return False


def is_me_running(port):
    """端口上应答的确实是**本进程**。

    Windows 上 allow_reuse_address 允许两个进程绑同一个端口，先绑的那个才收得到请求，
    所以 bind() 成功不等于抢到端口。2026-10-29 实录：qwenwork-bridge 先占了 8765，
    agentfind 影子绑在同一个口上，进程活着、端口"在听"、一个请求都收不到，
    桌面启动器探到的是桥的 404，于是弹"等了 12 秒服务端口还是没响应"。
    """
    for attempt in range(VERIFY_TRIES):
        info = _identity_at(port, timeout=VERIFY_TIMEOUT)
        if info and info.get("pid") == os.getpid():
            return True
        if attempt < VERIFY_TRIES - 1:
            time.sleep(0.3)
    return False


def read_port_file():
    try:
        p = int(PORT_FILE.read_text(encoding="ascii").strip())
    except (OSError, ValueError):
        return None
    return p if 1024 <= p <= 65535 else None


def write_port_file(port):
    try:
        PORT_FILE.write_text(f"{port}\n", encoding="ascii")
    except OSError:
        pass


# --------------------------------------------------------------------------
# 时间 / 文本
# --------------------------------------------------------------------------

def to_epoch(v):
    """各种时间戳表示统一成 epoch 秒。"""
    if v is None or v == "":
        return None
    if isinstance(v, (int, float)):
        return v / 1000.0 if v > 1e11 else float(v)
    if isinstance(v, str):
        try:
            return datetime.fromisoformat(v.strip().replace("Z", "+00:00")).timestamp()
        except ValueError:
            return None
    return None


def day_of(ts):
    return datetime.fromtimestamp(ts).strftime("%Y-%m-%d") if ts else ""


def fmt_time(ts):
    if not ts:
        return "时间未知"
    return datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M")


BLOCK_TAG = re.compile(
    r"<(system-reminder|command-name|command-message|command-args|local-command-stdout|"
    r"local-command-stderr|user-prompt-submit-hook|task-notification|environment_context"
    r"|available-skills)(?:\s[^>]*)?>"
    r".*?</\1>", re.S)

PATH_RE = re.compile(
    r"[A-Za-z]:[\\/][^\s\"'`<>|]{2,200}"
    r"|/(?:Users|home|mnt|opt|var|srv|workspace|Claude|data|D)/[^\s\"'`<>|]{2,200}")

PATH_START = re.compile(r"^(?:[A-Za-z]:[\\/]|/(?:Users|home|mnt|opt|var|srv|workspace|Claude|data)/)")


KEEP_INNER = re.compile(r"</?(user_query|local-command-caveat|user_prompt)(?:\s[^>]*)?>")


def clean_text(s):
    if not s:
        return ""
    s = BLOCK_TAG.sub(" ", str(s))
    s = KEEP_INNER.sub("", s)
    s = s.replace("\r\n", "\n")
    s = re.sub(r"[ \t]+", " ", s)
    s = re.sub(r"\n{3,}", "\n\n", s)
    return s.strip()


def norm_path(p):
    """规整成可信路径，不像路径或太短就丢弃。"""
    if not isinstance(p, str):
        return None
    p = p.strip().strip("\"'<>(),;，。；、").replace("\\\\", "\\")
    p = re.sub(r"[\\/]$", "", p)
    if len(p) < 5 or "\n" in p or not PATH_START.match(p):
        return None
    return p


def collect_paths(obj, sink):
    """从工具调用参数里递归抓文件路径。"""
    if isinstance(obj, dict):
        for k, v in obj.items():
            if isinstance(v, str):
                if re.search(r"path|file|filename|directory|target|output", k, re.I):
                    np = norm_path(v)
                    if np:
                        sink.add(np)
            elif isinstance(v, (dict, list)):
                collect_paths(v, sink)
    elif isinstance(obj, list):
        for it in obj:
            if isinstance(it, str):
                np = norm_path(it)
                if np:
                    sink.add(np)
            else:
                collect_paths(it, sink)


def paths_in_text(text, sink):
    for m in PATH_RE.finditer(text or ""):
        np = norm_path(m.group(0))
        if np:
            sink.add(np)


NOISE_PREFIX = ("Caveat:", "This request must be fulfilled using",
                "Target file this round:",              # QwenWork CN 每轮注入的记忆上下文
                "The following is the Codex agent history",  # Codex 审批提示
                "User explicitly selected MCP server")

# 取标题时要跳过的包装行：Codex 转写边界（>>> TRANSCRIPT START）、分隔线、成对标签行。
TITLE_SKIP = re.compile(r"^\s*(>{3}|<\s*/?\w|[-=*_~]{3,}\s*$)")

# 2026-11-03：同一工作区的所有 Codex 会话都被取成 "AGENTS.md instructions for ..."。
# 病根：Codex 每场把工作区 AGENTS.md 包在第一条 user 消息里（<INSTRUCTIONS> 块），
# 老逻辑只跳"行"不跳"块"，块的正文行照样被当标题。改成块级跳过 + 标记行黑名单。
TITLE_BLOCK_TAGS = {
    "instructions", "user_instructions", "environment_context", "turn_context",
    "user_action", "user_actions", "system_warning", "permissions_input",
    "persisted-file", "persisted_file", "ide_opened_file", "ide_selection",
    "task_notification", "approval_request", "recommended_plugins",
}
TITLE_NOISE = (
    "agents.md instructions",                # Codex 注入的 AGENTS.md 抬头（有/无路径变体都盖住）
    "files mentioned by the user",           # 附件清单抬头（含 ## 变体，先剥 # 再比对）
    "my request:",                           # Codex 标记行本身（取标记后面的内容）
    "distinguish instructions in attached documents",
    "image attachment:",                     # 附件元数据行
    "the user opened the file",              # IDE 状态注入
)
# 老式转写把每轮标成 "[1] user:"，这种行也不配做标题
TITLE_ROLE_PREFIX = re.compile(r"^\[\d*\]\s*(user|assistant)\s*[:：]", re.I)
# 注意：这里必须全小写——比对处是 plain.lower().startswith(TITLE_NOISE)。
# 2026-11-03 首次上线时第一条写成 "AGENTS.md..."（大写），永远匹配不上，
# 130 场 Codex 会话的标题没换掉，就是它。
TITLE_PATHY = re.compile(
    r"^([A-Za-z]:[\\/][^\s]*|/{1,2}[\w.-]+(/\S*)*|\S*clipboard[-_]\S*)$", re.I)
_TITLE_TAG = re.compile(r"^<\s*(\w[\w.-]*)[^<>]*>$")


def _title_tag_close(tag):
    return re.compile(rf"^</\s*{re.escape(tag)}\s*>$", re.I)


def _title_from_user(text):
    """从一条 user 消息里挑第一行"真话"做标题候选。

    <INSTRUCTIONS> 这类成对标签块整段跳过；"## My request:" 后面的内容才是
    Codex 用户亲手打的话，优先取那里；文件路径行、附件元数据行都不配做标题。
    """
    body = text
    marker = "## My request:"
    i = body.find(marker)
    if i >= 0:
        body = body[i + len(marker):]
    in_block = None
    for line in body.split("\n"):
        s = line.strip()
        if in_block is not None:
            if _title_tag_close(in_block).match(s):
                in_block = None
            continue
        m = _TITLE_TAG.match(s)
        if m:
            tag = m.group(1).lower()
            if tag in TITLE_BLOCK_TAGS and not _title_tag_close(tag).match(s):
                in_block = tag
            continue
        plain = re.sub(r"^#+\s*", "", s)
        if not plain or TITLE_SKIP.match(plain):
            continue
        low = plain.lower()
        if low.startswith(TITLE_NOISE) or TITLE_PATHY.match(plain) \
                or TITLE_ROLE_PREFIX.match(plain):
            continue
        return plain
    return ""


def is_system_prompt(raw):
    """整段产品自带 system prompt，不是用户内容。"""
    return len(raw) > 4000 and raw.lstrip().startswith(("You are", "Your task",
                                                        "You will", "## Rules", "# Personality"))


# --------------------------------------------------------------------------
# 解析结果
# --------------------------------------------------------------------------

@dataclass
class Parsed:
    sid: str
    source: str
    label: str
    src_file: str
    project: str = ""
    title: str = ""
    started: float | None = None
    ended: float | None = None
    branch: str = ""
    models: set = field(default_factory=set)
    messages: list = field(default_factory=list)   # (ts, role, text)
    artifacts: set = field(default_factory=set)
    auto: int = 0      # 1 = 产品自己的自动任务（一场里连一条 user/summary 都没有）

    signal: tuple | None = None  # (timestamp, kind, summary, tool call id)

    def add(self, ts, role, text):
        text = clean_text(text)
        if not text:
            return
        if ts:
            if self.started is None or ts < self.started:
                self.started = ts
            if self.ended is None or ts > self.ended:
                self.ended = ts
        self.messages.append((ts, role, text[:MAX_MSG_CHARS]))

    def finish(self):
        if not self.title:
            for _ts, role, text in self.messages:
                if role != "user":
                    continue
                pick = _title_from_user(text)
                if pick:
                    self.title = pick[:160]
                    break
        if not any(role in ("user", "summary") for _ts, role, _text in self.messages):
            self.auto = 1
        return self


def read_lines(path: Path):
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as fh:
            for line in fh:
                if line.strip():
                    yield line
    except OSError:
        return


# --------------------------------------------------------------------------
# 数据源
# --------------------------------------------------------------------------

TRAE_SOURCE = "trae-cn"
TRAE_LABEL = "TraeCN"

DISPLAY_NAMES = {TRAE_SOURCE: TRAE_LABEL, ".catpaw": "妙手", ".meituan-catpaw": "妙手", ".qoder": "Qoder",
                 "dsh": "DeepSeek Harness", ".workbuddy-ai": "WorkBuddy AI", ".codebuddy": "CodeBuddy",
                 ".qwenworkcn": "千问办公", "opencode": "OpenCode"}


NAMED_CLAUDE = [
    (".qoder-cn", "Qoder CN"),
    (".qoder", "Qoder"),
    (".claude", "Claude Code"),
    (".catpaw", "妙手"),
    (".meituan-catpaw", "妙手"),
    (".openclaw", "OpenClaw"),
    (".workbuddy", "WorkBuddy"),
    (".qwenworkcn", "QwenWork CN"),
]

# 本机装了但记录格式还没解析的：页面上要如实告诉用户，免得以为没聊过
# 豆包 2026-12-12 实测：**网页版**对话正文在服务端，本机只有加密的空壳；
# 但**本地 Agent 模式**（agent_mode）是对话明文，已经能索引到（见 parse_doubao_trajectory）。
# 所以这里说的是「网页版聊天」这一半。
UNCOVERED = ["Cursor（正文存服务器端，本机只有空壳）",
             "豆包网页版聊天（正文存服务器端，本机只有空壳）",
             "Qoder IDE 侧边栏对话"]

# 已确认不是 Agent 对话记录的目录：Chromium 浏览器 profile / 控制台数据，没有可检索的
# 对话正文。列出来不是为了提示「没解析器」，而是让用户知道这些目录已经被看过并确认无对话。
KNOWN_NO_CHAT_DIRS = ["ClientSettings", "agent-browser", "agent-cockpit", "ichat"]
KNOWN_NO_CHAT = {"clientsettings", "agentbrowser", "agentcockpit", "ichat"}

# AgentCockpit src-tauri/src/registry.rs 里 curated 的全部 Agent（2026-12-13 对齐，共 35 个）。
# ① discover_sources() 拿它给有数据的 Agent 挂数据根目录；② overview() 拿它把
# 没装/没聊过的产品也列出来（显示 0 场）——用户一眼能分辨「装了但没记录」和「没装」。
# 这份清单是**手工快照**，不会自动跟 registry.rs 同步；改 registry.rs 时要一起改这里
# （tests/agentfind-doubao.test.py 会比对差集，漏掉就报错）。
AGENT_REGISTRY = [
    ("qoder", "Qoder"), ("qoder-cn", "Qoder CN"), ("qoder-cn-ide", "Qoder CN IDE"),
    ("workbuddy", "WorkBuddy"), ("workbuddy-intl", "WorkBuddy AI"),
    ("astudio", "AStudio"), ("minimax", "MiniMax Code"), ("traework-cn", "TRAE CN"),
    ("zcode", "ZCode"), ("qwenwork", "千问办公"), ("catpaw", "妙手"),
    ("dsh", "DeepSeek Harness"), ("marvis", "Marvis"), ("xiaomi-mimo", "Xiaomi MiMo"),
    ("opencode", "OpenCode"), ("codex", "Codex CLI"), ("codex-desktop", "ChatGPT"),
    ("claude", "Claude Code CLI"), ("claude-desktop", "Claude 桌面版"),
    ("antigravity", "Antigravity"), ("antigravity-ide", "Antigravity IDE"),
    ("coze", "Coze"), ("cursor", "Cursor"), ("doubao", "豆包"),
    ("kiro", "Kiro"), ("windsurf", "Windsurf"), ("github-copilot", "GitHub Copilot"),
    ("zed", "Zed"), ("grok", "Grok Bot"), ("codebuddy", "CodeBuddy"),
    ("codebuddy-cn", "CodeBuddy CN"), ("trae", "Trae"), ("trae-solo", "TRAE SOLO"),
    ("trae-solo-cn", "TRAE SOLO CN"), ("raccoon", "商汤小浣熊"),
    ("officeplus-agent", "OfficePLUS AI 助手"), ("bohrium", "玻尔·科学空间"),
]

# registry id → AgentFind 的 source id。已有本地数据的沿用现成 source（含 DB 里的计数），
# 没有的用 registry id 新建。
REGISTRY_MAP = {
    "qoder": ".qoder", "qoder-cn": ".qoder-cn", "qoder-cn-ide": "qoder-cn-ide",
    "workbuddy": ".workbuddy", "workbuddy-intl": ".workbuddy-ai",
    "astudio": "astudio", "minimax": "minimax", "traework-cn": TRAE_SOURCE,
    "zcode": "zcode", "qwenwork": ".qwenworkcn", "catpaw": ".catpaw",
    "dsh": "dsh", "marvis": "marvis", "xiaomi-mimo": "xiaomi-mimo",
    "opencode": "opencode", "codex": "codex", "codex-desktop": "codex-desktop",
    "claude": ".claude", "claude-desktop": "claude-desktop",
    "antigravity": "antigravity", "antigravity-ide": "antigravity-ide",
    "coze": "coze", "cursor": "cursor", "doubao": "doubao",
    "kiro": "kiro", "windsurf": "windsurf", "github-copilot": "vscode-copilot",
    "zed": "zed", "grok": "grok", "codebuddy": ".codebuddy",
    "codebuddy-cn": "codebuddy-cn", "trae": "trae", "trae-solo": "trae-solo",
    "trae-solo-cn": "trae-solo-cn", "raccoon": "raccoon",
    "officeplus-agent": "officeplus-agent", "bohrium": "bohrium",
}

WAL_AWARE_FILES = {"local-chat.sqlite3"}

SKIP_DIRS = {"node_modules", ".git", "vendor_imports", "backups_state", "skills", "plugins"}
SCAN_SKIP = {".agents", ".cache", ".config", ".local", ".npm", ".cargo", ".conda", ".android"}


def pretty(dirname: str) -> str:
    name = dirname.lstrip(".") or "unknown"
    return re.sub(r"[-_]+", " ", name).strip().title() or name


def _profile_override(app_id: str):
    """档案被搬到别处时（走 `--client-profile` 启动的产品，如商汤小浣熊），驾驶舱在
    `profile-overrides.json` 里记着当前真实位置。这里必须跟着读——否则数据源还指着
    已经搬走的旧目录，这个 Agent 会从界面上直接消失，而且不报错。"""
    root = Path(os.environ.get("AGENT_COCKPIT_HOME") or (HOME / ".agent-cockpit"))
    try:
        table = json.loads((root / "profile-overrides.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    raw = table.get(app_id) if isinstance(table, dict) else None
    if not isinstance(raw, str) or not raw.strip():
        return None
    p = Path(raw.strip())
    # 相对路径不认；目录不存在的覆盖值是过期配置，也别跟着走
    return p if p.is_absolute() and p.is_dir() else None


def _raccoon_databases():
    profile = _profile_override("raccoon")
    if profile:
        return [profile / "user-data/local-chat.sqlite3"]
    roaming = Path(os.environ.get("APPDATA", "")) / "office-raccoon"
    candidates = (HOME / ".office-raccoon/user-data/local-chat.sqlite3",
                  roaming / "user-data/local-chat.sqlite3", roaming / "local-chat.sqlite3")
    return next(([db] for db in candidates if db.is_file()), [])


def _doubao_sessions_root():
    """豆包本地 Agent 模式的会话根目录。

    装在 %LOCALAPPDATA%\\Doubao（Chromium 档案），Agent 模式在
    User Data\\Default\\.doubao\\agent_mode\\workspace\\.sessions\\<会话id>\\。
    路径变了（换版本、换安装目录）就返回空，来源照样列出来，只是 0 场。
    """
    local = os.environ.get("LOCALAPPDATA", "")
    if not local:
        return Path(os.environ.get("TEMP", "")) / "__no_doubao__"
    return (Path(local) / "Doubao/User Data/Default/.doubao/agent_mode/workspace/.sessions")


def discover_sources():
    """[(source_id, label, kind, [root, ...])]，kind ∈ claude_jsonl | codex_jsonl | opencode_db | trae_memory | copilot_db"""
    out, known = [], set()

    def add(sid, label, kind, roots):
        if kind != "raccoon_sqlite":
            roots = [r for r in roots if Path(r).exists()]
        if roots and sid not in known:
            known.add(sid)
            out.append((sid, DISPLAY_NAMES.get(sid, label), kind, roots))

    for dname, label in NAMED_CLAUDE:
        root = HOME / dname
        add(dname, label, "claude_jsonl", [root / "projects", *sorted(root.glob("*/projects"))])

    # 新装 Agent 只要沿用 ~/.xxx/projects/<项目>/<会话>.jsonl 就自动纳入
    try:
        children = sorted(c for c in HOME.iterdir()
                          if c.is_dir() and c.name.startswith(".") and c.name not in SCAN_SKIP)
    except OSError:
        children = []
    for child in children:
        if child.name in known:
            continue
        prj = child / "projects"
        if prj.is_dir() and any(prj.glob("*/*.jsonl")):
            add(child.name, pretty(child.name), "claude_jsonl", [prj])

    codex = HOME / ".codex"
    add("codex", "Codex", "codex_jsonl", [codex / "sessions", codex / "archived_sessions"])
    add("opencode", "opencode", "opencode_db", [HOME / ".local/share/opencode/opencode.db"])
    add("zcode", "ZCode", "opencode_db", [HOME / ".zcode/cli/db/db.sqlite"])
    add(TRAE_SOURCE, TRAE_LABEL, "trae_memory", [HOME / ".trae-cn/memory/projects"])
    add("vscode-copilot", "VS Code Copilot", "copilot_db",
        [HOME / "AppData/Roaming/Code/User/globalStorage/github.copilot-chat"])
    add("dsh", "DeepSeek Harness", "dsh_jsonl_zst", [HOME / ".dsh/sessions"])

    # AStudio（Acode / 科大讯飞星辰）：rollout JSONL 在 acode-home-overlay/sessions/
    astudio_home = os.environ.get("AGENTFIND_ASTUDIO_HOME")
    if not astudio_home:
        # 独立版没有驾驶舱注入的环境变量：先在各个盘下找这个已知布局（安装盘由用户选，
        # 不能写死盘符），再落 LOCALAPPDATA 默认位。
        rel = Path("Artificial_Intelligence/AStudio Data/acode-home-overlay/sessions")
        for drive in ("D", "E", "F", "G", "C"):
            cand = Path(drive + ":/") / rel
            if cand.exists():
                astudio_home = str(cand)
                break
        if not astudio_home:
            local = os.environ.get("LOCALAPPDATA", "")
            if local:
                astudio_home = str(Path(local) / "Programs/AStudio Data/acode-home-overlay/sessions")
    if astudio_home:
        add("astudio", "AStudio", "astudio_rollout", [Path(astudio_home)])

    # ---- AgentCockpit registry 的 Agent：有数据根目录的照常扫，没数据的留给 overview 补 0 场 ----
    APPDATA = Path(os.environ.get("APPDATA", ""))
    agent_roots = {
        "qoder": [HOME / ".qoder/projects"],
        "qoder-cn": [HOME / ".qoder-cn/projects"],
        "qoder-cn-ide": [HOME / ".qoder-cn-ide/projects"],
        "workbuddy": [HOME / ".workbuddy/projects"],
        "workbuddy-intl": [HOME / ".workbuddy-ai/projects"],
        "astudio": [Path(astudio_home)] if astudio_home else [],
        "minimax": [HOME / ".minimax/sessions"],
        "traework-cn": [HOME / ".trae-cn/memory/projects"],
        "zcode": [HOME / ".zcode/cli/db/db.sqlite"],
        "qwenwork": [HOME / ".qwenworkcn/projects"],
        "catpaw": [HOME / ".catpaw/projects", HOME / ".meituan-catpaw/projects"],
        "dsh": [HOME / ".dsh/sessions"],
        "marvis": [HOME / ".marvis"],
        "xiaomi-mimo": [APPDATA / "Xiaomi MiMo"],
        "opencode": [HOME / ".local/share/opencode/opencode.db"],
        "codex": [HOME / ".codex/sessions", HOME / ".codex/archived_sessions"],
        "codex-desktop": [APPDATA / "Codex/web/Codex"],
        "claude": [HOME / ".claude/projects"],
        "claude-desktop": [],
        "antigravity": [HOME / ".gemini/antigravity/conversation_summaries.db"],
        "antigravity-ide": [],
        "coze": [HOME / ".coze/sessions", APPDATA / "Coze"],
        "cursor": [HOME / ".cursor/projects", APPDATA / "Cursor"],
        # 豆包（doubao.com）：对话分两处，性质完全不同。
        # ① 网页版对话正文在服务端，本机拿不到明文：
        #    ~/Doubao/chats 是空壳（7 个日期目录、0 个文件）；
        #    %LOCALAPPDATA%\Doubao\User Data\sdk_storage\*\messages.db 462KB 但不是 SQLite
        #    （无文件头，加密的）；IndexedDB 的 leveldb 里 "content"/"role" 命中 0 次。
        #    这部分只能显示 0 场，界面上按 UNCOVERED 如实标注。
        # ② 本地「Agent 模式」（computer-use / 编程 agent）的对话是**明文**：
        #    %LOCALAPPDATA%\Doubao\User Data\Default\.doubao\agent_mode\workspace\.sessions\
        #      <会话id>\agents\<agentid>\system\trajectory.jsonl
        #    记录是 OpenAI 风格（顶层 role / content / tool_calls），没有 sessionId，
        #    也没有时间戳字段（时间只能取文件 mtime）。19 个会话、1559 行、3.7MB。
        #    这部分用 parse_doubao_trajectory 单独解析，不能走通用 claude_jsonl：
        #    通用解析器靠 sessionId 或文件名取会话 id，豆包的文件名都叫 trajectory，
        #    19 个会话会全部撞成一场。
        "doubao": [_doubao_sessions_root()],
        "kiro": [APPDATA / "Kiro"],
        "windsurf": [APPDATA / "Windsurf"],
        "github-copilot": [HOME / "AppData/Roaming/Code/User/globalStorage/github.copilot-chat"],
        "zed": [APPDATA / "Zed"],
        "grok": [HOME / ".grok", HOME / ".grokbot", APPDATA / "Grok Bot"],
        "codebuddy": [HOME / ".codebuddy/projects"],
        "codebuddy-cn": [HOME / ".codebuddy-cn/projects"],
        "trae": [APPDATA / "Trae"],
        "trae-solo": [APPDATA / "TRAE SOLO"],
        "trae-solo-cn": [APPDATA / "TRAE SOLO CN"],
        "raccoon": _raccoon_databases(),
    }
    agent_kind = {
        "raccoon": "raccoon_sqlite",
        "astudio": "astudio_rollout",
        "antigravity": "gemini_db",
        "zcode": "opencode_db", "opencode": "opencode_db",
        "codex": "codex_jsonl", "dsh": "dsh_jsonl_zst",
        "traework-cn": "trae_memory", "github-copilot": "copilot_db",
        "doubao": "doubao_trajectory",
    }
    for rid, rlabel in AGENT_REGISTRY:
        add(REGISTRY_MAP.get(rid, rid), rlabel, agent_kind.get(rid, "claude_jsonl"),
            agent_roots.get(rid, []))
    root_paths = [str(r) for _s, _l, _k, rs in out for r in rs]
    known = set()
    for s, label, _k, _rs in out:
        known.update(w.lower() for w in re.split(r"[^A-Za-z0-9]+", s + " " + label) if len(w) >= 4)
    anchors = (HOME, Path(os.environ.get("APPDATA", "")),
               Path(os.environ.get("LOCALAPPDATA", "")))
    for rp in root_paths:
        for anc in anchors:
            try:
                known.add(_token(Path(rp).relative_to(anc).parts[0]))
                break
            except (ValueError, IndexError):
                continue
    global UNRECOGNIZED
    extra, UNRECOGNIZED = _autodiscover(root_paths, known)
    for sid, label, kind, roots in extra:
        add(sid, label, kind, roots)
    return out


KIND_PATTERN = {"opencode_db": "*.db", "copilot_db": "session-store.db",
                "dsh_jsonl_zst": "*", "trae_memory": "*",
                "astudio_rollout": "*.jsonl", "gemini_db": "*.db",
                "doubao_trajectory": "trajectory.jsonl",
                "raccoon_sqlite": "local-chat.sqlite3"}

# 像 Agent 数据目录的名字特征；命中才去嗅探，避免把 Adobe/Ansys 那些也扫一遍
AGENTISH = re.compile(
    r"chat|agent|cli|code|copilot|llm|gpt|claude|codex|gemini|grok|marvis|mimo|dsh|qoder"
    r"|qwen|trae|workbuddy|catpaw|deepseek|kimi|minimax|doubao|cursor|windsurf|aider|claw"
    r"|buddy|opencode|zcode|genie|solob|session|conversation", re.I)
UNRECOGNIZED = []                       # 每次 discover_sources() 重建
_AUTO = {"t": 0.0, "sources": [], "unknown": []}
AUTO_TTL = 600                          # 秒：装软件不是高频事件，10 分钟内复用嗅探结果
AUTO_BUDGET = 6.0                       # 秒：一次发现最多花这么久，绝不拖住启动


def sniff_db_kind(f: Path):
    """看 sqlite 里的表集合判断它属于哪种格式家族，完全不认产品名。

    必须 immutable + timeout=0：候选库里常有别的产品正锁着的，默认超时会让一次嗅探
    卡好几秒；这里只要表名，读不到就跳过，不影响正确性。
    """
    try:
        con = sqlite3.connect(f.resolve().as_uri() + "?mode=ro&immutable=1",
                              uri=True, timeout=0)
        names = {r[0] for r in con.execute(
            "select name from sqlite_master where type='table'")}
        con.close()
    except sqlite3.Error:
        return ""
    if {"session", "message", "part"} <= names:
        return "opencode_db"
    if {"sessions", "turns"} <= names:
        return "copilot_db"
    return ""


DB_GLOBS = ("*.db", "*/db/*.db", "db/*.db", "*/*/db/*.db",
            "User/globalStorage/*/*.db", "User/workspaceStorage/*/*.db",
            "globalStorage/*/*.db", "data/*.db", "store/*.db")
CHAT_GLOBS = ("*/*.jsonl", "*/*/*.jsonl", "*/*.jsonl.zst", "*/*.jsonl.zstd",
              "*/*/*.jsonl.zst", "*/*/*.jsonl.zstd")


def _bounded(root: Path, patterns, limit=40):
    """只按固定深度几种写法找文件，绝不整树 rglob（APPDATA 下一个 Electron 目录能有几万个文件）。"""
    got, n = [], 0
    for pat in patterns:
        try:
            for f in root.glob(pat):
                if f.is_file():
                    got.append(f)
                    n += 1
                    if n >= limit:
                        return got
        except OSError:
            continue
    return got


def _token(name: str) -> str:
    return re.sub(r"[^a-z0-9]", "", name.lower())


def _autodiscover(known_paths, known_tokens):
    """按形状发现新装 Agent，返回 (sources, 还没解析器的可疑目录)。"""
    if time.time() - _AUTO["t"] < AUTO_TTL:
        return _AUTO["sources"], _AUTO["unknown"]
    found, unknown = [], []
    deadline = time.time() + AUTO_BUDGET
    sniffed, timed_out = 0, False
    # 锚点：HOME（~/.xxx/projects 这类）、APPDATA（Roaming）、LOCALAPPDATA（Local）。
    # 2026-12-13 补 LOCALAPPDATA：Electron 产品的档案目录都在
    # %LOCALAPPDATA%\<产品>\User Data\，之前根本没被看过（豆包、AStudio、Cursor 这类）。
    # LOCALAPPDATA 下面有 300+ 个目录，绝大多数被 known_tokens 过滤掉；
    # 实测 328 个目录 → 38 个候选 → 只嗅探到 1 个库、0.15s，代价可接受。
    for base in (HOME, Path(os.environ.get("APPDATA", "")),
                 Path(os.environ.get("LOCALAPPDATA", ""))):
        try:
            entries = sorted(e for e in base.iterdir() if e.is_dir())
        except OSError:
            continue
        for e in entries:
            if time.time() > deadline or sniffed > 80:
                timed_out = True
                break
            if e.name in SCAN_SKIP or e.name in (".", ".."):
                continue
            if _token(e.name) in KNOWN_NO_CHAT:
                continue                          # 已确认无对话记录，别列进「没解析器」提示
            if any(len(t) >= 4 and (t in _token(e.name) or _token(e.name) in t)
                   for t in known_tokens):      # 已经用另一个根目录收录过了
                continue
            if any(p.lower().startswith(str(e).lower()) for p in known_paths):
                continue                          # 已收录的根目录就在这个候选目录里面
            looks_agent = bool(AGENTISH.search(e.name)) or any(
                (e / sub).is_dir() for sub in ("sessions", "projects", "chats", "db"))
            if not looks_agent:
                continue
            hit = ""
            prj = e / "projects"
            if prj.is_dir() and _bounded(prj, ("*/*.jsonl",), 1):
                found.append((e.name, pretty(e.name), "claude_jsonl", [prj]))
                hit = "claude_jsonl"
            sess = e / "sessions"
            if not hit and sess.is_dir() and _bounded(sess, CHAT_GLOBS, 1):
                found.append((e.name, pretty(e.name), "dsh_jsonl_zst", [sess]))
                hit = "dsh_jsonl_zst"
            if not hit:
                for db in _bounded(e, DB_GLOBS, 24):
                    sniffed += 1
                    kind = sniff_db_kind(db)
                    if kind:
                        found.append((e.name, pretty(e.name), kind, [db]))
                        hit = kind
                        break
                    if sniffed > 80 or time.time() > deadline:
                        timed_out = True
                        break
            if hit:
                known_tokens.add(_token(e.name))
                continue
            # 没命中格式，但有"存过聊天"的痕迹 → 如实报出来，别静默漏掉
            if _bounded(e, ("*.db", "*/*.db", "db/*.db"), 1) or _bounded(e, CHAT_GLOBS, 1) \
                    or (e / "IndexedDB").is_dir() or (e / "Local Storage" / "leveldb").is_dir():
                unknown.append(e.name.lstrip("."))
    _AUTO.update(sources=found, unknown=sorted(set(unknown))[:10],
                 t=time.time() - (AUTO_TTL - 60) if timed_out else time.time())
    return _AUTO["sources"], _AUTO["unknown"]


def iter_files(roots, pattern):
    for root in roots:
        root = Path(root)
        if root.is_file():
            yield root
            continue
        try:
            for p in root.rglob(pattern):
                if p.is_file() and not (SKIP_DIRS & set(p.parts)):
                    yield p
        except OSError:
            continue


# --------------------------------------------------------------------------
# 解析器
# --------------------------------------------------------------------------

SKIP_TYPES = {
    "reasoning", "thinking", "tool_result", "function_call_result", "local_command_output",
    "file-history-snapshot", "snapshot", "last-prompt", "active-leaf", "attachment",
    "token_count", "step-start", "step-finish", "compact_boundary", "progress", "summary",
}


def ingest(s: Parsed, rec: dict, ts):
    """把一条记录并入会话。按字段形状分派，兼容 Qoder/Claude 嵌套式、
    Codex payload 包裹式、WorkBuddy 扁平式三种记录布局。"""
    typ = rec.get("type")
    payload = rec.get("payload")
    if ts is None:
        ts = to_epoch(rec.get("timestamp"))
    if isinstance(payload, dict) and typ in ("session_meta", "turn_context",
                                             "response_item", "event_msg"):
        ingest(s, payload, ts or to_epoch(rec.get("timestamp")))
        return
    if typ in SKIP_TYPES:
        return
    if rec.get("cwd"):
        s.project = rec["cwd"]
    if rec.get("gitBranch"):
        s.branch = rec["gitBranch"]
    if rec.get("model"):
        s.models.add(str(rec["model"]))

    if typ in ("session_meta", "turn_context"):
        if rec.get("cwd"):
            s.project = rec["cwd"]
        return
    if typ == "workspace-directories":
        dirs = rec.get("directories") or []
        if dirs and not s.project:
            s.project = dirs[0]
        return
    if typ == "runtime-config":
        if rec.get("model"):
            s.models.add(str(rec["model"]))
        return
    if typ in ("user_message", "agent_message"):
        return      # Codex 会把同一轮对话再记一份事件，response_item 已收录
    if typ == "function_call":
        name = rec.get("name") or "tool"
        args = rec.get("arguments")
        if isinstance(args, str):
            try:
                args = json.loads(args)
            except json.JSONDecodeError:
                args = {"cmd": args}
        collect_paths(args, s.artifacts)
        cmd = ""
        if isinstance(args, dict):
            cmd = str(args.get("cmd") or args.get("command") or args.get("file_path")
                      or args.get("path") or args.get("pattern") or "")[:500]
        s.add(ts, "tool", f"[调用 {name}] {cmd}".strip())
        return

    msg = rec.get("message") if isinstance(rec.get("message"), dict) else {}
    role = msg.get("role") or rec.get("role") or (typ if typ in ("user", "assistant") else None)
    content = rec.get("content") if rec.get("content") is not None else msg.get("content")
    if role not in ("user", "assistant") or content is None or rec.get("isMeta"):
        return
    blocks = content if isinstance(content, list) else [{"type": "text", "text": content}]
    for b in blocks:
        if not isinstance(b, dict):
            continue
        bt = b.get("type")
        if bt in ("text", "input_text", "output_text"):
            text = b.get("text") or ""
            if is_system_prompt(text) or text.lstrip().startswith(NOISE_PREFIX):
                continue
            paths_in_text(text, s.artifacts)
            s.add(ts, role, text)
        elif bt == "tool_use":
            name = b.get("name") or "tool"
            inp = b.get("input") if isinstance(b.get("input"), dict) else {}
            collect_paths(inp, s.artifacts)
            bits = [str(inp[k]).strip()[:500] for k in
                    ("command", "cmd", "pattern", "query", "prompt", "description", "url")
                    if isinstance(inp.get(k), str) and inp.get(k, "").strip()]
            s.add(ts, "tool", f"[调用 {name}] " + " | ".join(bits))


def desktop_signal(previous, rec, ts):
    """Only protocol-level boundaries trigger voice or focus, never assistant prose."""
    if not ts or rec.get("isSidechain") or (previous and previous[0] > ts):
        return previous
    kind = rec.get("type")
    if kind in ("event_msg", "response_item") and isinstance(rec.get("payload"), dict):
        rec = rec["payload"]
        kind = rec.get("type")
    message = rec.get("message") if isinstance(rec.get("message"), dict) else rec
    content = message.get("content")
    blocks = [b for b in content if isinstance(b, dict)] if isinstance(content, list) else []
    calls = [b for b in blocks if b.get("type") == "tool_use"]
    if kind == "function_call":
        calls.append(rec)
    for call in calls:
        name = str(call.get("name", "")).split(".")[-1].lower()
        if name not in ("askuserquestion", "ask_user_question", "request_user_input"):
            continue
        args = call.get("input", call.get("arguments", {}))
        if isinstance(args, str):
            try:
                args = json.loads(args)
            except ValueError:
                args = {}
        questions = args.get("questions") if isinstance(args, dict) else None
        first = questions[0] if isinstance(questions, list) and questions else {}
        question = (first.get("question") or first.get("title")) if isinstance(first, dict) else ""
        return ts, "choice", str(question or "有一个选项等你确认")[:240], str(call.get("id") or call.get("call_id") or call.get("callId") or "")
    # WorkBuddy（国内版 / AI）新版收尾记录：acp-terminal-state 带 stopReason（实测 end_turn）。
    if kind == "acp-terminal-state" and (rec.get("stopReason") or rec.get("stop_reason")):
        return ts, "complete", "本轮已结束", ""
    if kind == "task_complete" or (message.get("role") == "assistant" and message.get("stop_reason") == "end_turn"):
        summary = rec.get("last_agent_message") or " ".join(str(b.get("text") or "") for b in blocks if b.get("type") == "text")
        return ts, "complete", str(summary or "本轮已结束")[:240], ""
    if kind in ("turn_aborted", "task_started", "user_message"):
        return ts, "running", "", ""
    if kind in ("function_call_result", "function_call_output") and previous and previous[3]:
        if str(rec.get("call_id") or rec.get("callId") or "") == previous[3]:
            if not (isinstance(rec.get("output"), str) and "Request queued" in rec["output"]):
                return ts, "running", "", ""
    if message.get("role") == "user":
        results = [b for b in blocks if b.get("type") == "tool_result"]
        if not results or (previous and any(b.get("tool_use_id") == previous[3] for b in results)):
            return ts, "running", "", ""
    return previous


def parse_transcript_file(path: Path, source: str, label: str):
    """一个 .jsonl 会话记录文件 → 若干会话（同一文件可能含 sidechain）。"""
    sessions: dict[str, Parsed] = {}

    def get(sid):
        if sid not in sessions:
            sessions[sid] = Parsed(sid=sid, source=source, label=label, src_file=str(path))
        return sessions[sid]

    records = []
    for raw in read_lines(path):
        try:
            records.append(json.loads(raw))
        except json.JSONDecodeError:
            continue
    # Codex 把会话 id 写在 session_meta 里，优先用它，否则退回文件名
    real_id = next((str(r["payload"].get("id")) for r in records
                    if r.get("type") == "session_meta"
                    and isinstance(r.get("payload"), dict) and r["payload"].get("id")), None)
    fallback = real_id or path.stem
    for d in records:
        payload = d.get("payload") if isinstance(d.get("payload"), dict) else {}
        sid = str(d.get("sessionId") or payload.get("sessionId") or "") or fallback
        session = get(sid)
        ts = to_epoch(d.get("timestamp"))
        session.signal = desktop_signal(session.signal, d, ts)
        ingest(session, d, ts)
    return [s.finish() for s in sessions.values() if s.messages]


def parse_astudio_rollout(path: Path, sid="astudio", label="AStudio"):
    """AStudio（Acode / 科大讯飞星辰）：rollout JSONL 文件在
    acode-home-overlay/sessions/YYYY/MM/DD/rollout-*.jsonl。

    格式：每行 {"type": "...", "timestamp": "...", "payload": {...}}
    - 一个 rollout 文件 = 一场会话：session_meta.payload.session_id（UUID）是会话 id，
      其余记录的 payload.id 是 message/call/reasoning 的 id，**不是**会话 id。
    - session_meta: payload.session_id / cwd / timestamp
    - turn_context: payload.cwd / workspace_roots
    - event_msg: payload.type ∈ {user_message, agent_message, agent_reasoning, ...}
      payload.message 是**纯字符串**（不是带 role/content 的 dict）。
    - response_item: payload.type ∈ {message, function_call, function_call_output, reasoning}
      message 型 record 的 payload.message 为空，正文只在 event_msg 里。
    """
    current_id = path.stem
    s = None

    def cur():
        nonlocal s
        if s is None:
            s = Parsed(sid=current_id, source=sid, label=label, src_file=str(path))
        return s

    for raw in read_lines(path):
        try:
            rec = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if not isinstance(rec, dict):
            continue
        typ = rec.get("type") or ""
        payload = rec.get("payload") if isinstance(rec.get("payload"), dict) else {}
        ts = to_epoch(rec.get("timestamp"))

        if typ == "session_meta":
            current_id = str(payload.get("session_id") or "") or path.stem
            s = Parsed(sid=current_id, source=sid, label=label, src_file=str(path))
            if payload.get("cwd"):
                s.project = str(payload["cwd"])
            if ts:
                s.started = ts if s.started is None else min(s.started, ts)
        elif typ == "turn_context":
            sc = cur()
            if payload.get("cwd") and not sc.project:
                sc.project = str(payload["cwd"])
        elif typ == "event_msg":
            sc = cur()
            sc.signal = desktop_signal(sc.signal, rec, ts)
            ptype = payload.get("type") or ""
            msg = payload.get("message")
            if ptype == "user_message" and isinstance(msg, str) and msg:
                paths_in_text(msg, sc.artifacts)
                sc.add(ts, "user", msg)
            elif ptype == "agent_message" and isinstance(msg, str) and msg:
                paths_in_text(msg, sc.artifacts)
                sc.add(ts, "assistant", msg)
            elif ptype == "agent_reasoning":
                text = payload.get("text")
                if isinstance(text, str) and text:
                    sc.add(ts, "assistant", text)
        elif typ == "response_item":
            sc = cur()
            sc.signal = desktop_signal(sc.signal, rec, ts)
            ptype = payload.get("type") or ""
            if ptype == "function_call":
                name = payload.get("name") or "tool"
                args = payload.get("arguments")
                if isinstance(args, str):
                    try:
                        args = json.loads(args)
                    except json.JSONDecodeError:
                        args = {"cmd": args}
                collect_paths(args, sc.artifacts)
                cmd = ""
                if isinstance(args, dict):
                    cmd = str(args.get("cmd") or args.get("command") or args.get("file_path")
                              or args.get("path") or args.get("pattern") or "")[:500]
                sc.add(ts, "tool", f"[调用 {name}] {cmd}".strip())

    return [sc.finish() for sc in ([s] if s else []) if sc.messages]


def parse_doubao_trajectory(path: Path, sid="doubao", label="豆包"):
    """豆包本地 Agent 模式的 trajectory.jsonl。

    路径：%LOCALAPPDATA%\\Doubao\\User Data\\Default\\.doubao\\agent_mode\\workspace\\
          .sessions\\<会话id>\\agents\\<agentid>\\system\\trajectory.jsonl

    格式（OpenAI 风格，**不是** Claude Code 的 type/message 嵌套式）：
      {"role": "user"|"assistant"|"tool", "content": "正文",
       "tool_calls": [...], "tool_call_id": "...", "image_link_list": [...]}
    - 没有 sessionId、没有 timestamp 字段 → 会话 id 取**上级会话目录名**（数字 id），
      时间戳取文件 mtime。文件名都叫 trajectory.jsonl，不能用文件名当会话 id。
    - role=tool 的 content 是命令执行结果，信息量很大但不是用户/助手对话，
      按 tool 收录（看板里算工具调用，不算对话轮次）。
    - 顶层 role=assistant 且带 tool_calls 的记录：正文在 content，调用在 tool_calls。
    """
    # 会话 id = 会话目录名（.../.sessions/<会话id>/agents/<agentid>/system/trajectory.jsonl）
    # trajectory.jsonl 的 parent 是 system，依次往上：system → <agentid> → agents → <会话id>
    try:
        session_id = path.parent.parent.parent.parent.name
    except (AttributeError, IndexError):
        session_id = path.stem
    if not session_id:
        session_id = path.stem
    s = Parsed(sid=session_id, source=sid, label=label, src_file=str(path))
    try:
        mtime = path.stat().st_mtime
    except OSError:
        mtime = None

    for raw in read_lines(path):
        try:
            rec = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if not isinstance(rec, dict):
            continue
        role = rec.get("role")
        content = rec.get("content")
        if role == "user" and isinstance(content, str) and content:
            paths_in_text(content, s.artifacts)
            s.add(mtime, "user", content)
        elif role == "assistant":
            if isinstance(content, str) and content:
                paths_in_text(content, s.artifacts)
                s.add(mtime, "assistant", content)
            calls = rec.get("tool_calls")
            if isinstance(calls, list):
                for call in calls:
                    if not isinstance(call, dict):
                        continue
                    fn = call.get("function")
                    fn = fn if isinstance(fn, dict) else {}
                    name = str(fn.get("name") or call.get("name") or "tool")
                    args = fn.get("arguments") if fn else call.get("arguments")
                    if isinstance(args, str):
                        try:
                            args = json.loads(args)
                        except json.JSONDecodeError:
                            args = {"cmd": args}
                    if isinstance(args, dict):
                        collect_paths(args, s.artifacts)
                    bits = []
                    if isinstance(args, dict):
                        bits = [str(args[k]).strip()[:500] for k in
                                ("command", "cmd", "pattern", "query", "prompt", "description", "url")
                                if isinstance(args.get(k), str) and args.get(k, "").strip()]
                    s.add(mtime, "tool", f"[调用 {name}] " + " | ".join(bits))
        elif role == "tool" and isinstance(content, str) and content:
            paths_in_text(content, s.artifacts)
            s.add(mtime, "tool", content)

    # 没有时间戳的会话（豆包 trajectory 不写 timestamp），用 mtime 兜底，
    # 否则 started/ended 全是 None，看板按时间排序和「最近」都会失效。
    if s.messages and mtime:
        if s.started is None:
            s.started = mtime
        if s.ended is None:
            s.ended = mtime
    return [s.finish()] if s.messages else []


def _gemini_project(workspace_uris):
    """从 Antigravity 的 workspace_uris JSON 里取项目名（目录最后一段）。"""
    if not workspace_uris:
        return ""
    try:
        arr = json.loads(workspace_uris)
    except (ValueError, TypeError):
        return ""
    if not isinstance(arr, list) or not arr:
        return ""
    p = str(arr[0])
    if p.startswith("file://"):
        p = p[len("file://"):]
        p = unquote(p).lstrip("/")
    return Path(p).name or p


def parse_gemini_antigravity(path: Path, sid="antigravity", label="Antigravity"):
    """Google Gemini / Antigravity 会话库：~/.gemini/antigravity/conversation_summaries.db
    （~/.gemini 与 Antigravity 整机共享，见 AgentCockpit registry.rs 注释）。

    conversation_summaries 表：每行一场会话（conversation_id / title / preview /
    step_count / last_modified_time / workspace_uris）。
    conversations_fts 表：每场按 chunk 存 user_body / agent_body 正文，chunk_index>=0
    才是正文块（chunk_index=-1 是标题/项目行，正文为空）。
    """
    try:
        con = sqlite3.connect(path.resolve().as_uri() + "?mode=ro&immutable=1", uri=True)
        con.row_factory = sqlite3.Row
    except sqlite3.Error:
        return []
    sessions = {}
    try:
        try:
            summaries = list(con.execute(
                "select conversation_id,title,preview,last_modified_time,workspace_uris "
                "from conversation_summaries"))
        except sqlite3.Error:
            summaries = []
        for r in summaries:
            cid = str(r["conversation_id"])
            p = Parsed(sid=cid, source=sid, label=label, src_file=str(path))
            p.title = (r["title"] or r["preview"] or "").strip() or "(无标题)"
            p.started = to_epoch(r["last_modified_time"])
            p.ended = p.started
            p.project = _gemini_project(r["workspace_uris"])
            sessions[cid] = p
        try:
            chunks = list(con.execute(
                "select conversation_id,chunk_index,user_body,agent_body "
                "from conversations_fts where chunk_index>=0 order by chunk_index"))
        except sqlite3.Error:
            chunks = []
        for r in chunks:
            cid = str(r["conversation_id"])
            p = sessions.get(cid)
            if p is None:
                continue
            for role, body in (("user", r["user_body"]), ("assistant", r["agent_body"])):
                text = (body or "").strip()
                if text:
                    paths_in_text(text, p.artifacts)
                    p.add(p.started, role, text)
    except sqlite3.Error:
        return []
    finally:
        con.close()
    return [p.finish() for p in sessions.values() if p.messages]


def parse_opencode_db(path: Path, sid="opencode", label="opencode"):
    """读取包含已提交 WAL 的一致快照。失败交给 refresh 重试，不能当作空库清除旧索引。"""
    con = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=2)
    con.row_factory = sqlite3.Row
    out = []
    try:
        con.execute("begin")
        sess = list(con.execute("select id,title,directory,time_created,time_updated "
                                "from session order by time_created"))
        parts, msgs = {}, {}
        for r in con.execute("select message_id,data from part"):
            parts.setdefault(r["message_id"], []).append(r["data"])
        for r in con.execute("select id,session_id,time_created,data from message order by time_created,id"):
            msgs.setdefault(r["session_id"], []).append(r)
    finally:
        con.close()

    for sr in sess:
        sid_ = str(sr["id"])
        p = Parsed(sid=sid_, source=sid, label=label, src_file=str(path))
        p.project = sr["directory"] or ""
        p.title = (sr["title"] or "").strip()
        p.started = to_epoch(sr["time_created"])
        p.ended = to_epoch(sr["time_updated"]) or p.started
        for mr in msgs.get(sid_, []):
            try:
                md = json.loads(mr["data"])
            except (json.JSONDecodeError, TypeError):
                continue
            role = md.get("role")
            if role not in ("user", "assistant"):
                continue
            mm = md.get("model")
            model = md.get("modelID") or (mm.get("modelID") if isinstance(mm, dict) else mm)
            if model:
                p.models.add(str(model))
            ts = to_epoch(mr["time_created"])
            if role == "user" and ts:
                p.signal = (ts, "running", "", "")
            reply = []
            for raw in parts.get(mr["id"], []):
                try:
                    b = json.loads(raw)
                except (json.JSONDecodeError, TypeError):
                    continue
                bt = b.get("type")
                if bt == "text" and b.get("text"):
                    paths_in_text(b["text"], p.artifacts)
                    p.add(ts, role, b["text"])
                    if role == "assistant":
                        reply.append(str(b["text"])[:240])
                elif bt == "file":
                    np = norm_path(b.get("url") or b.get("filename") or "")
                    if np:
                        p.artifacts.add(np)
                elif bt == "tool":
                    st = b.get("state") if isinstance(b.get("state"), dict) else {}
                    inp = st.get("input") if isinstance(st.get("input"), dict) else {}
                    if b.get("tool") == "question" and st.get("status") == "running":
                        p.signal = desktop_signal(p.signal, {"type":"function_call", "name":"ask_user_question",
                                                             "input":inp, "id":b.get("callID")}, ts)
                    elif b.get("tool") == "question" and st.get("status") in ("completed", "error") and p.signal and p.signal[1] == "choice":
                        p.signal = (ts, "running", "", "")
                    collect_paths(inp, p.artifacts)
                    cmd = str(inp.get("command") or inp.get("filePath") or inp.get("path") or "")[:500]
                    p.add(ts, "tool", f"[调用 {b.get('tool') or 'tool'}] {cmd}".strip())
            if role == "assistant" and md.get("finish") == "stop" and ts and not (p.signal and p.signal[1] == "choice"):
                completed = md.get("time") or {}
                done_at = to_epoch(completed.get("completed")) if isinstance(completed, dict) else None
                p.signal = (done_at or ts, "complete", " ".join(reply)[:240] or "本轮已结束", "")
        if p.messages:
            out.append(p.finish())
    return out


_RACCOON_SKIP_TYPES = {
    "reasoning", "thinking", "tool", "tool_call", "tool_result", "tool-call",
    "system", "notice", "error", "plan", "file", "artifact", "suggestion", "event",
}


def _raccoon_text(value, depth=0):
    """从 payload 的 content 里取正文。content 可能是字符串、块列表，或助手侧的对象
    （content.stages[].content 才是真正的分段正文），逐层收敛到纯文本。"""
    if value is None or depth > 16 or isinstance(value, bool):
        return ""
    if isinstance(value, str):
        return value
    if isinstance(value, (int, float)):
        return ""
    if isinstance(value, list):
        return "\n".join(t for t in (_raccoon_text(v, depth + 1) for v in value) if t)
    if isinstance(value, dict):
        if value.get("type") not in (None, "generate", "text", "markdown", "input_text", "output_text"):
            return ""
        if "stages" in value:
            stages = value["stages"]
            if not isinstance(stages, list):
                return ""
            return "\n".join(text for stage in stages if isinstance(stage, dict)
                             and stage.get("type") in (None, "generate", "text", "markdown")
                             and (text := _raccoon_text(stage.get("content"), depth + 1)))
        for key in ("text", "markdown", "content", "parts", "value", "answer", "body"):
            if key in value:
                got = _raccoon_text(value[key], depth + 1)
                if got.strip():
                    return got
        return ""
    return ""


def parse_raccoon_db(path: Path, sid="raccoon", label="商汤小浣熊"):
    """商汤小浣熊（@raccoon/office-desktop）：本地会话库
    `<档案>/user-data/local-chat.sqlite3`，sessions + messages 两张表，
    正文在 messages.payload_json 的 content 字段（会话标题/工作区直接取列）。

    只读事务从同一个 SQLite 快照读取两张表，包含已提交的 WAL。
    读取错误交给刷新器重试；成功读取的空库才代表索引应清空。
    """
    msgs = {}
    con = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=2)
    try:
        con.row_factory = sqlite3.Row
        con.execute("begin")
        rows = list(con.execute(
            "select id, title, workspace_dir, created_at_ms, updated_at_ms, "
            "last_chatted_at_ms from sessions order by created_at_ms"))
        for r in con.execute(
                "select session_id, seq, role, type, created_at_ms, payload_json "
                "from messages where active = 1 and visible = 1 "
                "order by session_id, seq"):
            msgs.setdefault(r["session_id"], []).append(r)
    finally:
        con.close()

    out = []
    for sr in rows:
        sid_ = str(sr["id"])
        p = Parsed(sid=sid_, source=sid, label=label, src_file=str(path))
        p.project = sr["workspace_dir"] or ""
        p.title = (sr["title"] or "").strip()
        p.started = to_epoch(sr["created_at_ms"])
        p.ended = (to_epoch(sr["last_chatted_at_ms"])
                   or to_epoch(sr["updated_at_ms"]) or p.started)
        for mr in msgs.get(sid_, []):
            role = (mr["role"] or "").strip().lower()
            if role not in ("user", "assistant"):
                continue
            if (mr["type"] or "").strip().lower() in _RACCOON_SKIP_TYPES:
                continue
            try:
                payload = json.loads(mr["payload_json"])
            except (TypeError, json.JSONDecodeError):
                continue
            if not isinstance(payload, dict):
                continue
            text = _raccoon_text(payload.get("content"))
            if not text.strip():
                continue
            ts = to_epoch(mr["created_at_ms"])
            paths_in_text(text, p.artifacts)
            p.add(ts, role, text)
        if p.messages:
            out.append(p.finish())
    return out


def _zstd_decompress(raw: bytes):
    """DSH 的会话是 zstd 压缩的 JSONL；3.14+ 用标准库，否则退回可选的 zstandard。"""
    try:
        from compression import zstd
        return zstd.decompress(raw)
    except ImportError:
        pass
    try:
        import zstandard
        return zstandard.ZstdDecompressor().decompress(raw, max_output_size=64 << 20)
    except Exception:
        return b""


def parse_dsh_file(path: Path, sid="dsh", label="DeepSeek Harness"):
    """DeepSeek Harness：~/.dsh/sessions/<工作区>/session-<uuid>/session.vN.jsonl.zstd。"""
    raw = _zstd_decompress(path.read_bytes())
    if not raw:
        return []
    p = None
    for line in raw.decode("utf-8", "ignore").splitlines():
        if not line.strip():
            continue
        try:
            r = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(r, dict):
            continue
        kind = r.get("type")
        if kind == "session":
            p = Parsed(sid=str(r.get("id") or path.parent.name), source=sid, label=label,
                       src_file=str(path))
            p.project = str(r.get("cwd") or "")
            p.started = to_epoch(r.get("createdAt"))
            continue
        if p is None or not isinstance(r.get("data"), dict):
            continue
        ts = to_epoch(r.get("time")) or p.started
        d = r["data"]
        if kind == "session/title" and isinstance(d.get("title"), str) and d["title"].strip():
            p.title = d["title"].strip()[:200]
        # system/assistant 把内容嵌在 data.message 里，user/message 直接放 data 上
        msg = d.get("message") if isinstance(d.get("message"), dict) else d
        role = msg.get("role")
        if isinstance(role, str) and role in ("user", "assistant"):
            content = msg.get("content")
            blocks = [{"type": "text", "text": content}] if isinstance(content, str) \
                else (content or [])
            for b in blocks:
                if isinstance(b, dict) and b.get("type") == "text" and b.get("text"):
                    paths_in_text(b["text"], p.artifacts)
                    p.add(ts, role, b["text"])
        elif kind == "tool/call":
            inp = d.get("args") if isinstance(d.get("args"), dict) else d.get("input")
            inp = inp if isinstance(inp, dict) else {}
            collect_paths(inp, p.artifacts)
            bits = [str(inp[k]).strip()[:400] for k in ("command", "path", "file_path", "pattern")
                    if isinstance(inp.get(k), str) and inp.get(k, "").strip()]
            p.add(ts, "tool", f"[调用 {d.get('name') or d.get('tool') or 'tool'}] "
                              + " | ".join(bits))
        p.ended = max(p.ended or ts or 0, ts or 0)
    return [p.finish()] if p and p.messages else []


def parse_copilot_db(path: Path, sid="vscode-copilot", label="VS Code Copilot"):
    """VS Code Copilot：session-store.db 的 sessions + turns。

    turns 一行是一个来回（user_message / assistant_response 两列），不是 role 字段。
    只读打开**不能**带 immutable=1：这库常年挂着 -wal，immutable 会读不到 WAL 里的新行。
    """
    out = []
    try:
        con = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
        con.row_factory = sqlite3.Row
        sess = list(con.execute(
            "select id,cwd,summary,created_at,updated_at from sessions"))
        turns = {}
        for t in con.execute("select session_id,turn_index,user_message,"
                             "assistant_response,timestamp from turns "
                             "order by session_id,turn_index"):
            turns.setdefault(t["session_id"], []).append(t)
        con.close()
    except sqlite3.Error:
        return out
    for sr in sess:
        rows = turns.get(str(sr["id"]), [])
        if not rows and not (sr["summary"] or "").strip():
            continue
        p = Parsed(sid=str(sr["id"]), source=sid, label=label, src_file=str(path))
        p.project = sr["cwd"] or ""
        p.title = (sr["summary"] or "").strip()
        p.started = to_epoch(sr["created_at"])
        p.ended = to_epoch(sr["updated_at"]) or p.started
        for t in rows:
            ts = to_epoch(t["timestamp"])
            if (t["user_message"] or "").strip():
                paths_in_text(t["user_message"], p.artifacts)
                p.add(ts, "user", t["user_message"])
            if (t["assistant_response"] or "").strip():
                paths_in_text(t["assistant_response"], p.artifacts)
                p.add(ts, "assistant", t["assistant_response"])
        if p.messages or p.title:
            out.append(p.finish())
    return out


TRAE_SUM_FILE = re.compile(r"^session_memory_(.+)\.jsonl$")
DSH_FILE = re.compile(r"^session\..*\.jsonl\.(zst|zstd)$")
TRAE_TOPIC = re.compile(r"^##\s+\[session:\s*([^\]]+)\]\s*(.+)$")
# 从明文里抽绝对路径：盘符 + 至少 3 个非分隔字符，遇空白/引号/括号停
PATH_IN_TEXT = re.compile(r"[A-Za-z]:[\\/][^\s\"'`,;()<>|]{2,120}")
_TRAE_PROJECT = {}
_TRAE_CANDIDATES = None


def _trae_norm(p: str) -> str:
    """Trae 生成 slug 前的路径规范化：反斜杠→/、去盘符冒号、盘符小写、去尾 /。"""
    p = p.strip().replace("\\", "/")
    m = re.match(r"^([A-Za-z]):", p)
    if m:
        p = "/" + m.group(1).lower() + p[2:]
    return p.rstrip("/")


def _trae_slug_match(slug: str, path: str) -> bool:
    """复现 Trae 的 slug 算法做校验：slug 里中文全被换成 '-' 不可逆，只能正向算再比对。

    主体 = 规范化路径(带尾 /)的每个非字母数字字符换成 '-'；
    尾段 = -p2- + sha256(规范化路径)[:20]。普通项目 = 主体-p2-hash；
    内部 work-mode 项目 = 主体<随机6位>--p2-hash（随机段插在 pid 和双横线之间）。
    """
    norm = _trae_norm(path)
    h = hashlib.sha256(norm.encode("utf-8")).hexdigest()[:20]
    bodies = [re.sub(r"[^A-Za-z0-9]", "-", norm + "/")]
    parts = norm.split("/")     # /c/Users/<谁>/… 的内部项目，slug 主体会省掉前两段
    if len(parts) > 4:
        bodies.append(re.sub(r"[^A-Za-z0-9]", "-", "/".join(parts[3:]) + "/"))
    for body in bodies:
        if slug == body + "-p2-" + h:
            return True
        if re.fullmatch(re.escape(body) + r"[a-z0-9]{4,8}--p2-" + h, slug):
            return True
    return False


def _trae_candidates():
    """Trae 打开过哪些项目：TRAE 自己的 workspace.json + work-mode 目录 +
    ~/.trae-cn 明文里出现过的绝对路径（展开到祖先目录）。

    本机实测 workspace.json 只有 2 个，光靠它几乎什么都还原不出来，
    真正有货的是 memory 明文里提到的路径。
    """
    global _TRAE_CANDIDATES
    if _TRAE_CANDIDATES is not None:
        return _TRAE_CANDIDATES
    raw, out = set(), set()

    appdata = Path(os.environ.get("APPDATA", ""))
    trae = appdata / "TRAE SOLO CN"
    try:
        wjs = [*trae.glob("*/*/workspace.json"), *trae.glob("*/workspace.json")]
        for wj in wjs:
            raw.update(re.findall(PATH_IN_TEXT, unquote(
                wj.read_text(encoding="utf-8", errors="ignore"))))
    except OSError:
        pass
    # state.vscdb 的 ItemTable.value 是 TEXT JSON，SQLite 页里能直接按字节搜出 file:/// URI，
    # 不用打开数据库。这里藏着 Trae 打开过的项目目录。
    for db in trae.glob("User/**/state.vscdb"):
        try:
            data = db.read_bytes()
        except OSError:
            continue
        for m in re.findall(rb"file:///([^\s\"'<>\\|`]+)", data):
            raw.add(unquote(m.decode("utf-8", "ignore")).replace("/", "\\"))
    for wm in (trae / "ModularData" / "ai-agent" / "work-mode-projects",
               trae / "ModularData" / "ai-agent" / "work-mode" / "projects"):
        try:
            raw.update(str(x) for x in wm.iterdir() if x.is_dir())
        except OSError:
            pass
    mem = HOME / ".trae-cn"
    try:
        files = [f for f in mem.rglob("*") if f.is_file() and f.suffix in (".md", ".json", ".jsonl")]
    except OSError:
        files = []
    for f in files[:2500]:
        try:
            if f.stat().st_size > 2_000_000:
                continue
            raw.update(re.findall(PATH_IN_TEXT, f.read_text(encoding="utf-8", errors="ignore")))
        except OSError:
            continue

    for p in raw:
        q = Path(p.strip().rstrip("\"'.,:;"))
        try:
            if not q.is_dir():
                q = q.parent
        except (OSError, ValueError):
            continue
        while len(str(q)) > 3 and str(q) not in out:
            out.add(str(q))
            if q.parent == q:
                break
            q = q.parent

    # 最后兜底：有 sha256 校验，候选多一点无所谓——直接枚举 home 与 D:\ 下 ≤3 层的真实目录。
    # 这条路不依赖 Trae 在哪记录过路径，目录在盘上就能被 hash 验明正身。
    skip = {".git", ".vscode", ".idea", "__pycache__", "node_modules", "appdata",
            "windows", "program files", "program files (x86)", "perflogs", "recovery",
            "system volume information", "documents and settings"}
    stack = [(r, 0) for r in (HOME, Path("D:/")) if r.is_dir()]
    while stack and len(out) < 30000:
        d, depth = stack.pop()
        out.add(str(d))
        if depth >= 3:
            continue
        try:
            for e in os.scandir(d):
                if e.is_dir(follow_symlinks=False) and not e.name.startswith((".", "$")) \
                        and e.name.lower() not in skip:
                    stack.append((Path(e.path), depth + 1))
        except OSError:
            continue
    _TRAE_CANDIDATES = sorted(out)
    return _TRAE_CANDIDATES


def _trae_project_path(mem_root: Path, slug: str):
    """还原 slug 对应的真实项目路径：先同目录 project_memory.md，再拿候选路径复算 slug 比对。"""
    if slug not in _TRAE_PROJECT:
        real = ""
        try:
            head = (mem_root / slug / "project_memory.md").read_text(
                encoding="utf-8", errors="ignore")[:2000]
            m = re.search(r"项目路径[：:]\s*(\S.*\S)", head)
            if m:
                real = m.group(1).strip().strip('`"')
        except OSError:
            pass
        if not real:
            for cand in _trae_candidates():
                if _trae_slug_match(slug, cand):
                    real = cand
                    break
        _TRAE_PROJECT[slug] = real
    return _TRAE_PROJECT[slug]


def _trae_parts(path: Path):
    """~/.trae-cn/memory/projects/<slug>/<YYYYMMDD>/file → (项目路径, day, day_epoch)"""
    day = path.parent.name
    slug = path.parent.parent.name if path.parent.parent else ""
    mem_root = path.parent.parent.parent if path.parent.parent else path.parent
    project = _trae_project_path(mem_root, slug) or slug
    try:
        return project, day, datetime.strptime(day, "%Y%m%d").timestamp()
    except ValueError:
        return project, "", None


def _trae_new(path: Path, sid: str, project: str, title: str):
    p = Parsed(sid="trae:" + sid, source=TRAE_SOURCE, label=TRAE_LABEL, src_file=str(path))
    p.project = project
    p.title = title[:160]
    return p


def parse_trae_memory(path: Path):
    """TraeWork CN：正文库加密，只能索引它自己落盘的会话摘要与每日 topics.md。"""
    project, day, day_ts = _trae_parts(path)
    out = []

    if TRAE_SUM_FILE.match(path.name):
        for line in read_lines(path):
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                continue
            intent = str(rec.get("intent") or "").strip()
            if not intent:
                continue
            ts = to_epoch(rec.get("message_summary_time")) or day_ts
            p = _trae_new(path, str(rec.get("message_id") or f"{day}-{intent[:12]}"), project, intent)
            bits = [f"【意图】{intent}"]
            for key, tag in (("actions", "【动作】"), ("outcome", "【结论】"), ("learned", "【学到】")):
                val = rec.get(key)
                if val:
                    bits.append(tag + ("；".join(str(x) for x in val) if isinstance(val, list) else str(val)))
            body = "\n".join(bits)
            paths_in_text(body, p.artifacts)
            p.add(ts, "summary", body)
            if p.messages:
                out.append(p.finish())
        return out

    if path.name == "topics.md":
        try:
            text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            return out
        m = re.search(r"^#\s*(\d{4}-\d{2}-\d{2})", text, re.M)
        ts = to_epoch(m.group(1) + " 12:00:00") if m else day_ts
        blocks, cur = [], None
        for ln in text.splitlines():
            b = TRAE_TOPIC.match(ln.strip())
            if b:
                cur = {"key": b.group(1).strip(), "title": b.group(2).strip(), "body": []}
                blocks.append(cur)
            elif cur is not None and ln.strip():
                cur["body"].append(ln.strip().lstrip("- ").strip())
        for i, b in enumerate(blocks):
            body = "\n".join(b["body"])
            p = _trae_new(path, f"topic-{day}-{b['key']}-{i}", project, b["title"])
            paths_in_text(body, p.artifacts)
            p.add(ts, "summary", f"【{b['title']}】\n{body}" if body else b["title"])
            if p.messages:
                out.append(p.finish())
        return out

    return []


# --------------------------------------------------------------------------
# 索引
# --------------------------------------------------------------------------

SCHEMA = """
create table if not exists meta(k text primary key, v text);
create table if not exists file(path text primary key, sig text, source text);
create table if not exists session(
  sid text primary key, source text, label text, title text, project text,
  project_name text, started real, ended real, day text, n_msg integer,
  models text, branch text, src_file text, artifacts text,
  auto integer not null default 0);
create table if not exists desktop_signal(sid text primary key, ts real not null, kind text not null, summary text, call_id text);
create index if not exists desktop_signal_ts on desktop_signal(ts);
create index if not exists session_day on session(day);
create virtual table if not exists msg_fts using fts5(
  body, sid unindexed, role unindexed, ts unindexed, day unindexed, seq unindexed,
  tokenize='trigram');
"""


def connect():
    APP_DIR.mkdir(parents=True, exist_ok=True)
    # 所有读写都在 IDX_LOCK 内串行，因此可以让工作线程共用这一个连接
    con = sqlite3.connect(str(DB_PATH), timeout=60, isolation_level=None,
                          check_same_thread=False)
    con.row_factory = sqlite3.Row
    con.executescript(SCHEMA)
    try:    # 老库补列：ALTER ADD COLUMN 是瞬时操作，列已存在则报错吞掉
        con.execute("alter table session add column auto integer not null default 0")
    except sqlite3.OperationalError:
        pass
    con.execute("pragma journal_mode=WAL")
    con.execute("pragma synchronous=NORMAL")
    return con


_RCON = threading.local()


def read_con():
    """读路径专用的只读连接（每线程一条）。WAL 允许"一写多读"并发，所以后台首轮扫描
    跑十几秒期间，页面照样能立刻出结果——不然所有查询都得排队等那把应用级锁，
    表现就是"每次刚打开都卡半天"。"""
    c = getattr(_RCON, "c", None)
    if c is not None:
        return c
    try:
        c = sqlite3.connect(f"file:{DB_PATH}?mode=ro", uri=True, timeout=30,
                            check_same_thread=False)
    except sqlite3.Error:
        # 库刚建好还没落盘、或 WAL 需要恢复：退回普通连接，别把页面打死
        c = connect()
    c.row_factory = sqlite3.Row
    _RCON.c = c
    return c


def file_sig(path: Path):
    st = path.stat()
    sig = f"{int(st.st_mtime)}:{st.st_size}"
    if path.name in WAL_AWARE_FILES:
        # 解析规则升级时自动重读此来源，并替换旧的全文内容。
        sig = f"raccoon-v2:{st.st_mtime_ns}:{st.st_size}"
    # 仅数据库检查 WAL，避免每轮对所有 JSONL 再额外 stat 一次。
    if path.name in WAL_AWARE_FILES or path.suffix in (".sqlite", ".db"):
        wal = path.with_name(path.name + "-wal")
        try:
            ws = wal.stat()
            sig += f":wal:{ws.st_mtime_ns}:{ws.st_size}"
        except FileNotFoundError:
            pass
    return sig


def project_name(p):
    if not p:
        return "(未知项目)"
    return str(Path(str(p).rstrip("/\\")).name) or p


# --------------------------------------------------------------------------
# WorkBuddy 侧的「项目」与「会话名」覆盖层
#
# WorkBuddy 把一场对话「移动到另一个项目」时**不移动磁盘上的 jsonl**，只写
# ~/.workbuddy/space-history/conversations/<会话id>.json 的 spaceIdHistory
# （reason=migrate）和 spaces/<spaceId>.json 的 primaryFolderPath。
# 会话名同理：客户端里显示的是 Agent 总结/用户改过的名字，存在
# <用户目录>/sidebar-list-snapshot.json 的 items[].title，解析器从首条用户消息
# 推出来的那个不是它。所以这两项必须每次刷新都按客户端自己的记录覆盖一遍，
# 不能靠文件 mtime 增量（文件根本没变）。
WB_SOURCES = (".workbuddy", ".workbuddy-ai")
_WB_OVERLAY_TTL = 15.0
_WB_OVERLAY_CACHE = {}
# 侧边栏里 Agent 自动生成的占位名没有信息量，别拿它盖掉解析器推出来的标题。
_WB_GENERIC_TITLE = re.compile(
    r"^(你好|您好|嗨|hi|hello|hey|新对话|新的对话|新会话|未命名|无标题|untitled|new chat|"
    r"测试|test|对话|继续|开始)$", re.I)


def _wb_home(source: str) -> Path:
    return HOME / (".workbuddy" if source == ".workbuddy" else ".workbuddy-ai")


def _read_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def wb_overlay(source: str):
    """返回 ({会话id: 项目路径}, {会话id: 客户端会话名})，带短缓存。"""
    home = _wb_home(source)
    if not home.is_dir():
        return {}, {}
    now = time.time()
    hit = _WB_OVERLAY_CACHE.get(source)
    if hit and now - hit[0] < _WB_OVERLAY_TTL:
        return hit[1], hit[2]

    # spaceId -> 该空间的主目录
    space_path = {}
    sdir = home / "space-history" / "spaces"
    if sdir.is_dir():
        for f in sdir.glob("*.json"):
            d = _read_json(f)
            if not isinstance(d, dict):
                continue
            snaps = [s for s in (d.get("snapshots") or []) if isinstance(s, dict)]
            if not snaps:
                continue
            last = max(snaps, key=lambda s: s.get("at") or 0)
            p = str(last.get("primaryFolderPath") or "").strip()
            if p:
                space_path[str(d.get("spaceId") or f.stem)] = p

    # 会话 -> 当前所属 space（取时间最新的一条，migrate 排在最后）
    conv_space = {}
    cdir = home / "space-history" / "conversations"
    if cdir.is_dir():
        for f in cdir.glob("*.json"):
            d = _read_json(f)
            if not isinstance(d, dict):
                continue
            hist = [s for s in (d.get("spaceIdHistory") or []) if isinstance(s, dict)]
            if not hist:
                continue
            last = max(hist, key=lambda s: s.get("at") or 0)
            cid = str(d.get("sessionId") or f.stem)
            conv_space[cid] = str(last.get("spaceId") or "")

    # 会话 -> 客户端里显示的名字；顺带记下侧边栏里的项目，用于没有迁移记录的会话
    titles, snap_space = {}, {}
    for f in home.glob("*/sidebar-list-snapshot.json"):
        d = _read_json(f)
        if not isinstance(d, dict):
            continue
        for it in d.get("items") or []:
            if not isinstance(it, dict):
                continue
            cid = str(it.get("id") or "")
            if not cid:
                continue
            t = str(it.get("title") or "").strip()
            if t:
                titles[cid] = t[:200]
            sp = it.get("space")
            if isinstance(sp, dict) and str(sp.get("name") or "").strip():
                snap_space[cid] = str(sp["name"]).strip()

    projects = {}
    for cid, space_id in conv_space.items():
        p = space_path.get(space_id)
        if p:
            projects[cid] = p
    for cid, p in snap_space.items():
        projects.setdefault(cid, p)

    _WB_OVERLAY_CACHE[source] = (now, projects, titles)
    return projects, titles


def apply_wb_overlay(con):
    """按 WorkBuddy 自己的记录覆盖索引里的 project / title。返回改动行数。"""
    n = 0
    for source in WB_SOURCES:
        projects, titles = wb_overlay(source)
        if not projects and not titles:
            continue
        prefix = source + "|"
        rows = con.execute(
            "select sid,title,project,project_name from session where source=?",
            (source,)).fetchall()
        for row in rows:
            sid = row["sid"]
            cid = sid[len(prefix):] if sid.startswith(prefix) else sid
            cand = titles.get(cid)
            if cand and len(cand) >= 6 and not _WB_GENERIC_TITLE.match(cand):
                new_title = cand
            else:
                new_title = row["title"]
            new_project = projects.get(cid) or row["project"]
            new_name = project_name(new_project)
            if (new_title, new_project, new_name) != (row["title"], row["project"], row["project_name"]):
                con.execute(
                    "update session set title=?,project=?,project_name=? where sid=?",
                    (new_title, new_project, new_name, sid))
                n += 1
    return n



def drop_session(con, sid):
    con.execute("delete from msg_fts where sid=?", (sid,))
    con.execute("delete from session where sid=?", (sid,))
    con.execute("delete from desktop_signal where sid=?", (sid,))


def drop_inactive_raccoon_profiles(con, active):
    others = con.execute("select sid from session where source='raccoon' and src_file<>?",
                         (str(active),)).fetchall()
    for row in others:
        drop_session(con, row["sid"])
    con.execute("delete from file where source='raccoon' and path<>?", (str(active),))


def store_session(con, p: Parsed):
    sid = f"{p.source}|{p.sid}"
    drop_session(con, sid)
    con.execute(
        "insert into session(sid,source,label,title,project,project_name,started,ended,"
        "day,n_msg,models,branch,src_file,artifacts,auto) values(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (sid, p.source, p.label, p.title or "(无标题)", p.project, project_name(p.project),
         p.started, p.ended, day_of(p.ended or p.started), len(p.messages),
         ",".join(sorted(p.models))[:200], p.branch, p.src_file,
         "\n".join(sorted(p.artifacts)), p.auto))
    if p.signal:
        con.execute("insert or replace into desktop_signal values(?,?,?,?,?)", (sid, *p.signal))
    con.executemany(
        "insert into msg_fts(body,sid,role,ts,day,seq) values(?,?,?,?,?,?)",
        [(text, sid, role, ts, day_of(ts), seq)
         for seq, (ts, role, text) in enumerate(p.messages, 1)])


def refresh(con, sources, force=False, log=None):
    """增量刷新：按 mtime+size 只重读变过的会话文件。"""
    say = log or (lambda *_: None)
    t0 = time.time()
    with IDX_LOCK:
        seen, n_new, n_upd, n_skip = set(), 0, 0, 0
        existing = {r["path"]: r["sig"] for r in con.execute("select path,sig from file")}

        def handle(path, parsed_list, source, sig):
            nonlocal n_new, n_upd
            sp = str(path)
            if sp in existing:
                n_upd += 1
            else:
                n_new += 1
            keep = {f"{source}|{p.sid}" for p in parsed_list}
            old = {r["sid"] for r in con.execute(
                "select sid from session where src_file=?", (sp,))}
            for gone in old - keep:
                drop_session(con, gone)
            for p in parsed_list:
                store_session(con, p)
            con.execute("insert or replace into file(path,sig,source) values(?,?,?)",
                        (sp, sig, source))

        con.execute("begin")
        try:
            for sid, label, kind, roots in sources:
                b_new, b_upd = n_new, n_upd
                files = roots if kind == "raccoon_sqlite" else iter_files(roots, KIND_PATTERN.get(kind, "*.jsonl"))
                for f in files:
                    seen.add(str(f))
                    try:
                        # 真增量：sig 没变就只 stat 不解析。以前先 parse 再在
                        # handle 里查 sig，等于每轮把全部会话文件重读一遍。
                        try:
                            sig = file_sig(f)
                        except FileNotFoundError:
                            if kind == "raccoon_sqlite" and f.parent.parent.is_dir():
                                drop_inactive_raccoon_profiles(con, f)
                            raise
                        if not force and existing.get(str(f)) == sig:
                            n_skip += 1
                            continue
                        if kind == "opencode_db":
                            handle(f, parse_opencode_db(f, sid, label), sid, sig)
                        elif kind == "copilot_db":
                            handle(f, parse_copilot_db(f, sid, label), sid, sig)
                        elif kind == "dsh_jsonl_zst":
                            if DSH_FILE.match(f.name):
                                handle(f, parse_dsh_file(f, sid, label), sid, sig)
                        elif kind == "trae_memory":
                            handle(f, parse_trae_memory(f), sid, sig)
                        elif kind == "astudio_rollout":
                            handle(f, parse_astudio_rollout(f, sid, label), sid, sig)
                        elif kind == "gemini_db":
                            handle(f, parse_gemini_antigravity(f, sid, label), sid, sig)
                        elif kind == "doubao_trajectory":
                            handle(f, parse_doubao_trajectory(f, sid, label), sid, sig)
                        elif kind == "raccoon_sqlite":
                            # 记录读取前的签名；快照之后提交的写入留给下一轮。
                            parsed = parse_raccoon_db(f, sid, label)
                            con.execute("savepoint raccoon_source")
                            try:
                                handle(f, parsed, sid, sig)
                                drop_inactive_raccoon_profiles(con, f)
                            except Exception:
                                con.execute("rollback to raccoon_source")
                                raise
                            finally:
                                con.execute("release raccoon_source")
                        else:
                            handle(f, parse_transcript_file(f, sid, label), sid, sig)
                    except Exception as e:
                        say(f"  ! {f.name}: {type(e).__name__}: {e}")
                touched = (n_new - b_new) + (n_upd - b_upd)
                say(f"  {label}: " + (f"索引 {touched} 个记录文件" if touched else "无变化"))

            for r in list(con.execute("select path,source from file")):
                if r["path"] not in seen and not Path(r["path"]).exists():
                    for s in list(con.execute("select sid from session where src_file=?",
                                              (r["path"],))):
                        drop_session(con, s["sid"])
                    con.execute("delete from file where path=?", (r["path"],))
            con.execute("insert or replace into meta(k,v) values('last_refresh',?)",
                        (str(time.time()),))
            apply_wb_overlay(con)
            con.execute("commit")
        except Exception:
            con.execute("rollback")
            raise
        stats = {"new": n_new, "updated": n_upd, "skipped": n_skip, "secs": time.time() - t0}
    say(f"刷新完成：新增 {n_new}、更新 {n_upd}、未变 {n_skip}，耗时 {stats['secs']:.1f}s")
    return stats


def rebuild(con, sources, log=None):
    with IDX_LOCK:
        # 其他来源维持原全量重建语义；小浣熊读到完整快照后再替换旧数据。
        con.execute("begin")
        try:
            con.execute("delete from msg_fts where sid not in (select sid from session where source='raccoon')")
            con.execute("delete from session where source<>'raccoon'")
            con.execute("delete from file where source<>'raccoon'")
            con.execute("commit")
        except Exception:
            con.execute("rollback")
            raise
        return refresh(con, sources, force=True, log=log)


# 标题规则升级后的一次性回填：老索引里 Codex 系会话的标题全是注入包装的抬头
# （"AGENTS.md instructions for ..."），按现行规则从 user 消息重算。
# 只动"标题由解析器推导"的来源；Trae 这类产品自带的标题不碰。
DERIVED_TITLE_SOURCES = ("codex", "codex-desktop")
TITLE_SCHEMA_VERSION = 4


def retitles(con):
    """按现行标题规则重算 Codex 系会话的 title。靠 PRAGMA user_version 记账，
    跑过就不再跑。msg_fts 按 rowid 顺序整表扫一遍（每场内部即 seq 顺序）。"""
    with IDX_LOCK:
        ver = con.execute("pragma user_version").fetchone()[0]
        if ver >= TITLE_SCHEMA_VERSION:
            return 0
        picks = {}
        for row in con.execute("select sid, body from msg_fts where role='user'"):
            sid = row["sid"]
            if picks.get(sid):
                continue
            pick = _title_from_user(row["body"])
            if pick:
                picks[sid] = pick[:160]
        marks = ",".join("?" * len(DERIVED_TITLE_SOURCES))
        rows = con.execute(
            f"select sid,title from session where source in ({marks})",
            DERIVED_TITLE_SOURCES).fetchall()
        n = 0
        for r in rows:
            t = picks.get(r["sid"])
            if t and t != r["title"]:
                con.execute("update session set title=? where sid=?", (t, r["sid"]))
                n += 1
        con.execute(f"pragma user_version={TITLE_SCHEMA_VERSION}")
        return n


# --------------------------------------------------------------------------
# 检索
# --------------------------------------------------------------------------

RUN_RE = re.compile(r"[A-Za-z0-9]+(?:[._\-][A-Za-z0-9]+)*|[\u3400-\u4dbf\u4e00-\u9fff]+")


def split_terms(q):
    """先按空白切，再在 ASCII↔中文 交界处切：「ChatGPT打不开」→ 两个线索。

    只有当切出的每块都 ≥2 字、且拼回去恰好等于原串时才切；
    文件名（带点）、带标点的串、含单字的串都保持原样，免得 AND 语义把它们查死。
    """
    out = []
    for tok in re.split(r"\s+", (q or "").strip()):
        if not tok:
            continue
        parts = RUN_RE.findall(tok)
        if len(parts) > 1 and "".join(parts) == tok and all(len(p) >= 2 for p in parts):
            out += parts
        else:
            out.append(tok)
    return out[:8]


def cjk_blocks(term, size=3):
    return [term[i:i + size] for i in range(0, len(term) - size + 1, size)]


def scope_sql(sources, day_from, day_to, alias):
    conds, params = [], []
    if sources:
        conds.append(f"{alias}.source in ({','.join('?' * len(sources))})")
        params += list(sources)
    if day_from:
        conds.append(f"{alias}.day >= ?")
        params.append(day_from)
    if day_to:
        conds.append(f"{alias}.day <= ?")
        params.append(day_to)
    return (" and " + " and ".join(conds)) if conds else "", params


def fts_match(term):
    return '"' + term.replace('"', '""') + '"'


def term_hits(con, term, sources, day_from, day_to):
    """单个线索 → ({sid: 命中消息数}, 只在标题/项目/产物里命中的 sid 集合)。"""
    cond, params = scope_sql(sources, day_from, day_to, "s")
    counts = {}
    if len(term) >= TRIGRAM_MIN:
        sql = ("select msg_fts.sid sid, count(*) c from msg_fts "
               "join session s on s.sid = msg_fts.sid "
               f"where msg_fts match ?{cond} group by msg_fts.sid")
        try:
            rows = con.execute(sql, (fts_match(term), *params))
        except sqlite3.OperationalError:
            rows = []
    else:
        sql = ("select msg_fts.sid sid, count(*) c from msg_fts "
               "join session s on s.sid = msg_fts.sid "
               f"where instr(lower(msg_fts.body),?)>0{cond} group by msg_fts.sid")
        rows = con.execute(sql, (term.lower(), *params))
    for r in rows:
        counts[r["sid"]] = r["c"]

    like = f"%{term.lower()}%"
    meta = {r["sid"] for r in con.execute(
        "select sid from session where lower(title) like ? or lower(project) like ? "
        "or lower(project_name) like ? or lower(artifacts) like ? or lower(src_file) like ?",
        (like,) * 5)}
    for sid in meta:
        counts.setdefault(sid, 0)
    return counts, meta


def display_label(meta):
    return DISPLAY_NAMES.get(meta["source"], meta["label"])


def trae_id(path):
    """摘要文件的 ID 指向对话。摘要每行的 message_id 只指向一轮。"""
    m = re.fullmatch(r'session_memory_([0-9a-f]{24})\.jsonl', re.split(r'[/\\]',path or '')[-1])
    return m[1] if m else ''


_TRAE_TITLES = (0, {}, {})


def trae_titles():
    """只读取客户端已展示的标题。一个会话编号关联多个账号时弃用该映射。"""
    global _TRAE_TITLES
    now = time.monotonic()
    stamp, cached, _ = _TRAE_TITLES
    if stamp and now-stamp < 90:
        return cached
    root = Path(os.environ.get('APPDATA', '')) / 'Trae CN'
    if not root.is_absolute():
        return {}
    names, owners, conflicts = {}, {}, set()
    def record(item):
        key = item.get('chat_session_id')
        title = item.get('title')
        user = item.get('user_id')
        if not isinstance(key,str) or not user or not isinstance(title, str) or not title.strip() or len(title)>200:
            return
        if not re.fullmatch('[a-f0-9]{24}',key) or not re.fullmatch('[0-9]{1,32}',str(user)):
            return
        if owners.setdefault(key,str(user)) != str(user):
            conflicts.add(key)
        names[key] = title.strip()
    for item in trae_observed().values():
        if isinstance(item,dict) and isinstance(item.get('chat_session_id'),str) and re.fullmatch('[a-f0-9]{24}',item['chat_session_id']):
            record(item)
    # renderer 日志包含 session_updated 事件，摘要本身只含意图。
    pat = re.compile(rb'"chat_session_id":"([a-f0-9]{24})","user_id":"(\d+)","title":("(?:[^"\\\r\n]|\\.){1,450}")')
    try:
        files = sorted((root/'logs').glob('*/window*/renderer*.log'),key=lambda p:p.stat().st_mtime)
        for p in files[-24:]:
            try:
                with p.open('rb') as f:
                    f.seek(max(0,p.stat().st_size-8_000_000))
                    for line in f.read(8_000_000).splitlines():
                        if b'"chat_session_id"' not in line:
                            continue
                        # Same renderer event as the card's live status, independent of field order.
                        _, marker, payload=line.partition(b'Handle event: session_updated ')
                        if marker and len(payload)<=65536:
                            try:
                                event=json.loads(payload)
                            except ValueError:
                                event=None
                            if isinstance(event,dict):
                                record(event)
                                continue
                        for m in pat.finditer(line):
                            try:
                                record(dict(chat_session_id=m[1].decode(), user_id=m[2].decode(), title=json.loads(m[3])))
                            except ValueError:
                                pass
            except OSError:
                continue
    except OSError:
        pass
    state = root/'User/globalStorage/state.vscdb'
    if state.is_file():
        try:
            db = sqlite3.connect(state.as_uri()+'?mode=ro',uri=True,timeout=.15)
            try:
                for (value,) in db.execute("select value from ItemTable where key like 'solo-lite-mode-state-map-%'"):
                    for mode in json.loads(value).values():
                        record(mode.get('session') or {})
            finally:
                db.close()
        except (OSError, ValueError, AttributeError, TypeError, sqlite3.Error):
            pass
    for key in conflicts:
        names[key]=None
    _TRAE_TITLES = (now,names,owners)
    return names


def trae_ide_url(key):
    # Trae CN 的 IDE 历史入口按原账号和 session_id 校验归属。仅用于主动选择 IDE 的情况。
    if not key or not trae_titles().get(key):
        return None
    owner=_TRAE_TITLES[2].get(key,'')
    if not re.fullmatch(r'[0-9]{1,32}',owner) or not re.fullmatch('[a-f0-9]{24}',key):
        return None
    return ('trae-cn://trae.ai-ide/analytics/open-session?version=1&u='+owner+
            '&app_id=6eefa01c-1036-4c7e-9ca5-d891f63bfcd8&session_id='+key)


def with_trae_fields(item):
    if item.get('open_level')=='focus' and item['source'] in _SIDEBAR_CLIENTS:
        item['open_level']='locate'
    if item['source']=='dsh':
        item['title']=dsh_title(item['sid'].partition('|')[2]) or item['title']
    if item['source']==TRAE_SOURCE:
        key = trae_id(item['src_file'])
        if key and trae_titles().get(key,'') is not None:
            item['resume_id']=key
            item['title']=trae_titles().get(key) or item['title']
    return item


def trae_groups(con):
    groups={}
    for row in con.execute("select sid,project,src_file from session where source=?",(TRAE_SOURCE,)):
        key=trae_id(row['src_file'])
        if key and trae_titles().get(key,'') is not None:
            groups[row['sid']]=(row['project'],key)
    return groups


def merge_trae(rows):
    result, groups = [], {}
    for row in rows:
        key = row.get('resume_id') if row['source']==TRAE_SOURCE else None
        if key:
            key=(row.get('project',''),key)
        if not key or key not in groups:
            if key:
                groups[key] = row
            result.append(row)
            continue
        # 保留第一条命中的 sid 和片段，详情以它为定位锚点。
        group = groups[key]
        group['n_msg'] += row['n_msg']
        group['hits'] += row['hits']
        for field, fn in (('started', min), ('ended', max)):
            if row.get(field):
                group[field] = fn(group.get(field) or row[field],row[field])
    return result


def session_json(meta, hits=0, score=0, snips=None, is_auto=None):
    """session 行 → 前端卡片要的字段；检索和浏览两条路共用这一份。"""
    return with_trae_fields({
        "sid": meta["sid"], "label": display_label(meta), "source": meta["source"],
        "title": meta["title"], "project": meta["project"],
        "project_name": meta["project_name"], "started": meta["started"],
        "ended": meta["ended"], "day": meta["day"], "n_msg": meta["n_msg"],
        "models": [m for m in (meta["models"] or "").split(",") if m],
        "branch": meta["branch"], "src_file": meta["src_file"],
        "artifacts": [a for a in (meta["artifacts"] or "").split("\n") if a],
        "hits": hits, "score": score, "snippets": snips or [],
        "open_level": opener_for(meta["source"], meta["sid"])["level"],
        "auto": int(bool(meta["auto"] if is_auto is None else is_auto)),
    })


def session_index(con):
    """整份会话元数据（不含消息正文）给前端做即时筛选与排序。
    本机回环传 1MB 只要十几毫秒，比每次点标签都跑一趟数据库快得多。"""
    with NO_LOCK:
        rows = con.execute(
            "select * from session order by coalesce(ended,started) desc").fetchall()
    out = []
    for m in rows:
        d = session_json(m)
        d["artifacts"] = d["artifacts"][:14]
        out.append(d)
    return merge_trae(out)


def recent_sessions(con, sources=None, day_from=None, day_to=None, limit=60,
                    hide_auto=False, project=None, project_query=None):
    """没输关键词时的浏览：按时间倒序列出筛选范围内的会话，返回 (结果, 符合筛选的总数)。
    产品标签因此能单独当筛选器用——想只看某个 Agent 的历史，点标签就行，不必先想一个词。"""
    limit = max(1, min(limit, 300))
    conds, params = [], []
    if sources:
        conds.append("source in (%s)" % ",".join("?" * len(sources)))
        params += list(sources)
    if day_from:
        conds.append("day>=?")
        params.append(day_from)
    if day_to:
        conds.append("day<=?")
        params.append(day_to)
    if hide_auto:
        conds.append("auto=0")
    if project:
        conds.append("project_name=?")
        params.append(project)
    w = (" where " + " and ".join(conds)) if conds else ""
    with NO_LOCK:
        rows = con.execute("select * from session" + w
                           + " order by coalesce(ended,started) desc", params).fetchall()
        if project_query:
            needle = project_query.casefold().replace("\\", "/")
            rows = [row for row in rows if needle in (row["project"] or "").casefold().replace("\\", "/")
                    or needle in (row["project_name"] or "").casefold()]
    merged=merge_trae([session_json(r) for r in rows])
    return merged[:limit], len(merged)


def search(con, q, sources=None, day_from=None, day_to=None, limit=60, sort="relevance",
           hide_auto=False, project=None, project_query=None):
    terms = split_terms(q)
    if not terms:
        return []
    limit = max(1, min(limit, 300))
    with NO_LOCK:
        per_term = [term_hits(con, t, sources, day_from, day_to) for t in terms]
        cand = set(per_term[0][0])
        for counts, _ in per_term[1:]:
            cand &= set(counts)
        if not cand and len(terms) == 1 and len(terms[0]) >= 6 \
                and re.fullmatch(r"[\u3400-\u4dbf\u4e00-\u9fff]+", terms[0]):
            # 整串查不到：多半是把几个关键词连着粘在一起了。退化成 3 字块 OR，
            # 但要求至少两块同时命中，避免单块把无关会话捞上来。
            blocks = [b for b in cjk_blocks(terms[0]) if len(b) >= TRIGRAM_MIN]
            if len(blocks) >= 2:
                per_term = [term_hits(con, b, sources, day_from, day_to) for b in blocks]
                seen = {}
                for counts, _ in per_term:
                    for sid in counts:
                        seen[sid] = seen.get(sid, 0) + 1
                cand = {sid for sid, k in seen.items() if k >= 2}
        if project:
            cand &= {r["sid"] for r in con.execute(
                "select sid from session where project_name=?", (project,))}
        scope, params = scope_sql(sources, day_from, day_to, "s")
        if scope:
            cand &= {r["sid"] for r in con.execute("select s.sid from session s where 1=1" + scope, params)}
        if project_query:
            needle = project_query.casefold().replace("\\", "/")
            cand &= {r["sid"] for r in con.execute("select sid,project,project_name from session")
                     if needle in (r["project"] or "").casefold().replace("\\", "/")
                     or needle in (r["project_name"] or "").casefold()}
        if not cand:
            return []
        auto = {r["sid"] for r in con.execute(
            f"select sid from session where auto=1 and sid in ({','.join('?' * len(cand))})",
            tuple(cand))}
        if hide_auto:
            cand -= auto
            if not cand:
                return []

        scored = []
        for sid in cand:
            score = hits = 0
            for counts, meta_only in per_term:
                n = counts.get(sid, 0)
                hits += n
                score += min(n, 20) + (6 if sid in meta_only else 0)
            if sid in auto:
                score *= 0.35      # 产品自动任务排在真人对话后面，但不消失
            scored.append((score, hits, sid))
        if sort in ("time", "time_asc"):
            times = {r["sid"]: r["ended"] or r["started"] or 0 for r in con.execute(
                "select sid,ended,started from session")}
            scored.sort(key=lambda t: (times.get(t[2], 0), t[2]), reverse=sort == "time")
        else:
            scored.sort(key=lambda t: -t[0])
        # 先按会话去重，避免同一场的多轮摘要挤掉其他结果。
        if any(item[2].startswith(TRAE_SOURCE+'|') for item in scored):
            groups=trae_groups(con)
            ranked={}
            for score,hits,sid in scored:
                first=groups.get(sid,sid)
                if first not in ranked:
                    ranked[first]=(score,hits,sid)
                else:
                    a,b,c=ranked[first]
                    ranked[first]=(a,b+hits,c)
            scored=list(ranked.values())
        top = scored[:limit]
        ids = [t[2] for t in top]

        infos = {r["sid"]: dict(r) for r in con.execute(
            f"select * from session where sid in ({','.join('?' * len(ids))})", ids)}
        snips = fetch_snippets(con, terms, ids)
        results = []
        for score, hits, sid in top:
            meta = infos.get(sid)
            if not meta:
                continue
            snips_ = snips.get(sid, [])
            if not snips_:
                html = meta_snippet(meta, terms)
                if html:
                    snips_ = [{"role": "meta", "ts": meta["ended"] or meta["started"],
                               "day": meta["day"], "html": html}]
            results.append(session_json(meta, hits, score, snips_, sid in auto))
    if sort == "time":
        results.sort(key=lambda r: -(r["ended"] or r["started"] or 0))
    elif sort == "time_asc":
        results.sort(key=lambda r: (r["ended"] or r["started"] or 0))
    return merge_trae(results)


def fetch_snippets(con, terms, sids):
    """给最靠前的若干结果取带高亮的上下文片段。

    每个会话单独取最近 6 条（row_number 分区），只回传命中位置附近的小窗口。
    不能用一个全局 limit：SQLite 按 rowid 截断，消息量最大的数据源会把后面的
    数据源全部挤光，表现就是它们明明命中几十次却一条片段都没有。
    """
    out = {s: [] for s in sids}
    if not sids:
        return out
    marks = ",".join("?" * len(sids))
    rn = "row_number() over (partition by msg_fts.sid order by role not in ('user','assistant'), msg_fts.ts desc) rn from msg_fts "
    cols = "select msg_fts.sid sid, msg_fts.role role, msg_fts.ts ts, msg_fts.day day, msg_fts.seq seq, "
    for term in terms:
        picked = []
        if len(term) >= TRIGRAM_MIN:
            # snippet() 不能和窗口函数同层使用，也不允许在 join 之后再取（会退化成文档开头且无高亮），
            # 所以先按会话挑出 rowid，再对这批 rowid 单独取高亮片段。
            sel = (cols + "msg_fts.rowid rid, " + rn
                   + f"where msg_fts match ? and msg_fts.sid in ({marks})")
            try:
                picked = [(r["sid"], r["role"], r["ts"], r["day"], r["rid"], r["seq"])
                          for r in con.execute(f"select * from ({sel}) where rn <= 6",
                                               (fts_match(term), *sids))]
            except sqlite3.OperationalError:
                picked = []
            rids = [p[4] for p in picked]
            snips = {}
            if rids:
                sql = ("select msg_fts.rowid rid, snippet(msg_fts,0,char(1),char(2),' … ',20) txt "
                       f"from msg_fts where msg_fts match ? and msg_fts.rowid in "
                       f"({','.join('?' * len(rids))})")
                try:
                    snips = {r["rid"]: r["txt"] for r in con.execute(sql, (fts_match(term), *rids))}
                except sqlite3.OperationalError:
                    snips = {}
            for sid, role, ts, day, rid, seq in picked:
                if rid in snips:
                    html = esc(snips[rid]).replace("\x01", "<b>").replace("\x02", "</b>")
                    out[sid].append({"role": role, "ts": ts, "day": day, "seq": seq, "html": html})
        else:
            low = term.lower()
            sel = (cols + "substr(msg_fts.body, max(1, instr(lower(msg_fts.body), ?) - 70), 280) txt, "
                   + rn + f"where instr(lower(msg_fts.body),?)>0 and msg_fts.sid in ({marks})")
            try:
                for r in con.execute(f"select sid,role,ts,day,seq,txt from ({sel}) where rn <= 6",
                                     (low, low, *sids)):
                    out[r["sid"]].append({"role": r["role"], "ts": r["ts"], "day": r["day"],
                                          "seq": r["seq"], "html": make_snippet(r["txt"], [term])})
            except sqlite3.OperationalError:
                pass
    for sid, lst in out.items():
        seen, dedup = set(), []
        for s in sorted(lst, key=lambda x: (x["role"] not in ("user", "assistant"), -(x["ts"] or 0))):
            key = re.sub(r"<[^>]+>", "", s["html"])[:70]
            if key not in seen:
                seen.add(key)
                dedup.append(s)
        out[sid] = dedup[:4]
    return out


def meta_snippet(meta, terms):
    """正文里没有片段时，指出线索命中的其实是标题 / 项目 / 产物名。"""
    low = [t.lower() for t in terms]
    cands = [meta.get("title"), meta.get("project")]
    cands += [a for a in (meta.get("artifacts") or "").split("\n") if a]
    for val in cands:
        v = (val or "").split("\n")[0]
        if v and any(t in v.lower() for t in low):
            return make_snippet(v, terms)
    return ""


def make_snippet(text, terms):
    text = text or ""
    low = text.lower()
    for t in terms:
        i = low.find(t.lower())
        if i >= 0:
            a = max(0, i - 70)
            return ("…" if a else "") + esc(text[a:i]) + "<b>" + esc(text[i:i + len(t)]) \
                + "</b>" + esc(text[i + len(t):i + len(t) + 150])
    return esc(text[:180]) + ("…" if len(text) > 180 else "")


def esc(s):
    return str(s).replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def session_detail(con, sid):
    with NO_LOCK:
        meta = con.execute("select * from session where sid=?", (sid,)).fetchone()
        if not meta:
            return None
        msgs = con.execute(
            "select seq,role,ts,day,body as text from msg_fts where sid=? order by seq",
            (sid,)).fetchall()
    out = dict(meta)
    out["label"] = display_label(meta)
    out["open_level"] = opener_for(meta["source"], meta["sid"])["level"]
    with_trae_fields(out)
    messages=[dict(m) for m in msgs]
    if out.get("resume_id"):
        out['trae_ide_available']=bool(trae_ide_url(out['resume_id']))
        # 不重写已有索引。相同会话跨日的各轮一起展示，命中那一轮保留原序号。
        with NO_LOCK:
            siblings=[other for other,group in trae_groups(con).items()
                      if other!=sid and group==(out['project'],out['resume_id'])]
            extra=[]
            if siblings:
                marks=','.join('?' for _ in siblings)
                extra=con.execute("select role,ts,day,body as text from msg_fts where sid in ("+marks+")",
                                  siblings).fetchall()
        messages.extend(dict(m,seq=-i) for i,m in enumerate(extra,1))
        messages.sort(key=lambda m:m.get("ts") or 0)
        out["n_msg"]=len(messages)
        if messages:
            out["started"],out["ended"]=messages[0]["ts"],messages[-1]["ts"]
    if out['source'] in ('zcode','opencode'):
        out['terminal_available']=opener_for(out['source'],sid,terminal=True)['level']=='terminal'
    return {"session": out, "messages": messages}


# --------------------------------------------------------------------------
# 跳回原对话
# --------------------------------------------------------------------------

# 只使用客户端处理器识别的路由。旧的 qoder://chat/<id> 只会唤醒窗口。
OPENERS = {
    ".workbuddy": "workbuddy://chat/{sid}",
    ".workbuddy-ai": "workbuddy-ai://chat/{sid}",
    ".qoder-cn": "qoder-cn://chat/open?sessionId={sid}",
    ".qoder": "qoder://chat/open?sessionId={sid}",
}
APP_LINKS = {
    ".qwenworkcn": "qwenwork-cn://notification-click",
    ".catpaw": "catpaw-app://", TRAE_SOURCE: "trae-cn://",
}
DEFAULT_OPENER = {"level": "file", "kind": "file"}
OPEN_TEXT = {"chat": "已向客户端发送会话链接", "terminal": "已在终端请求恢复会话",
             "app": "已请求打开应用", "file": "已请求定位原始记录"}


def protocol_exe(scheme):
    """仅从安装程序注册的协议确定其自带工具的位置，不执行注册表命令。"""
    if os.name != "nt":
        return None
    import winreg
    try:
        cmd = winreg.QueryValue(winreg.HKEY_CLASSES_ROOT, scheme + r"\shell\open\command")
        match = re.match(r'^"([^"]+\.exe)"', cmd, re.I)
        if match and Path(match[1]).is_absolute():
            return Path(match[1])
    except OSError:
        pass
    return None


def executable(name):
    # 仅从绝对 PATH 目录查找工具，绝不在会话工作目录查找或执行 cmd 脚本。
    paths = os.environ.get("PATH", "").split(os.pathsep)
    for folder in paths:
        candidate = Path(folder.strip('"')) / name
        if candidate.is_absolute() and candidate.is_file():
            return candidate
    return None


def local_routes():
    routes = {}
    if os.name == "nt":
        import winreg
        try:
            with winreg.OpenKey(winreg.HKEY_CLASSES_ROOT, "codex") as key:
                winreg.QueryValueEx(key, "URL Protocol")
                routes["codex"] = "codex://threads/{sid}"
        except OSError:
            pass
    node = executable("node.exe")
    if "codex" not in routes:
        cli = executable("codex.exe")
        shim = executable("codex.cmd")
        script = shim and shim.parent / "node_modules/@openai/codex/bin/codex.js"
        if cli:
            routes["codex"] = (str(cli), "resume", "{sid}")
        elif node and script and script.is_file():
            routes["codex"] = (str(node), str(script), "resume", "{sid}")
    claude = executable("claude.exe")
    if claude:
        routes[".claude"] = (str(claude), "--resume", "{sid}")
    for source, scheme, exe, rel, flag in (
        ("opencode", "opencode", "opencode.exe", "opencode-cli.exe", "--session"),
        ("zcode", "zcode", "zcode.exe", "glm/zcode.cjs", "--resume"),
    ):
        app = protocol_exe(scheme)
        if not app or app.name.lower() != exe:
            continue
        tool = app.parent / "resources" / rel
        if tool.is_file() and (source == "opencode" or node):
            prefix = (str(node),) if source == "zcode" else ()
            routes[source] = (*prefix, str(tool), flag, "{sid}")
    return routes


def chat_targets(root, source):
    """桌面库有自己的会话标识。找不到唯一映射时保留应用入口。"""
    if not root.is_absolute():
        return {}
    if source == ".qwenworkcn":
        paths = (root / "QwenWorkCN/data").glob("agents*.db")
        sql = "select session_id, chat_id, id from sub_chats where session_id is not null"
    else:
        name = "com.qodercn.app.stable" if source == ".qoder-cn" else "com.qoder.app.stable"
        paths = [root / name / "main.sqlite"]
        sql = "select session_id from chat_sessions where deleted_at is null"
    targets = {}
    for path in paths:
        if not path.is_file() or not path.is_absolute():
            continue
        try:
            db = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=.15)
            try:
                query=sql
                if source=='.qwenworkcn':
                    # Deleted chats can leave their sub_chats intact. The notification
                    # handler still accepts the URL but cannot navigate to that parent.
                    columns={x[1] for x in db.execute('pragma table_info(chats)')}
                    if columns:
                        query=('select s.session_id,s.chat_id,s.id from sub_chats s '
                               'join chats c on c.id=s.chat_id where s.session_id is not null')
                        if 'deleted_at' in columns:
                            query+=' and c.deleted_at is null'
                elif 'deleted_at' not in {x[1] for x in db.execute('pragma table_info(chat_sessions)')}:
                    query='select session_id from chat_sessions'
                for sid, *ids in db.execute(query):
                    if not sid or not all(ids):
                        continue
                    target = tuple(str(v) for v in ids)
                    if targets.setdefault(sid, target) != target:
                        targets[sid] = None
            finally:
                db.close()
        except sqlite3.Error:
            continue
    return targets


# 按来源短暂复用查询，避免绘制一屏卡片时每个会话打开一次数据库。
_ROUTE_CACHE = {}


def route_data(source, refresh=False):
    now = time.monotonic()
    at, data = _ROUTE_CACHE.get(source, (-60, None))
    if refresh or now - at > 30:
        data = (local_routes() if source == "cli"
                else chat_targets(Path(os.environ.get("APPDATA", "")), source))
        _ROUTE_CACHE[source] = (now, data)
    return data



# 只向已有客户端的单实例窗口交付本地索引中生成的会话链接。禁止传递自定义命令行。
CLIENTS = {
    'codex': ('ChatGPT.exe', 'Codex.exe'), '.workbuddy': ('WorkBuddy-app.exe',),
    '.workbuddy-ai': ('WorkBuddyAI-app.exe',), 'trae-cn': ('Trae CN.exe',),
    'zcode': ('ZCode.exe',), 'opencode': ('OpenCode.exe',),
    '.qoder-cn': ('Qoder CN.exe', 'QoderCN.exe'), '.qoder': ('Qoder.exe',),
    '.qwenworkcn': ('QwenWorkCN.exe', 'QwenWork CN.exe'), 'raccoon': ('商汤小浣熊.exe',),
    'doubao': ('Doubao.exe',), 'astudio': ('AStudio.exe',),
    '.catpaw': ('妙手.exe',), 'dsh': ('DeepSeek Harness.exe',), 'antigravity': ('Antigravity.exe',)
}


# Shell.Application 自身可能在调用进程内运行。必须取得桌面 Explorer 的
# Document.Application，否则从打包客户端启动的 AgentFind 会把包身份传给下游。
_DESKTOP_OPEN = r"""
$ErrorActionPreference='Stop'
$target=[Console]::In.ReadToEnd() | ConvertFrom-Json
$handle=0
$desktop=(New-Object -ComObject Shell.Application).Windows().FindWindowSW(0,$null,8,[ref]$handle,1)
if(!$handle -or $desktop.FullName -ine (Join-Path $env:SystemRoot 'explorer.exe')){exit 2}
$desktop.Document.Application.ShellExecute([string]$target.path,'','','open',1)
"""
_APP_IDS = {'astudio':'cn.xfyun.acode', 'doubao':'Doubao.ChatApp'}
_HISTORY_SCHEMES = {'dsh':'dsh', 'antigravity':'antigravity', 'raccoon':'raccoon-work',
                    TRAE_SOURCE:'trae-cn','zcode':'zcode','opencode':'opencode','.catpaw':'catpaw-app'}
_WINDOW_LOCKS = {s:threading.Lock() for s in CLIENTS}
_LAST_START = {}


def launch_desktop(source, url=None):
    """只接受固定应用标识、经核对的安装路径或本地生成的会话链接。"""
    if url:
        schemes={s:link.split(':')[0] for s,link in {**APP_LINKS,**OPENERS}.items()}
        schemes.update({'codex':'codex','.qoder':'qoder','.qoder-cn':'qoder-cn'})
        if (source not in schemes or not url.startswith(schemes[source]+'://')
                or not re.fullmatch(r'[A-Za-z0-9_:/?&=%.-]{1,1024}',url)):
            raise ValueError('无法确认应用链接')
        target=url
    elif source in _APP_IDS:
        target='shell:AppsFolder\\'+_APP_IDS[source]
    else:
        app=protocol_exe(_HISTORY_SCHEMES[source])
        if not app or app.name.lower() not in {n.lower() for n in CLIENTS[source]} or not app.is_file():
            raise ValueError('找不到对应的已安装客户端')
        target=str(app)
    ps=Path(os.environ.get('SystemRoot',''))/'System32/WindowsPowerShell/v1.0/powershell.exe'
    if not ps.is_absolute() or not ps.is_file():
        raise ValueError('无法调用 Windows 桌面')
    try:
        result=subprocess.run([str(ps),'-NoLogo','-NoProfile','-NonInteractive','-Command',_DESKTOP_OPEN],
                              input=json.dumps({'path':target}).encode('ascii'),
                              stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                              timeout=8,creationflags=subprocess.CREATE_NO_WINDOW)
    except subprocess.TimeoutExpired:
        raise ValueError('桌面启动响应超时，请检查客户端窗口') from None
    if result.returncode:
        raise ValueError('Windows 桌面未能打开应用，请检查安装状态')


def client_running(source):
    """托盘、启动中或标题尚未就绪的窗口可能不在 EnumWindows 的候选中。"""
    if os.name!='nt':
        return False
    class ProcessEntry(ctypes.Structure):
        _fields_=[('size',wt.DWORD),('usage',wt.DWORD),('pid',wt.DWORD),
                  ('heap',ctypes.c_size_t),('module',wt.DWORD),('threads',wt.DWORD),
                  ('parent',wt.DWORD),('priority',wt.LONG),('flags',wt.DWORD),
                  ('exe',wt.WCHAR*260)]
    names={name.lower() for name in CLIENTS[source]}
    k=ctypes.WinDLL('kernel32',use_last_error=True)
    k.CreateToolhelp32Snapshot.restype=wt.HANDLE
    h=k.CreateToolhelp32Snapshot(2,0)
    if h==wt.HANDLE(-1).value:
        raise ValueError('无法确认应用运行状态')
    entry=ProcessEntry()
    entry.size=ctypes.sizeof(entry)
    try:
        more=k.Process32FirstW(wt.HANDLE(h),ctypes.byref(entry))
        while more:
            if entry.exe.lower() in names:
                return True
            more=k.Process32NextW(wt.HANDLE(h),ctypes.byref(entry))
        if ctypes.get_last_error()!=18:  # ERROR_NO_MORE_FILES
            raise ValueError('无法确认应用运行状态')
        return False
    finally:
        k.CloseHandle(wt.HANDLE(h))


def open_desktop(con,source,sid,op,url):
    # 同一应用串行查找/启动。冷启动阶段不能让第二次点击再次创建进程。
    lock=_WINDOW_LOCKS[source]
    if not lock.acquire(blocking=False):
        return {'error':'正在定位会话，请稍候'}
    try:
        ide=op['kind']=='trae-ide'
        client=None if ide else desktop_client(source)
        if client is None and not ide and client_running(source):
            for _ in range(8):
                time.sleep(.25)
                client=desktop_client(source)
                if client:
                    break
            if not client and source!='astudio':
                return {'error':'应用进程已在运行，但没有可识别的窗口。请从托盘恢复后再试'}
        if client is None:
            if time.monotonic()-_LAST_START.get(source,-60)<20:
                return {'error':'应用正在启动，请稍候'}
            _LAST_START[source]=time.monotonic()
            launch_desktop(source,url)
            if ide:
                return {'ok':True,'level':'trae-ide','text':'已发送 IDE 历史链接，是否可用由 Trae 校验','copy':''}
            if op['kind']!='focus':
                return {'ok':True,'level':op['level'],'text':OPEN_TEXT[op['level']],
                        'copy':''}
            if op['level']=='locate':
                return open_sidebar(con,source,sid,None)
            return history_hint(con,source,sid,'已请求启动应用')
        if op['level']=='locate':
            return open_sidebar(con,source,sid,client)
        if op['kind']=='focus':
            return history_hint(con,source,sid,client())
        if op['level']=='chat':
            client(url)
            return {'ok':True,'level':'chat','text':'已将会话链接交给原窗口','copy':''}
        message=client()
        return {'ok':True,'level':'app','text':message,'copy':''}
    finally:
        lock.release()


def window_ready(u,w):
    # WM_NULL 只检查窗口消息循环。操作侧栏还需前台、进程和界面检查。
    if not u.IsWindowEnabled(w):
        raise ValueError('客户端窗口暂不可用，请先处理应用中的对话框')
    if u.IsHungAppWindow(w) or not u.SendMessageTimeoutW(w,0,0,0,0x23,220,None):
        raise ValueError('客户端窗口暂无响应，已停止切换，未另开窗口')


def foreground_client(u,w,still_owner):
    def check():
        if not still_owner() or not u.IsWindowVisible(w):
            raise ValueError('窗口已关闭或隐藏，请从托盘恢复应用')
        window_ready(u,w)
    check()
    if u.IsIconic(w):
        # 只向可见、已最小化的窗口投递系统还原请求。不要强制显示托盘窗口。
        if not u.PostMessageW(w,0x0112,0xF120,0):  # WM_SYSCOMMAND / SC_RESTORE
            raise ValueError('无法还原窗口，请从任务栏切换')
        for _ in range(8):
            time.sleep(.05)
            if not u.IsIconic(w):
                break
        else:
            raise ValueError('窗口仍在最小化，请从任务栏切换')
        check()
    if not still_owner() or not u.IsWindowVisible(w):
        raise ValueError('窗口已关闭或隐藏，请从托盘恢复应用')
    if not u.SetForegroundWindow(w):
        # Windows may complete a foreground handoff asynchronously.
        target = getattr(w, 'value', w)
        for _ in range(6):
            if u.GetForegroundWindow() == target and still_owner():
                break
            time.sleep(.05)
        else:
            # 前台锁超时极大（ForegroundLockTimeout 实测可达 0x7FFFFFFF）时，后台进程裸调
            # SetForegroundWindow 必败；临时附加前台线程与目标线程输入队列再置前，结束后解除。
            def handoff():
                fg = u.GetForegroundWindow()
                fg_hwnd = getattr(fg, 'value', fg)
                fg_hwnd = fg_hwnd if isinstance(fg_hwnd, int) else 0
                cur_tid = ctypes.windll.kernel32.GetCurrentThreadId()
                fg_tid = u.GetWindowThreadProcessId(wt.HWND(fg_hwnd), None) if fg_hwnd else 0
                t_tid = u.GetWindowThreadProcessId(w, None)
                attached = []
                for tid in (fg_tid, t_tid):
                    if (isinstance(tid, int) and tid and tid != cur_tid and tid not in attached
                            and u.AttachThreadInput(cur_tid, tid, True)):
                        attached.append(tid)
                try:
                    u.BringWindowToTop(w)
                    u.SetForegroundWindow(w)
                    u.SetActiveWindow(w)
                finally:
                    for tid in attached:
                        u.AttachThreadInput(cur_tid, tid, False)
            # 托盘恢复瞬间前台可能是弹层/任务栏，附加置前失败后重来一次（总 sleep 6+2=8）。
            for _ in range(2):
                handoff()
                time.sleep(.1)
                if u.GetForegroundWindow() == target and still_owner():
                    break
            else:
                raise ValueError('窗口未到前台，已取消侧栏操作')
    return '已切回原窗口'


def codex_shared_profiles(pids):
    """Only the native client and Cockpit profiles pointing at this index's store qualify."""
    ps=Path(os.environ.get('SystemRoot',''))/'System32/WindowsPowerShell/v1.0/powershell.exe'
    if not ps.is_absolute() or not ps.is_file():
        return set()
    # Return only PID and profile directory. No account files, credentials or environment.
    script=r"""
    $ErrorActionPreference='Stop'
    [Console]::OutputEncoding=[Text.UTF8Encoding]::new()
    $ids=[Console]::In.ReadToEnd() | ConvertFrom-Json
    Get-CimInstance Win32_Process -Filter "Name='ChatGPT.exe' OR Name='Codex.exe'" | ForEach-Object {
      if($ids -contains $_.ProcessId -and $_.CommandLine -and $_.CommandLine -notmatch '--type='){
        $dir=''
        if($_.CommandLine -match '--user-data-dir'){
          if($_.CommandLine -notmatch '--user-data-dir[= ](?:"([^"]+)"|([^\s"]+))'){return}
          $dir=$Matches[1]+$Matches[2]
        }
        @{pid=$_.ProcessId;dir=$dir} | ConvertTo-Json -Compress
      }
    }
    """
    valid=set()
    try:
        res=subprocess.run([str(ps),'-NoProfile','-NonInteractive','-Command',script],
            input=json.dumps(sorted(pids)).encode(),capture_output=True,timeout=3,creationflags=subprocess.CREATE_NO_WINDOW)
        if res.returncode:
            return valid
        for line in res.stdout.decode('utf-8-sig').splitlines():
            record=json.loads(line)
            directory=record['dir']
            if directory:
                profile=Path(directory)
                runtime=Path(__file__).resolve().parent
                base=runtime.parent if runtime.name=='agentfind-runtime' else HOME/'.agent-cockpit'
                if not re.fullmatch(r'account-\d+-\d+',profile.name) or not profile.is_absolute():
                    continue
                try:
                    if not profile.parent.samefile(base/'instances/codex-desktop'):
                        continue
                    home=base/'chatgpt-auth'/profile.name
                    if not all((home/name).samefile(HOME/'.codex'/name) for name in ('sessions','archived_sessions')):
                        continue
                except OSError:
                    continue
            valid.add(record['pid'])
    except (OSError,ValueError,KeyError,TypeError,subprocess.TimeoutExpired):
        return set()
    return valid


def codex_window(u,found):
    # EnumWindows is in desktop Z order. Prefer a restored main window over minimized/tray ones.
    pids={row[1] for row in found.values()}
    eligible=codex_shared_profiles(pids) if len(pids)>1 else pids
    rows=[row for row in found.values() if row[1] in eligible]
    if not rows:
        raise ValueError('这些 Codex 窗口的共享会话目录未能核实')
    return min(rows,key=lambda row: (not u.IsWindowVisible(wt.HWND(row[0])), bool(u.IsIconic(wt.HWND(row[0])))))


def client_window(u,found):
    # 托盘窗口可能保留关闭前的位图和标题，绝不能把它当作可交互的主界面。
    if len({pid for _,pid,_ in found.values()})>1:
        raise ValueError('检测到多个客户端实例，无法确定会话所属账号')
    visible = {h:row for h,row in found.items() if u.IsWindowVisible(wt.HWND(h))}
    if visible:
        found = visible
    if len(found) > 1:
        raise ValueError('检测到多个客户端窗口，无法确定目标，请先保留一个窗口')
    if not found:
        return None
    return next(iter(found.values()))


_LAST_WAKE = {}


def reserve_tray_wake(source,pid):
    # 在 open_desktop 的同应用锁中执行。客户端恢复前，不反复通知它。
    now=time.monotonic()
    previous=_LAST_WAKE.get(source)
    if previous and previous[0]==pid and now-previous[1]<4:
        raise ValueError('已请求恢复窗口，请稍候')
    _LAST_WAKE[source]=(pid,now)


def restore_raccoon_window(u, w):
    """小浣熊隐藏到托盘时，只能用应用自身入口（second-instance）恢复主窗口。
    绝不外部 SW_SHOW：实测强拉出来的是停在旧画面的死壳（PrintWindow 全黑、鼠标与 Invoke 均无效），
    由应用自己恢复后再点击可正常切换会话。小浣熊不走 WM_COPYDATA，故不需要链接接收窗口。"""
    if u.IsWindowVisible(w):
        return True
    launch_desktop('raccoon')
    for _ in range(15):
        time.sleep(.2)
        if u.IsWindowVisible(w):
            return True
    return False


def desktop_client(source):
    if os.name != 'nt' or source not in CLIENTS:
        return None
    u, k = ctypes.WinDLL('user32'), ctypes.WinDLL('kernel32')
    names = {n.lower() for n in CLIENTS[source]}
    u.FindWindowExW.restype = wt.HWND
    k.OpenProcess.restype = wt.HANDLE
    found = {}
    def pid_for(h):
        pid = wt.DWORD()
        u.GetWindowThreadProcessId(wt.HWND(h), ctypes.byref(pid))
        return pid.value
    def exe_for(pid):
        h = k.OpenProcess(0x1000, False, pid)
        if not h:
            return ''
        try:
            buf = ctypes.create_unicode_buffer(2048)
            size = wt.DWORD(len(buf))
            if k.QueryFullProcessImageNameW(wt.HANDLE(h), 0, buf, ctypes.byref(size)):
                return buf.value
        finally:
            k.CloseHandle(wt.HANDLE(h))
        return ''
    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def collect(h, unused):
        cls = ctypes.create_unicode_buffer(128)
        u.GetClassNameW(wt.HWND(h), cls, len(cls))
        if cls.value != 'Chrome_WidgetWin_1' or u.GetWindow(wt.HWND(h), 4):
            return True
        if u.GetWindowLongW(wt.HWND(h), -20) & 0x80:
            return True
        pid = pid_for(h)
        path = exe_for(pid)
        if os.path.basename(path).lower() not in names:
            return True
        title = ctypes.create_unicode_buffer(512)
        if not u.GetWindowTextW(wt.HWND(h), title, len(title)) or title.value.lower().startswith('devtools'):
            return True
        found[h] = (h, pid, path)
        return True
    u.EnumWindows(collect, 0)
    if source=='codex' and len(found)>1:
        chosen=codex_window(u,found)
    else:
        chosen=client_window(u,found)
    if not chosen:
        return None
    hwnd,pid,path=chosen
    receiver = None
    # 只有会走 URL/托盘唤醒投递的客户端才需要 Electron 链接接收窗口；小浣熊只做聚焦，
    # 它的 Chrome_MessageWindow 可能不止一个，强制唯一会让跳转直接失败。
    if source in ('codex', '.workbuddy', '.workbuddy-ai', '.qoder-cn', '.qoder', '.qwenworkcn', 'dsh', 'zcode', 'astudio', '.catpaw', 'opencode'):
        h = None
        for i in range(512):
            h = u.FindWindowExW(wt.HWND(-3), wt.HWND(h), 'Chrome_MessageWindow', None)
            if not h:
                break
            if pid_for(h) == pid and u.GetWindowTextLengthW(wt.HWND(h)):
                if receiver:
                    raise ValueError('客户端有多个链接接收窗口')
                receiver = h
    def still_owner():
        return pid_for(hwnd)==pid and exe_for(pid)==path
    def activate(url=None):
        if not still_owner():
            raise ValueError('原窗口已关闭，请重新选择')
        w=wt.HWND(hwnd)
        # Harness 和 ZCode 的 second-instance 由应用自身恢复主窗口，无需伪造会话链接。
        tray_wake = source in ('dsh','zcode','astudio','.catpaw','opencode') and not url and not u.IsWindowVisible(w)
        if not url and not tray_wake:
            # 小浣熊隐藏到托盘时绝不外部 SW_SHOW（会拉出死画面并诱发渲染器卡死）；让其自身托盘唤醒。
            if source == 'raccoon' and not u.IsWindowVisible(w):
                reserve_tray_wake(source,pid)
                if not restore_raccoon_window(u,w):
                    raise ValueError('小浣熊未恢复窗口，已停止操作')
            return foreground_client(u,w,still_owner)
        if not receiver or pid_for(receiver) != pid:
            raise ValueError('未找到原窗口的接收入口，请从托盘恢复应用')
        window_ready(u,w)
        if url:
            scheme = {'codex':'codex://threads/', '.workbuddy':'workbuddy://chat/',
                      '.workbuddy-ai':'workbuddy-ai://chat/', '.qoder-cn':'qoder-cn://chat/open?sessionId=',
                      '.qoder':'qoder://chat/open?sessionId=',
                      '.qwenworkcn':'qwenwork-cn://notification-click?chatId='}[source]
            if not url.startswith(scheme) or len(url)>1024 or not re.fullmatch(r'[A-Za-z0-9_:/?&=%.-]+',url):
                raise ValueError('会话链接不符合客户端格式')
        class CopyData(ctypes.Structure):
            _fields_ = [('tag', ctypes.c_size_t), ('size', wt.DWORD), ('data', wt.LPVOID)]
        # Electron ProcessSingleton 的 Windows 格式，附加数据为空。
        argv = '"'+path+'"' + (' "'+url+'"' if url else '')
        raw = ctypes.create_unicode_buffer('START\0' + os.path.dirname(path) + '\0' + argv + '\0')
        msg = CopyData(0, ctypes.sizeof(raw), ctypes.addressof(raw))
        accepted = ctypes.c_size_t()
        if not still_owner() or pid_for(receiver)!=pid:
            raise ValueError('客户端已退出，请重新选择')
        if tray_wake:
            reserve_tray_wake(source,pid)
        u.AllowSetForegroundWindow(pid)
        if not u.SendMessageTimeoutW(wt.HWND(receiver), 0x004A, 0, ctypes.byref(msg), 0x23, 2200,
                                     ctypes.byref(accepted)) or not accepted.value:
            raise ValueError('原窗口没有确认接收请求，未另开窗口')
        # 让接收方按自己的生命周期显示界面，不干预隐藏、还原和焦点。
        return '已请求客户端恢复窗口' if tray_wake else '已将会话链接交给原窗口'
    u.GetForegroundWindow.restype=wt.HWND
    activate.hwnd,activate.pid=hwnd,pid
    activate.still_owner=still_owner
    activate.visible=lambda: still_owner() and bool(u.IsWindowVisible(wt.HWND(hwnd)))
    activate.ready=lambda: (activate.visible() and not u.IsIconic(wt.HWND(hwnd)) and
                            u.GetForegroundWindow()==hwnd and u.IsWindowEnabled(wt.HWND(hwnd)) and
                            not u.IsHungAppWindow(wt.HWND(hwnd)))
    return activate


def dsh_title(key):
    # 已有索引里的标题往往是第一句话，客户端侧栏采用后生成的标题。
    if not re.fullmatch(r'(?:session-)?[a-fA-F0-9-]{36}',key):
        return ''
    path=HOME/'.dsh/storages/session_projcache/sessions'/(key+'.json')
    try:
        value=json.loads(path.read_text(encoding='utf8'))['record']['rows']['title']['val']
        return value.strip() if isinstance(value,str) else ''
    except (OSError,ValueError,KeyError,TypeError):
        return ''


def zcode_history(path,key,unique=False):
    """子任务没有独立侧栏条目，只定位同一客户端库中的上级对话。"""
    if not path or not Path(path).is_absolute() or not Path(path).is_file():
        return None
    db=sqlite3.connect(Path(path).as_uri()+'?mode=ro',uri=True,timeout=.3)
    try:
        for _ in range(8):
            record=db.execute('select title,task_type,parent_id from session where id=? '
                              'and time_deleted is null and time_archived is null',(key,)).fetchone()
            if not record:
                return None
            title,kind,parent=record
            if kind not in ('subagent_child','selection_side_chat'):
                if unique and (not title or db.execute(
                    "select count(*) from session where title=? and time_archived is null and time_deleted is null "
                    "and coalesce(task_type,'') not in ('subagent_child','selection_side_chat')",(title,)
                ).fetchone()[0]!=1):
                    return None
                return key,title or ''
            if not parent:
                return None
            key=parent
    finally:
        db.close()


_TRAE_TRAY = r"""
$ErrorActionPreference='Stop'
$req=[Console]::In.ReadToEnd() | ConvertFrom-Json
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class TrayClient {
 [DllImport("user32.dll")] static extern int GetWindowThreadProcessId(IntPtr h,out int pid);
 [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
 [StructLayout(LayoutKind.Sequential)] struct Icon { public int size; public IntPtr hwnd; public uint id; public Guid guid; }
 [StructLayout(LayoutKind.Sequential)] struct Rect { public int left,top,right,bottom; }
 [DllImport("shell32.dll")] static extern int Shell_NotifyIconGetRect(ref Icon icon,out Rect rect);
 // Explorer can expose an empty accessible name. Only accept a unique icon of this exact process.
 public static int[] Bounds(int pid){
  IntPtr h=IntPtr.Zero;
  int[] found=null;
  for(int n=0;n<128;n++){
   h=FindWindowEx(IntPtr.Zero,h,"Electron_NotifyIconHostWindow",null);
   if(h==IntPtr.Zero) return found;
   int owner;
   if(GetWindowThreadProcessId(h,out owner)==0 || owner!=pid) continue;
   Icon icon=new Icon{size=Marshal.SizeOf(typeof(Icon)),hwnd=h};
   for(icon.id=0;icon.id<32;icon.id++){
    Rect r;
    if(Shell_NotifyIconGetRect(ref icon,out r)!=0 || r.right<=r.left || r.bottom<=r.top) continue;
    if(found!=null) return null;
    found=new int[]{r.left,r.top,r.right,r.bottom};
   }
  }
  return null;
 }
 public static bool Hidden(IntPtr h,int pid){
  int n;
  return GetWindowThreadProcessId(h,out n)!=0 && n==pid && !IsWindowVisible(h);
 }
}
"@
$ae=[System.Windows.Automation.AutomationElement]
$scope=[System.Windows.Automation.TreeScope]::Descendants
function Tray-Root([string]$name){
 $ae::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Children,[System.Windows.Automation.PropertyCondition]::new($ae::ClassNameProperty,$name))
}
function Tray-Invoke($el){$el.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()}
function Matches-Icon($el,$rect){
 $c=$el.Current
 if($c.ClassName -ne 'SystemTray.NormalButton' -or $c.IsOffscreen -or !$c.IsEnabled){return $false}
 $name=$c.Name.Trim()
 if($name -and $name -ne 'TRAE CN'){return $false}
 if(!$rect){return $false}
 $b=$c.BoundingRectangle
 return [Math]::Abs($b.Left-$rect[0]) -le 2 -and [Math]::Abs($b.Top-$rect[1]) -le 2 -and
        [Math]::Abs($b.Right-$rect[2]) -le 2 -and [Math]::Abs($b.Bottom-$rect[3]) -le 2
}
function Find-Icon($root){
 if(!$root){return}
 $rect=[TrayClient]::Bounds($req.pid)
 foreach($el in $root.FindAll($scope,[System.Windows.Automation.PropertyCondition]::new($ae::AutomationIdProperty,'NotifyItemIcon'))){
  if(Matches-Icon $el $rect){$el}
 }
}
$tray=Tray-Root 'Shell_TrayWnd'
if(!$tray){exit 3}
$over=Tray-Root 'TopLevelWindowForOverflowXamlIsland'
$icons=@(Find-Icon $tray)
try{
 if(!$icons.Count -and !$over){
  $more=$tray.FindFirst($scope,[System.Windows.Automation.PropertyCondition]::new($ae::NameProperty,'显示隐藏的图标'))
  if(!$more -or $more.Current.AutomationId -ne 'SystemTrayIcon'){exit 3}
  Tray-Invoke $more
  $opened=$true
 }
 # Wait for the notification area animation and its accessible children, without toggling twice.
 if(!$icons.Count -or $over){
  for($try=0;$try -lt 6;$try++){
   if($opened){Start-Sleep -Milliseconds 130}
   $over=Tray-Root 'TopLevelWindowForOverflowXamlIsland'
   $extra=@(Find-Icon $over)
   if($extra.Count -or !$opened){$icons+=$extra;break}
  }
 }
 if($icons.Count -ne 1 -or ![TrayClient]::Hidden([intptr][long]$req.hwnd,$req.pid)){exit 4}
 if(!(Matches-Icon $icons[0] ([TrayClient]::Bounds($req.pid)))){exit 4}
 Tray-Invoke $icons[0]
 Start-Sleep -Milliseconds 240
}finally{
 if($opened -and (Tray-Root 'TopLevelWindowForOverflowXamlIsland')){
  try{Tray-Invoke $more}catch{}
 }
}
"""


def restore_trae(client):
    window_ready(ctypes.windll.user32,wt.HWND(client.hwnd))
    reserve_tray_wake(TRAE_SOURCE,client.pid)
    args=dict(hwnd=client.hwnd,pid=client.pid)
    # 托盘图标弹出层/UIA 偶发瞬时退出（实测 0.16s 非零返回），隔 0.25s 重试一次。
    if not run_window_helper(_TRAE_TRAY,args,7):
        time.sleep(.25)
        if not run_window_helper(_TRAE_TRAY,args,7):
            return False
    for _ in range(14):
        if client.visible():
            return True
        time.sleep(.12)
    return False


def run_window_helper(script,args,timeout):
    ps=Path(os.environ.get('SystemRoot',''))/'System32/WindowsPowerShell/v1.0/powershell.exe'
    if not ps.is_absolute() or not ps.is_file():
        return False
    try:
        proc=subprocess.run([str(ps),'-NoLogo','-NoProfile','-NonInteractive','-Command',script],
                            input=json.dumps(args).encode('ascii'),stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,timeout=timeout,creationflags=subprocess.CREATE_NO_WINDOW)
        return proc.returncode==0
    except (OSError,subprocess.TimeoutExpired):
        return False



_SIDEBAR_CHECK = r"""
# No global input. All operations are confined to the validated foreground window.
$ErrorActionPreference='Stop'
$req=[Console]::In.ReadToEnd() | ConvertFrom-Json
$h=[intptr][long]$req.hwnd
$title=[string]$req.title
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ClientWindow {
 [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] static extern int GetWindowThreadProcessId(IntPtr h,out int pid);
 [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
 [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
 [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
 [DllImport("user32.dll")] static extern bool IsHungAppWindow(IntPtr h);
 public static bool Ready(IntPtr h,int pid){
   int current;
   return GetForegroundWindow()==h && GetWindowThreadProcessId(h,out current)!=0 && current==pid &&
      IsWindowVisible(h) && IsWindowEnabled(h) && !IsIconic(h) && !IsHungAppWindow(h);
 }
}
"@
function Check-Client {if(![ClientWindow]::Ready($h,$req.pid)){exit 7}}
Check-Client
"""

_TASK_SIDEBAR = r"""
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$ae=[System.Windows.Automation.AutomationElement]
$ct=[System.Windows.Automation.ControlType]
$one=[System.Windows.Automation.TreeScope]::Children
$all=[System.Windows.Automation.Condition]::TrueCondition
$top=$ae::FromHandle($h)
$docCond=[System.Windows.Automation.PropertyCondition]::new($ae::ControlTypeProperty,$ct::Document)
# Stop at the first document. Traverse only the known sidebar branch, never the messages.
$doc=$top.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$docCond)
if(!$doc){
 Start-Sleep -Milliseconds 600
 Check-Client
 $doc=$top.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$docCond)
}
if(!$doc){exit 3}
function Child-ByType($root,$type){
 $root.FindFirst($one,[System.Windows.Automation.PropertyCondition]::new($ae::ControlTypeProperty,$type))
}
function Read-Name($element){$element.Current.Name}
$root=Child-ByType $doc $ct::Group
if(!$root){exit 3}
$found=@()
if($req.source -eq 'dsh'){
 # Current Harness exposes the tree directly. Older layouts wrap the entire panel.
 $base=$root
 $tree=Child-ByType $base $ct::Tree
 if(!$tree){
  $base=Child-ByType $root $ct::Group
  if(!$base){exit 3}
  $tree=Child-ByType $base $ct::Tree
 }
 if(!$tree -or $tree.Current.ClassName -notmatch '_list\b'){exit 3}
 $pattern='^'+[regex]::Escape($title)+'(?:\s+(?:刚刚|\d+(?:秒|分钟|小时|天|个月|周|年)(?:前)?))?$'
 function Find-SessionRows {
  foreach($row in $tree.FindAll($one,$all)){
   if($row.Current.ControlType -eq $ct::TreeItem -and $row.Current.ClassName -match '_sessionRow\b' -and (Read-Name $row) -cmatch $pattern){$row}
  }
 }
 $found=@(Find-SessionRows)
 if(!$found.Count -and $req.project){
  $inside=$false
  $extra=@()
  foreach($row in $tree.FindAll($one,$all)){
   if($row.Current.ClassName -match '_projectRow\b'){$inside=(Read-Name $row) -ceq $req.project}
   if($inside -and $row.Current.ControlType -eq $ct::Button -and $row.Current.ClassName -match '_sessionOverflowButton\b' -and (Read-Name $row) -match '^展开其余\s*\d+\s*个会话$'){$extra+=$row}
  }
  if($extra.Count -eq 1){
   Check-Client
   $extra[0].GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
   Start-Sleep -Milliseconds 280
   Check-Client
   $found=@(Find-SessionRows)
  }
 }
 if(!$found.Count){
  # Use only the workspace's own empty search control. No keyboard or clipboard input.
  $search=@($base.FindAll($one,$all)|Where-Object {$_.Current.ClassName -match '_search\b'})
  if($search.Count -ne 1){exit 4}
  $field=Child-ByType $search[0] $ct::Edit
  $toggle=Child-ByType $search[0] $ct::Button
  if(!$field -or $field.Current.ClassName -notmatch '_searchInput\b' -or (Read-Name $toggle) -ne '搜索会话'){exit 4}
  $inputValue=$field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
  $exp=$toggle.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
  if($inputValue.Current.Value -or $exp.Current.ExpandCollapseState -ne 'Collapsed'){exit 4}
  Check-Client
  $exp.Expand()
  try{
   Start-Sleep -Milliseconds 180
   Check-Client
   if(!$inputValue.Current.Value){
    $inputValue.SetValue($title)
    Start-Sleep -Milliseconds 450
    Check-Client
    $found=@(Find-SessionRows)
    if($found.Count -eq 1 -and $inputValue.Current.Value -ceq $title){
     $found[0].GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
     Start-Sleep -Milliseconds 400
    }
   }
  }finally{
   if([ClientWindow]::Ready($h,$req.pid)){
    if($inputValue.Current.Value -ceq $title){$inputValue.SetValue('')}
    if(!$inputValue.Current.Value -and $exp.Current.ExpandCollapseState -eq 'Expanded'){$exp.Collapse()}
   }
  }
  Check-Client
  if($found.Count -eq 1 -and $top.Current.Name -ceq ($title+' — DeepSeek Harness')){exit 0}
  exit 4
 }
}elseif($req.source -eq 'zcode'){
 # ZCode renders an empty group before its main panel on some launches.
 # Only inspect direct child groups at the two known levels, never the conversation body.
 $groups=[System.Windows.Automation.PropertyCondition]::new($ae::ControlTypeProperty,$ct::Group)
 $panels=$root.FindAll($one,$groups)
 if($panels.Count -gt 12){exit 3}
 foreach($panel in $panels){
  $layouts=$panel.FindAll($one,$groups)
  if($layouts.Count -gt 12){exit 3}
  foreach($candidate in $layouts){
   if($candidate.Current.ClassName -notmatch '^h-full(?:\s|$)'){continue}
   foreach($part in $candidate.FindAll($one,$groups)){
    if($part.Current.ClassName -notmatch '^h-full overflow-hidden select-none\b'){continue}
    if($side){exit 4}
    $layout=$candidate
    $side=$part
   }
  }
 }
 if(!$side){exit 3}
 function Get-Header {
  foreach($el in $layout.FindAll($one,$all)){
   if($el.Current.ClassName -match '@container/workspace-header\b'){
    $text=Child-ByType $el $ct::Text
    if($text){return $text.Current.Name}
   }
  }
 }
 # Pinned tasks and project tasks can be wrapped in separate scroll containers.
 $sections=@($side)
 for($i=0;$i -lt $sections.Count;$i++){
  if($sections.Count -gt 48){exit 3}
  foreach($el in $sections[$i].FindAll($one,$groups)){
   if($el.Current.ClassName -match 'group/purpose-section\b|overflow-y-auto|scroll-area|flex (?:min-h-0 |flex-1 )?flex-col|space-y-|relative shrink-0'){$sections+=$el}
  }
 }
 $count=0
 foreach($section in $sections){
  foreach($list in $section.FindAll($one,$all)){
   if($list.Current.ControlType -ne $ct::List){continue}
   foreach($row in $list.FindAll($one,$all)){
    if(++$count -gt 100){exit 3}
    if($row.Current.ControlType -ne $ct::ListItem -or $row.Current.ClassName -notmatch '(?:^|\s)group/task-item(?:\s|$)'){continue}
    $label=Child-ByType $row $ct::Text
    if($label -and $label.Current.Name -ceq $title){$found+=$row}
   }
  }
 }
}elseif($req.source -in 'astudio','opencode','.catpaw','doubao'){
 # Restrict traversal to the left navigation. No content document, editor or global text search.
 $bounds=$doc.Current.BoundingRectangle
 $edge=$bounds.Left+[Math]::Min($bounds.Width*.52,920.0)
 $queue=[Collections.Queue]::new()
 $queue.Enqueue(@($doc,0,''))
 $seen=0
 $route='/session/'+[regex]::Escape([string]$req.key)+'/?$'
 function Read-Route($elem){
  $pattern=$null
  if($elem.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern,[ref]$pattern)){return $pattern.Current.Value}
 }
 function Is-Task($el,$parentClass){
  $c=$el.Current
  # Never invoke a link, even if its URL or its text contains a session identifier.
  if($c.ControlType -notin $ct::Button,$ct::TreeItem,$ct::ListItem){return $false}
  if($req.source -eq 'opencode'){
   if($c.ControlType -ne $ct::Button -or $c.ClassName -notmatch '^flex h-10 min-w-0 w-full flex-1 shrink-0 cursor-default items-center '){return $false}
   if($parentClass -notmatch '^group/session\s'){return $false}
   return ($c.Name -ceq $title -or (Child-ByType $el $ct::Text).Current.Name -ceq $title)
  }
  if($req.source -eq 'astudio'){
   if(($c.ClassName+' '+$parentClass) -notmatch 'thread-row|thread-item|group/thread'){return $false}
  }elseif(($c.ClassName+' '+$parentClass) -notmatch '(?:session|chat|conversation|task)[-_]?(?:item|row|link|entry|title)'){return $false}
  return ($c.Name -ceq $title -or ($c.Name.StartsWith($title+' ') -and (Child-ByType $el $ct::Text).Current.Name -ceq $title))
 }
 while($queue.Count){
  $entry=$queue.Dequeue()
  $parent=$entry[0]
  if($entry[1] -gt 12){continue}
  foreach($el in $parent.FindAll($one,$all)){
   if(++$seen -gt 360){exit 4}
   $c=$el.Current
   # 小浣熊侧栏存在同名不可见副本（IsOffscreen=True），不剪枝会重复计数导致 $found.Count>1。
   $b=$c.BoundingRectangle
   if($b.Left -gt $edge -or $b.Right -lt $bounds.Left -or $b.Width -lt 2){continue}
   if($b.Right -gt $edge -and $entry[1] -ge 2 -and $b.Left -gt $bounds.Left+12){continue}
   if($b.Right -le $edge -and (Is-Task $el $entry[2])){
    $found+=$el
    $container=$entry[2]
    continue
   }
   if(($c.ControlType -in $ct::Group,$ct::Pane,$ct::List,$ct::Tree,$ct::ListItem,$ct::Custom) -and
      $c.ClassName -notmatch 'message-body|editor|composer|chat-content|markdown|titlebar'){
    $context=$c.ClassName
    if($entry[2] -match '^group/session\s|group/thread-row' -and !$context){$context=$entry[2]}
    $queue.Enqueue(@($el,($entry[1]+1),$context))
   }
  }
 }
 if($found.Count -ne 1){exit 4}
 $target=$found[0]
 if(!$target.Current.IsEnabled){exit 4}
 if($target.Current.IsOffscreen){
  Check-Client
  $target.GetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern).ScrollIntoView()
  Start-Sleep -Milliseconds 180
 }
 if($target.Current.IsOffscreen -or !(Is-Task $target $container)){exit 4}
 $action=$null
 Check-Client
 if($target.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$action)){
  $action.Invoke()
 }elseif($target.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern,[ref]$action)){
  $action.Select()
 }else{exit 4}
 foreach($delay in 220,360,560){
  Start-Sleep -Milliseconds $delay
  Check-Client
  $url=Read-Route $doc
  $uri=$null
  $absolute=$url -and [Uri]::TryCreate($url,[UriKind]::Absolute,[ref]$uri)
  if($req.source -eq 'opencode' -and $absolute -and $uri.AbsolutePath -cmatch $route){exit 0}
  if($req.source -eq 'astudio' -and $absolute -and $uri.AbsolutePath.Trim('/') -ceq $req.key){exit 0}
  if($req.source -eq 'opencode' -and $absolute -and $uri.AbsolutePath -cmatch '/session/[^/]+/?$'){continue}
  if($req.source -eq 'astudio' -and $absolute -and $uri.AbsolutePath -match '^/[a-f0-9-]{36}/?$'){continue}
  if(!(Is-Task $target $container)){exit 4}
  $aria=$null
  if($ae::AriaPropertiesProperty){$aria=$target.GetCurrentPropertyValue($ae::AriaPropertiesProperty)}
  if($aria -match '(?:^|;)current=(?:true|page)(?:;|$)'){exit 0}
  $selection=$null
  if($target.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern,[ref]$selection) -and $selection.Current.IsSelected){exit 0}
  if($req.source -ne 'opencode' -and $top.Current.Name -ceq $title){exit 0}
 }
 exit 6
}else{exit 3}
if($found.Count -ne 1){exit 4}
$target=$found[0]
if(!$target.Current.IsEnabled){exit 4}
if($target.Current.IsOffscreen){
 Check-Client
 $target.GetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern).ScrollIntoView()
 Start-Sleep -Milliseconds 160
 Check-Client
 if($target.Current.IsOffscreen){exit 4}
}
if($req.source -eq 'dsh'){
 $item=$target.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
 if(!$item.Current.IsSelected){
  Check-Client
  if((Read-Name $target) -cnotmatch $pattern){exit 4}
  $item.Select()
 }
}else{
 if((Get-Header) -cne $title){
  $item=$target.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
  Check-Client
  if((Child-ByType $target $ct::Text).Current.Name -cne $title){exit 4}
  $item.Invoke()
 }
}
foreach($delay in 180,340,600){
 Start-Sleep -Milliseconds $delay
 Check-Client
 if($req.source -eq 'dsh'){
  if($top.Current.Name -ceq ($title+' — DeepSeek Harness') -and $item.Current.IsSelected){exit 0}
 }elseif((Get-Header) -ceq $title){exit 0}
}
exit 6
"""

_TRAE_SIDEBAR = r"""
Add-Type -AssemblyName System.Drawing,System.Runtime.WindowsRuntime
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class NativeCapture{
[DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref long point);
[DllImport("user32.dll")] static extern IntPtr WindowFromPoint(long point);
[DllImport("user32.dll")] static extern bool IsChild(IntPtr parent, IntPtr child);
[DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h,int msg,IntPtr wp,IntPtr lp);
public static bool Choose(IntPtr h,int x,int y){
 long point=((long)y<<32)|(uint)x;
 if(!ClientToScreen(h,ref point))return false;
 IntPtr hit=WindowFromPoint(point);
 if((hit!=h && !IsChild(h,hit))||GetForegroundWindow()!=h)return false;
 IntPtr lp=(IntPtr)((y<<16)|x);
 return PostMessageW(h,0x201,(IntPtr)1,lp) && PostMessageW(h,0x202,IntPtr.Zero,lp);
}
[DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, [Out] int[] r);
[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
[DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpi);
}
"@
$null=[NativeCapture]::SetThreadDpiAwarenessContext([intptr](-4))
$rect=[int[]]::new(4)
if(![NativeCapture]::GetClientRect($h,$rect)){exit 1}
$w=$rect[2];$height=$rect[3]
if($w -lt 800 -or $height -lt 500 -or $height -gt 4096 -or $w -gt 8192){exit 4}
$scale=[Math]::Min(1.35,4000.0/$height)
function Capture-Sidebar {
Check-Client
$bmp=[Drawing.Bitmap]::new([int]($w*.32),$height)
$gfx=[Drawing.Graphics]::FromImage($bmp)
$dc=$gfx.GetHdc()
$ok=[NativeCapture]::PrintWindow($h,$dc,3)
$gfx.ReleaseHdc($dc)
$gfx.Dispose()
if(!$ok){exit 2}
return $bmp
}
$original=Capture-Sidebar
$bmp=$original
$stream=[IO.MemoryStream]::new()
$bmp=[Drawing.Bitmap]::new($bmp,[int]($bmp.Width*$scale),[int]($bmp.Height*$scale));$bmp.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
$bmpWidth=$bmp.Width
$bmp.Dispose()
$stream.Position=0
$null=[Windows.Storage.Streams.IRandomAccessStream,Windows.Storage.Streams,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.SoftwareBitmap,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$null=[Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Media.Ocr.OcrResult,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Globalization.Language,Windows.Globalization,ContentType=WindowsRuntime]
$awaiter=[System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {$_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and $_.GetGenericArguments().Count -eq 1}|Select-Object -First 1
function Wait-Result($op,$type){
 $task=$awaiter.MakeGenericMethod($type).Invoke($null,@($op))
 if(!$task.Wait(1800)){throw 'OCR timeout'}
 $task.Result
}
$rs=[IO.WindowsRuntimeStreamExtensions]::AsRandomAccessStream($stream)
$decoder=Wait-Result ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($rs)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap=Wait-Result ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine=[Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new('zh-Hans'))
$data=Wait-Result ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$rows=@()
$anchor=$false
$project=$false
foreach($line in $data.Lines){
 $words=@($line.Words)
 if(!$words.Count){continue}
 $box=$words[0].BoundingRect
 $last=$words[-1].BoundingRect
 $x=[int]($box.X/$scale)
 $y=[int]($box.Y/$scale)
 $text=$line.Text -replace '\s+',''
 if($text -match '(新建任务|新建.{1,3}|TRAE宝)$' -and $y -lt $height*.26){$anchor=$true}
 if($text -match '^项目.{0,1}$' -and $x -lt $w*.09){
   $project=$true
   $indent=$x
   $unit=[Math]::Max(10,$box.Height/$scale)
   $start=$y
 }
 if($text -match '会员首月|升级会员|立即升级|用户设置'){$project=$false}
 if($project -and $text -ceq ($title -replace '\s+','') -and $x -gt 0 -and $x -lt $w*.15 -and
    $y -gt $start+$unit*2 -and $y -lt $height*.86 -and
    $x -gt $indent+$unit*.85 -and $x -lt $indent+$unit*3.4 -and ($last.X+$last.Width) -lt ($bmpWidth-4)){
   $rows+=@([pscustomobject]@{x=$x;y=$y;indent=$indent;size=[int]($box.Height/$scale)})
 }
}
if(!$anchor -or $rows.Count -ne 1){exit 4}
$row=$rows[0]
$step=[int]($row.size/2)
if($step -lt 4 -or $step -gt 36){exit 4}
# A project row has an icon to the left. A task row must have an empty indentation gutter.
$indent=$row.indent
$baseColor=$original.GetPixel([int]$indent,$row.y+$step)
for($a=[int]$indent;$a -lt $row.x-$step;$a+=2){
 for($b=$row.y;$b -lt $row.y+2*$step;$b+=2){
  if([Math]::Abs($original.GetPixel($a,$b).GetBrightness()-$baseColor.GetBrightness()) -gt .22){exit 4}
 }
}
$x=$row.x+$step
$y=$row.y+$step
Check-Client
# The row and its neighbors must have remained unchanged while OCR was running.
$again=Capture-Sidebar
for($i=0;$i -lt [Math]::Min(12,$title.Length)*$step*2;$i+=3){
 for($j=-$step;$j -le $step;$j+=3){
  if($original.GetPixel($x+$i,$y+$j) -ne $again.GetPixel($x+$i,$y+$j)){exit 4}
 }
}
Check-Client
if(![NativeCapture]::Choose($h,$x,$y)){exit 7}
exit 0
"""


# Raccoon hides on blur. Do not invoke, scan or simulate clicks in its renderer.
_TITLE_CLIENTS = {'astudio','opencode','.catpaw','doubao'}
_SIDEBAR_CLIENTS = {TRAE_SOURCE,'zcode','dsh'} | _TITLE_CLIENTS


def trae_active():
    """Only accept the latest local renderer's explicit active session, never an arbitrary sessionId."""
    logs=Path(os.environ.get('APPDATA',''))/'Trae CN/logs'
    if not logs.is_absolute():
        return None
    try:
        latest=max(logs.glob('*/window*/renderer.log'),key=lambda p:p.stat().st_mtime)
        with latest.open('rb') as f:
            f.seek(max(0,latest.stat().st_size-2_000_000))
            data=f.read(2_000_000)
        # After restore the mention provider can initialize a background task last.
        # A newer explicit foreground report supersedes that initialization.
        events=re.finditer(
            rb'\[MentionPortImpl\] setRepoInfo called: [^\r\n]*?"currentSessionId":"([^"]*)"'
            rb'|\[BrowserUse\]\[targetGroup\] sessionId=([0-9a-f]{24}), currentSessionId=\2, isForeground=true\b'
            rb'|\[SessionEnv\] cache_update_attempt [^\r\n]*?"sessionId":"([0-9a-f]{24})","userId":"\d{1,32}"',
            data)
        raw=confirmed=None
        for event in events:
            if event[1] is not None:
                raw=event[1]
            elif event[2]:
                confirmed=raw=event[2]
            elif event[3]==raw:
                confirmed=raw
        # A background mention provider alone cannot change an established foreground identity.
        if raw!=confirmed:
            return None
        if not raw or not re.fullmatch(rb'[0-9a-f]{24}',raw):
            return None
        key=raw.decode()
        owners=set(re.findall(rb'\[SessionEnv\] cache_update_attempt [^\r\n]*?"sessionId":"'+raw+
                              rb'","userId":"(\d{1,32})"',data))
        if len(owners)==1:
            return key,owners.pop().decode()
    except (OSError,ValueError):
        pass
    return None


def window_title(client):
    if not client.still_owner():
        return ''
    buf=ctypes.create_unicode_buffer(512)
    ctypes.windll.user32.GetWindowTextW(wt.HWND(client.hwnd),buf,len(buf))
    return buf.value.strip()


def trae_observed():
    try:
        entries=json.loads((APP_DIR/'trae-visible.json').read_text(encoding='utf8'))
        if isinstance(entries,dict):
            return entries
    except (OSError,ValueError):
        pass
    return {}


def remember_trae(client,active,title):
    """Cache only a stable foreground title paired with the renderer's current local ID."""
    if not active or not title or title.lower() in ('trae','trae cn','trae solo','新建任务') or len(title)>180:
        return
    key,owner=active
    if (not client.ready() or window_title(client)!=title or trae_active()!=active
            or not re.fullmatch('[a-f0-9]{24}',key) or not re.fullmatch('[0-9]{1,32}',owner)):
        return
    titles=trae_titles()
    if (key in titles and titles[key]!=title) or any(k!=key and v==title for k,v in titles.items()):
        return
    entries=trae_observed()
    item=dict(chat_session_id=key,title=title,user_id=owner)
    if key in entries:
        return
    entries[key]=item
    try:
        tmp=APP_DIR/'trae-visible.json.tmp'
        tmp.write_text(json.dumps(entries,ensure_ascii=False),encoding='utf8')
        tmp.replace(APP_DIR/'trae-visible.json')
        global _TRAE_TITLES
        _TRAE_TITLES=(0,{}, {})
    except OSError:
        pass


def astudio_target(path,key):
    # Desktop thread IDs differ from the IDs in the rollout. Only use an explicit resume cursor.
    sessions=next((d for d in Path(path).parents if d.name=='sessions'),None)
    if not sessions or not sessions.is_absolute() or sessions.parent.name!='acode-home-overlay':
        return
    state=sessions.parent.parent/'userdata/state.sqlite'
    if not state.is_file():
        return
    db=sqlite3.connect(state.as_uri()+'?mode=ro',uri=True,timeout=.25)
    try:
        rows=db.execute(
            "select t.thread_id,t.title from projection_threads t join provider_session_runtime r using(thread_id) "
            "where t.archived_at is null and t.deleted_at is null and json_valid(r.resume_cursor_json) "
            "and json_extract(r.resume_cursor_json,'$.threadId')=? "
            "and not exists(select 1 from projection_threads b where b.thread_id<>t.thread_id "
            "and b.title=t.title and b.archived_at is null and b.deleted_at is null) limit 2",(key,)).fetchall()
        if len(rows)==1 and rows[0][1] not in ('新建任务','新对话'):
            return rows[0]
    finally:
        db.close()


def sidebar_target(con,source,sid):
    row=con.execute('select src_file,title from session where sid=?',(sid,)).fetchone()
    if not row:
        return
    raw=key=sid.partition('|')[2]
    if source==TRAE_SOURCE:
        key=trae_id(row[0])
        titles=trae_titles()
        title=titles.get(key)
        if not title or len(re.sub(r'\s+','',title))<4:
            return
        if sum(re.sub(r'\s+','',v or '')==re.sub(r'\s+','',title) for v in titles.values())!=1:
            return
    elif source=='dsh':
        title=dsh_title(key)
        if not title or sum(dsh_title(r[0].partition('|')[2])==title for r in
                             con.execute('select sid from session where source=?',(source,)))!=1:
            return
    elif source=='zcode':
        try:
            record=zcode_history(row[0],key,unique=True)
        except sqlite3.Error:
            return
        if not record:
            return
        key,title=record
    elif source=='astudio':
        try:
            record=astudio_target(row[0],key)
        except (sqlite3.Error,OSError):
            return
        if not record:
            return
        key,title=record
    elif source in _TITLE_CLIENTS:
        title=(row[1] or '').strip()
        if source=='opencode' and not re.fullmatch(r'ses_[a-zA-Z0-9]+',key):
            return
        if (len(title)<4 or title in ('Experts','(无标题)','新建任务') or
              con.execute('select count(*) from session where source=? and trim(title)=?',
                          (source,title)).fetchone()[0]!=1):
            return
    else:
        return
    if title and 2<=len(title)<=200 and not any(ord(ch)<32 for ch in title):
        return key,title,source=='zcode' and key!=raw


def zcode_activation(pid):
    """Check the renderer subscription for this process only. Never trust a different instance."""
    log=HOME/'.zcode/v2/logs'/(datetime.now().strftime('%Y-%m-%d')+'.log')
    try:
        with log.open('rb') as f:
            offset=max(0,os.fstat(f.fileno()).st_size-512000)
            f.seek(offset)
            data=f.read(512000)
        # A warm return reuses its subscription. The renderer logs only the
        # lease acquisition. Require both the session and the conversation topic.
        prefix=rb'\[pid:'+str(int(pid)).encode()+rb'\] \[renderer\] v4 '
        pattern=prefix+rb'(?:conversation subscription activated[^\r\n]*?(sess_[a-f0-9-]{36})|session data lease acquired (\{[^\r\n]{1,2048}\}))'
        for match in reversed(list(re.finditer(pattern,data))):
            if match[1]:
                return match[1].decode()
            try:
                item=json.loads(match[2])
            except ValueError:
                continue
            key=item.get('sessionId')
            if (item.get('event')=='v4.session_data.acquire' and item.get('status')=='completed'
                    and item.get('openKind')=='keep_warm' and item.get('refCount')==1
                    and isinstance(key,str) and re.fullmatch(r'sess_[a-f0-9-]{36}',key)
                    and item.get('topic')=='conversation/'+key):
                return key
    except (OSError,ValueError):
        pass
    return None


def locate_sidebar(client,source,target):
    if source not in _SIDEBAR_CLIENTS:
        return False
    key,title,parent=target
    if not client.ready():
        return False
    window_ready(ctypes.windll.user32,wt.HWND(client.hwnd))
    if source==TRAE_SOURCE:
        active=trae_active()
        owner=_TRAE_TITLES[2].get(key)
        if not active or active[1]!=owner:
            return False
        if active[0]==key:
            return window_title(client)==title and client.ready()
    args=dict(hwnd=client.hwnd,pid=client.pid,source=source,title=title)
    script=_SIDEBAR_CHECK+(_TRAE_SIDEBAR if source==TRAE_SOURCE else _TASK_SIDEBAR)
    args['key']=key
    if source=='dsh':
        args['project']=getattr(client,'workspace','')
    previous=zcode_activation(client.pid) if source=='zcode' else None
    selected=run_window_helper(script,args,7)
    if source=='zcode':
        # A sidebar click can navigate after the helper has exited, even if the
        # user has switched focus. Only observe the original process from here.
        for _ in range(14):
            if not client.still_owner():
                return False
            event=zcode_activation(client.pid)
            if selected and event is None and client.ready():
                break  # Header matched on clients without a subscription log.
            if event==key and (selected or previous not in (None,key)):
                time.sleep(.15)
                if client.still_owner() and zcode_activation(client.pid)==key:
                    break
            time.sleep(.2)
        else:
            return False
    elif not selected or not client.ready():
        return False
    if source==TRAE_SOURCE:
        for _ in range(8):
            time.sleep(.25)
            if not client.ready():
                return False
            if window_title(client)==title and trae_active()==(key,owner):
                break
        else:
            return False
    window_ready(ctypes.windll.user32,wt.HWND(client.hwnd))
    return True


def open_sidebar(con,source,sid,client):
    # Wait only for a normal visible HWND. Never scan the controls of a cold/hidden application.
    if client is None:
        for _ in range(40):
            time.sleep(.25)
            candidate=desktop_client(source)
            if candidate and candidate.visible():
                client=candidate
                break
        if not client:
            return {'error':'已请求启动，客户端窗口尚未就绪','unverified':True}
        # Give the first render time to finish. Never issue another launch to handle a slow startup.
        time.sleep(1)
        if source==TRAE_SOURCE:
            for _ in range(12):
                if trae_active() and window_title(client).lower() not in ('','trae','trae cn'):
                    break
                time.sleep(.25)
    target=sidebar_target(con,source,sid)
    # Keep the board in front for unmatched history entries. Never guess from a summary.
    if not target and not client.ready() and source!='astudio':
        return unmatched_history(source)
    if source==TRAE_SOURCE and not client.visible():
        if not restore_trae(client):
            return {'error':'Trae 托盘未恢复，已停止操作','unverified':True}
        time.sleep(.45)  # Let the restored sidebar settle before reading pixels.
    if not client.ready():
        was_hidden=not client.visible()
        client()
        if was_hidden:
            for _ in range(20):
                time.sleep(.15)
                if client.visible():
                    break
                candidate=desktop_client(source)
                if candidate and candidate.pid==client.pid and candidate.visible():
                    client=candidate
                    break
            if client.visible() and not client.ready():
                client()
    for _ in range(10):
        if client.ready():
            break
        time.sleep(.12)
    if not client.ready():
        return {'error':'应用未到前台，已停止定位','unverified':True}
    if source==TRAE_SOURCE:
        active,title=trae_active(),window_title(client)
        time.sleep(.18)
        remember_trae(client,active,title)
        target=sidebar_target(con,source,sid)
    if source=='dsh' and target:
        row=con.execute('select project from session where sid=?',(sid,)).fetchone()
        client.workspace=Path(row[0] or '').name
    if target and locate_sidebar(client,source,target):
        return {'ok':True,'level':'locate','verified':True,'copy':'',
                'text':'已核对上级会话标题' if target[2] else
                       ('已核对 Trae 会话 ID' if source==TRAE_SOURCE else
                        '已核对 ZCode 会话' if source=='zcode' else '已核对客户端会话标题')}
    if not target:
        return unmatched_history(source)
    return {'error':'侧栏没有选中可核实的会话「'+target[1][:60]+'」','unverified':True}


def unmatched_history(source):
    reason={TRAE_SOURCE:'这条记录只有摘要，缺少能与客户端核对的唯一任务标题',
            'zcode':'该任务已归档、已移除或标题重复，无法唯一匹配',
            '.catpaw':'未匹配到唯一的妙手桌面任务，SDK 记录可能没有对应窗口',
            'astudio':'未匹配到唯一的 AStudio 桌面对话，标题生成记录可能没有独立窗口'}
    return {'error':reason.get(source,'本地记录没有可唯一匹配的客户端标题'),'unverified':True}


def history_hint(con,source,sid,message):
    """只从本地记录提取查找提示，不读取或操纵第三方客户端的控件树。"""
    row=con.execute('select title,src_file from session where sid=?',(sid,)).fetchone()
    if not row:
        return {'ok':True,'level':'focus','text':message,'copy':'','hint':''}
    meta=with_trae_fields(dict(row,source=source,sid=sid))
    key=meta.get('resume_id') or sid.partition('|')[2]
    title=meta.get('title')
    parent=False
    if source=='zcode':
        try:
            record=zcode_history(meta['src_file'],key)
        except sqlite3.Error:
            record=None
        if record:
            parent=record[0]!=key
            key,title=record
    return {'ok':True,'level':'focus','unverified':True,'text':message+('，该子任务归入上级会话' if parent else '，未切换会话'),
            'hint':title or key,'resume_id':key,'copy':''}


def opener_for(source, sid="", refresh=False, terminal=False):
    raw = sid.partition("|")[2]
    if sid.partition("|")[0] != source or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_:-]{0,127}", raw):
        return DEFAULT_OPENER
    if source in (".workbuddy-ai", "codex", ".claude") and not re.fullmatch(
            r"[a-fA-F0-9]{8}(?:-[a-fA-F0-9]{4}){3}-[a-fA-F0-9]{12}", raw):
        return DEFAULT_OPENER
    if (source in _HISTORY_SCHEMES or source in _APP_IDS) and not terminal:
        return {'level':'focus','kind':'focus'}
    route = OPENERS.get(source)
    if source in (".qoder", ".qoder-cn", ".qwenworkcn"):
        target = route_data(source, refresh).get(raw)
        if target is None:
            return {"level": "app", "kind": "url",
                    "tpl": APP_LINKS.get(source, source[1:] + "://")}
        if source == ".qwenworkcn":
            route = ("qwenwork-cn://notification-click?chatId=" + quote(target[0], safe="")
                     + "&subChatId=" + quote(target[1], safe=""))
    if source in ("codex", ".claude", "zcode", "opencode"):
        route = route_data("cli", refresh).get(source)
        if source == "zcode" and not re.fullmatch(r"sess_[0-9a-fA-F-]{36}", raw):
            route = None
        if source=='codex' and not terminal:
            route='codex://threads/{sid}'
        if isinstance(route, tuple):
            return {"level": "terminal", "kind": "console", "argv": route}
    if route:
        return {"level": "chat", "kind": "url", "tpl": route}
    if source in APP_LINKS:
        return {"level": "app", "kind": "url", "tpl": APP_LINKS[source]}
    return DEFAULT_OPENER



def reveal_file(path):
    """在资源管理器里选中这个文件；文件已删则退回打开它所在目录。"""
    if not path or not Path(path).is_absolute():
        return False
    f = Path(path)
    if f.exists():
        subprocess.Popen(["explorer", "/select," + str(f)])
        return True
    if f.parent.is_dir():
        subprocess.Popen(["explorer", str(f.parent)])
        return True
    return False


def open_session(con, sid, expected=None, explicit_ide=False):
    """只接受索引内的会话，客户端、协议、命令行均由服务端选择。"""
    with NO_LOCK:
        row = con.execute("select source, project, src_file from session where sid=?",
                          (sid,)).fetchone()
    if row is None:
        return {"error": "这场会话不在索引里，刷新一次再试"}
    source=row['source']
    if source==TRAE_SOURCE and expected=='trae-ide' and explicit_ide:
        url=trae_ide_url(trae_id(row['src_file']))
        app=protocol_exe('trae-cn')
        if not url or not app or app.name.lower()!='trae cn.exe' or not app.is_file():
            return {'error':'无法确认 Trae IDE 的账号或协议，未发送链接'}
        try:
            return open_desktop(con,source,sid,{'kind':'trae-ide'},url)
        except (OSError,ValueError) as error:
            return {'error':str(error)}
    op = opener_for(source, sid, refresh=True, terminal=expected=='terminal')
    # Cards send only the SID. Use the same allowlist as the board, including
    # when the client was closed. A stale Raccoon button must never run UIA.
    if source=='raccoon' and expected=='locate':
        expected='focus'
    if expected in (None,'locate') and op['kind']=='focus' and source in _SIDEBAR_CLIENTS:
        op=dict(op,level='locate')
    if expected=='hint' and op['kind']=='focus':
        return {'hint':history_hint(con,source,sid,'')['hint']}
    if expected is not None and expected != op["level"]:
        return {"error": "客户端会话状态已变化，请重新连接后再试"}
    raw = sid.split("|", 1)[1] if "|" in sid else sid
    err = ""
    try:
        if op["kind"] in ("url","focus"):
            url=None
            if op["kind"]=="url":
                url=op["tpl"].format(sid=quote(raw,safe=""),dir=quote(row["project"] or "",safe=""))
            return open_desktop(con,source,sid,op,url)
        elif op["kind"] == "console":
            if not re.fullmatch(r"[\w.:\-]{1,128}", raw):
                return {"error": "会话 ID 格式异常，不启动外部命令"}
            argv = [a.replace("{sid}", raw) for a in op["argv"]]
            proj = (row["project"] or "").strip()
            cwd = Path(proj) if proj else None
            # 终端只恢复本地已有的会话，避免 OpenCode 为已删除的 ID 新建记录。
            if row["source"] in ("opencode", "zcode"):
                db = sqlite3.connect(Path(row["src_file"]).as_uri() + "?mode=ro", uri=True, timeout=.3)
                try:
                    if not db.execute("select 1 from session where id=?", (raw,)).fetchone():
                        return {"error": "客户端会话已移除，仍可在看板阅读原文"}
                finally:
                    db.close()
            subprocess.Popen(argv, cwd=str(cwd) if cwd and cwd.is_absolute() and cwd.is_dir() else None,
                             creationflags=getattr(subprocess, "CREATE_NEW_CONSOLE", 0))
        else:
            if not reveal_file(row["src_file"]):
                return {"error": "原始记录文件已经不在了"}
            return {"ok": True, "level": "file", "text": OPEN_TEXT["file"], "copy": ""}
        return {"ok": True, "level": op["level"], "text": OPEN_TEXT[op["level"]],
                "copy": ""}
    except (OSError, ValueError, sqlite3.Error) as e:
        err = str(e) if isinstance(e,ValueError) else '客户端或本地会话库暂时不可用'
    return {"error":err,"unverified":True} if expected=='locate' else {"error":err}


def example_terms(con):
    """首页示例线索：从索引里挑真实存在的项目名与产物文件名。

    不能把话题写死在代码里——那等于把使用者的私人上下文印在源码上。
    """
    with NO_LOCK:
        projs = [r["p"].strip() for r in con.execute(
            "select project_name p from session where project_name<>'' "
            "and project_name<>'(未知项目)' group by p "
            "order by count(*) desc, max(ended) desc limit 6").fetchall()]
        arts = [r["a"] for r in con.execute(
            "select artifacts a from session where artifacts<>'' "
            "order by ended desc limit 60").fetchall()]
    out, seen = [], set()

    def push(t):
        t = (t or "").strip().split("\n")[0]
        key = t.lower()
        if 2 <= len(t) <= 24 and key not in seen:
            seen.add(key)
            out.append(t)

    for p in projs:
        if len(out) < 3:
            push(p)
    for blob in arts:
        for line in blob.split("\n"):
            base = line.strip().replace("\\", "/").split("/")[-1]
            if base.split(".")[-1].lower() in ("docx", "pptx", "xlsx", "md", "py", "pdf"):
                push(base)
        if len(out) >= 6:
            break
    for fb in ("报错", "总结", "README"):
        if len(out) >= 6:
            break
        if fb not in seen:
            push(fb)
    return out[:6]


def overview(con):
    """汇总索引概况。sources 里包含所有已发现的数据源 + AgentCockpit registry 的全部 Agent
    （包括 0 场的），让用户能看到全部产品，而不是只看到有数据的那几个。"""
    with NO_LOCK:
        # 有会话的数据源计数
        counts = {r["source"]: r for r in con.execute(
            "select source,count(*) n,max(ended) b from session "
            "group by source")}
        repeats=0
        if TRAE_SOURCE in counts:
            mapping=trae_groups(con)
            repeats=len(mapping)-len(set(mapping.values()))
            counts[TRAE_SOURCE]=dict(counts[TRAE_SOURCE])
            counts[TRAE_SOURCE]['n']-=repeats
        # 合并所有已发现的数据源（discover_sources 自带 10 分钟缓存，不会每次都重扫）
        all_srcs = []
        seen = set()
        for sid, label, _kind, _roots in discover_sources():
            seen.add(sid)
            c = counts.get(sid)
            all_srcs.append({
                "source": sid, "label": label,
                "n": c["n"] if c else 0,
                "b": c["b"] if c else None,
            })
        # AgentCockpit registry 里有、但此刻没探到数据目录的：仍然按索引里的真实场数报。
        # 客户端升级会把 SQLite 文件短暂挪走，写死 0 会让用户以为历史没了。
        for rid, rlabel in AGENT_REGISTRY:
            sid = REGISTRY_MAP.get(rid, rid)
            if sid in seen:
                continue
            seen.add(sid)
            c = counts.get(sid)
            all_srcs.append({"source": sid, "label": DISPLAY_NAMES.get(sid, rlabel),
                             "n": c["n"] if c else 0, "b": c["b"] if c else None})
        # 有数据的排前面，没数据的排后面；各自按数量/名称排
        all_srcs.sort(key=lambda s: (-s["n"], s["label"]))
        tot = con.execute("select count(*) c from session").fetchone()["c"] - repeats
        days = con.execute("select count(distinct day) c from session where day<>''").fetchone()["c"]
        msgs = con.execute("select count(*) c from msg_fts").fetchone()["c"]
        last = con.execute("select v from meta where k='last_refresh'").fetchone()
    return {"sources": all_srcs, "total": tot, "days": days, "messages": msgs,
            "uncovered": UNCOVERED, "unrecognized": UNRECOGNIZED,
            "no_chat": KNOWN_NO_CHAT_DIRS,
            "examples": example_terms(con),
            "last_refresh": float(last["v"]) if last else None}


_LIVE_TAIL = {}
_LIVE_LOCK = threading.Lock()


def desktop_feed(con):
    # The regular index discovers new sessions. Between scans, read only the tail of
    # active JSONL files so an unanswered question can surface while the agent waits.
    now = time.time()
    select = """select s.sid,s.label,s.title,s.project_name,s.ended,s.source,s.src_file,
                 d.ts,d.kind,d.summary,d.call_id from session s left join desktop_signal d on d.sid=s.sid """
    recent = [dict(r) for r in con.execute(select + "where s.auto=0 order by s.ended desc limit 16")]
    active = {r["sid"]:dict(r) for r in con.execute(select + "where s.auto=0 and (s.ended>? or d.ts>?)", (now-86400,now-86400))}
    # An old indexed session may be resumed today. Its indexed timestamp does not
    # change until the next scan, so check the file's modification time as well.
    for row in con.execute(select + "where s.auto=0 and coalesce(s.ended,0)<=? and coalesce(d.ts,0)<=?", (now-86400, now-86400)):
        path = Path(row["src_file"])
        if path.suffix == ".jsonl":
            try:
                if path.stat().st_mtime > now-300:
                    active[row["sid"]] = dict(row)
            except OSError:
                pass
    notifications = []
    with _LIVE_LOCK:
        for sid, row in active.items():
            previous = (row["ts"],row["kind"],row["summary"],row["call_id"]) if row["ts"] else None
            path = Path(row["src_file"])
            if path.suffix == ".jsonl":
                try:
                    st = path.stat()
                    if st.st_mtime > now-300:
                        sig = (st.st_mtime_ns,st.st_size,previous)
                        cached = _LIVE_TAIL.get(sid)
                        if not cached or cached[0] != sig:
                            signal = previous
                            with path.open("rb") as fp:
                                start = max(0, st.st_size-262144)
                                fp.seek(start)
                                if start:
                                    fp.readline()
                                for line in fp.read(262144).splitlines():
                                    try:
                                        rec = json.loads(line)
                                    except (ValueError, UnicodeError):
                                        continue
                                    if isinstance(rec, dict) and (not rec.get("sessionId") or str(rec["sessionId"]) == sid.split("|",1)[-1]):
                                        signal = desktop_signal(signal,rec,to_epoch(rec.get("timestamp")))
                            _LIVE_TAIL[sid] = sig, signal
                        previous = _LIVE_TAIL[sid][1]
                except OSError:
                    pass
            if previous and previous[1] in ("choice","complete") and previous[0] > now-86400:
                notifications.append({"sid":sid,"label":display_label(row),"kind":previous[1],"at":previous[0],
                                      "summary":previous[2],"title":row["title"],
                                      # 新增路由只响应用户点击，桌面助手不自动切到新增的客户端。
                                      "can_focus":row["source"] in {".workbuddy", ".qoder", ".qoder-cn",
                                          ".qwenworkcn", "zcode", "opencode"} and
                                          opener_for(row["source"], sid)["kind"]=="url"})
        for sid in _LIVE_TAIL.keys()-active.keys():
            del _LIVE_TAIL[sid]
    notifications.sort(key=lambda e:e["at"],reverse=True)
    return {"events":notifications, "recent":[{k:r[k] for k in ("sid","label","title","project_name","ended")} for r in recent],
            "indexed_at":STATE["last_scan"]}


# --------------------------------------------------------------------------
# 正在进行的任务（桌面助手「任务」页）
# --------------------------------------------------------------------------

_LT_CACHE = {"at": 0.0, "data": None}
_LT_TTL = 5.0
_LT_LOCK = threading.Lock()
_LT_INJ = re.compile(
    r"^\s*<(INSTRUCTIONS|user_instructions|environment_context|turn_context|"
    r"user_action|system_warning|permissions_input|persisted-file|qoder_[a-z_]+|"
    r"message_quote|system-reminder|user_query|attached_files|skill_[a-z_]+)\b", re.I)
_LT_TAG = re.compile(r"^<[A-Za-z_][\w:-]*[\s>]")
_LT_PREFIX = re.compile(
    r"^(#\s*AGENTS\.md instructions|\[Request interrupted|\[Interrupted|Caveat:|"
    r"<environment_context|#\s*Context from my IDE|#\s*Files mentioned by the user|"
    r"#\s*Environment\b|#\s*Response annotations|"
    r"You are (implementing|working|powered by|a |an |an? assistant)|"
    r"Read-only (research|static analysis|code review|investigation)|"
    r"Codebase and user instructions are shown below|"
    r"This session is being continued|"
    r"The TodoWrite tool hasn't been used|"
    r"Use the \w+ tool|\[Truncated:|Today's date is |Available agent types for|"
    r"The following skills are available|"
    r"\[@[^\]]+\]\(plugin://|@plugin#)", re.I)
_LT_IMG = re.compile(r"<image_local_path>.*?</image_local_path>", re.S | re.I)
_LT_IMG2 = re.compile(r"</?image[^>]*>", re.I)
_LT_QUOTE = re.compile(r"<(conversation_quote|message_quote|original_text)\b[^>]*>.*?(?:</\1>|$)",
                       re.S | re.I)
_LT_AT_IMG = re.compile(r"@image#\d+:[^\s]+")
_LT_SECRET = re.compile(
    r"(sk-[A-Za-z0-9_\-]{8,}|ghp_[A-Za-z0-9]{10,}|gho_[A-Za-z0-9]{10,}|"
    r"xox[baprs]-[A-Za-z0-9\-]{10,}|AIza[0-9A-Za-z_\-]{20,}|Bearer\s+[A-Za-z0-9._\-]{16,})")
_LT_NOISE = re.compile(
    r"^(好的?|好|行|可以|嗯+|哦+|ok|okay|继续|谢谢|感谢|收到|对|是的|不用了?|算了|"
    r"没问题|嗯嗯|去吧|开始吧|执行吧|试试|重试|再来|继续吧|hello|hi|go|yes|no|y|n|"
    r"thx|thanks)[。.!！?？~～…、，,\s]*$", re.I)
_LT_FOLLOW = re.compile(
    r"(帮我|帮忙|请你|麻烦|给我|能不能|能否|可不可以|把.{0,40}(改|换|加|删|去|调|挪|移|修)|"
    r"改一下|改成|改为|修改|修复|修一下|修好|修掉|新增|添加|加上|加一个|加个|去掉|删除|移除|"
    r"实现|做一个|写一个|写个|生成|创建|整理|梳理|排查|检查|测试|验证|核对|对比|分析|调研|总结|"
    r"查一下|查查|看看|看一下|找一下|搜一下|搜索|运行|部署|安装|下载|提交|清理|优化|重构|更新|"
    r"复现|定位|处理|解决|完成|试试|试一下|跑一下|继续改|再来|重试|重新|换一个|换成|调一下|调整|"
    r"补一下|补充|搞一下|弄一下|同步|迁移|升级|回滚|备份|归档|发布|编译|重启|配置|设置)")
_LT_REQ = re.compile(r"(帮我|帮忙|请你|麻烦|给我|能不能|能否|可不可以|请)")
_LT_GENERIC = re.compile(
    r"^(询问当前情况|新对话|新的对话|新会话|未命名|无标题|untitled|new chat|hello|hi|"
    r"你好|测试|test|对话|默认会话|继续)$", re.I)


def _lt_clean(raw):
    t = raw or ""
    t = _LT_QUOTE.sub(" ", t)
    t = _LT_IMG.sub(" ", t)
    t = _LT_IMG2.sub(" ", t)
    t = _LT_AT_IMG.sub("[图片]", t)
    t = _LT_SECRET.sub("[密钥已隐藏]", t)
    t = re.sub(r"\s+", " ", t.replace("\r", " ").replace("\n", " ").replace("\t", " ")).strip()
    if len(t) > 600:
        t = t[:600].rstrip() + "…"
    return t


def _lt_noise(t):
    if len(t) < 4 or _LT_INJ.match(t) or _LT_PREFIX.match(t) or _LT_TAG.match(t) or _LT_NOISE.match(t):
        return True
    core = re.sub(r"\[图片\]", "", t)
    return not re.search(r"[\w\u4e00-\u9fff]", core)


def _lt_norm(t):
    return re.sub(r"[^0-9a-z\u4e00-\u9fff]+", "", (t or "").lower())


def _lt_follow(t):
    if _lt_noise(t) or len(t) < 10 or not _LT_FOLLOW.search(t):
        return False
    if t.rstrip().endswith(("?", "？")) and not _LT_REQ.search(t):
        return False
    return True


def live_tasks(con, force=False):
    """此刻正在进行的任务：每场对话一行，取最近一条像任务的用户指令。

    - 等你回复：桌面信号最新为 choice 且在 72 小时内
    - 进行中：running 信号在 2 小时内，或会话 15 分钟内有活动
    - TraeWork 每个回合记成一条 session，但同一场对话共用同一个 session_memory 文件，按文件合并
    - 不同会话但任务文本相同（重复开的会话）只留最新一条
    结果缓存 5 秒，桌面助手每 4 秒轮询不会反复扫全表。
    """
    now = time.time()
    with _LT_LOCK:
        if not force and _LT_CACHE["data"] and now - _LT_CACHE["at"] < _LT_TTL:
            return _LT_CACHE["data"]
    cutoff = now - 7 * 86400
    rows = []
    with NO_LOCK:
        sessions = {}
        for r in con.execute(
                "select sid,source,label,title,project_name,started,ended,src_file from session "
                "where auto=0 and coalesce(ended,started)>=? order by coalesce(ended,started) desc",
                (cutoff,)):
            sessions[r["sid"]] = r
        signals = {}
        try:
            for r in con.execute("select sid,ts,kind from desktop_signal"):
                signals[r["sid"]] = (r["kind"], float(r["ts"] or 0))
        except sqlite3.Error:
            pass
        buckets = {}
        for r in con.execute(
                "select sid,ts,substr(body,1,4000) body from msg_fts where role='user' "
                "order by sid,cast(seq as integer)"):
            sid = r["sid"]
            if sid not in sessions:
                continue
            t = _lt_clean(r["body"] or "")
            if _lt_noise(t):
                continue
            ts = float(r["ts"] or 0)
            b = buckets.setdefault(sid, {"first": None, "live": None})
            if b["first"] is None:
                b["first"] = (t, ts)
                b["live"] = (t, ts)
            elif _lt_follow(t):
                b["live"] = (t, ts)
    for sid, s in sessions.items():
        ended = float(s["ended"] or 0)
        sig = signals.get(sid)
        b = buckets.get(sid)
        last = b["live"] if b else None
        text, ts = last if last else ("", 0.0)
        if not text:
            title = _lt_clean((s["title"] or "")[:600])
            if not (title and len(title) >= 8 and not _lt_noise(title) and not _LT_GENERIC.match(title)):
                continue
            text, ts = title, float(s["started"] or 0)
        status = ""
        if sig:
            kind, sts = sig
            if kind == "choice" and sts >= now - 72 * 3600:
                status = "waiting"
            elif kind == "running" and sts >= now - 2 * 3600:
                status = "running"
        if not status and ((ended and ended >= now - 900) or (ts and ts >= now - 900)):
            status = "running"
        if not status or _lt_noise(text):
            continue
        src = str(s["src_file"] or "")
        base = Path(src).name if src else ""
        group = src if base.startswith("session_memory_") else sid
        rows.append({
            "id": "t:" + hashlib.sha1(f"{sid}|{_lt_norm(text)[:120]}".encode("utf-8")).hexdigest()[:12],
            "sid": sid, "group": group, "text": text,
            "agent": display_label(s) or s["source"] or "Agent",
            "project": s["project_name"] or "",
            "session_title": _lt_clean((s["title"] or "")[:600]),
            "status": status, "ts": ts or float(s["started"] or 0),
            "active_ts": max(ts or 0.0, ended, sig[1] if sig else 0.0),
            "jumpable": True,
        })
    by_group = {}
    for row in rows:
        g = row.pop("group")
        cur = by_group.get(g)
        if cur is None or (row["active_ts"], row["ts"]) > (cur["active_ts"], cur["ts"]):
            by_group[g] = row
    out, seen = [], set()
    for row in sorted(by_group.values(), key=lambda r: (-r["active_ts"], -r["ts"])):
        key = _lt_norm(row["text"])
        if key and key in seen:
            continue
        if key:
            seen.add(key)
        out.append(row)
    data = {"ok": True, "tasks": out, "count": len(out),
            "waiting": sum(1 for t in out if t["status"] == "waiting"),
            "running": sum(1 for t in out if t["status"] == "running"),
            "generated_at": now}
    with _LT_LOCK:
        _LT_CACHE.update(at=now, data=data)
    return data


def browse(con):
    with NO_LOCK:
        rows = con.execute(
            "select sid,label,source,title,project_name,n_msg,started,day from session "
            "order by coalesce(ended,started) desc limit 400").fetchall()
    groups = []
    for r in rows:
        d = r["day"] or "未知日期"
        if not groups or groups[-1]["day"] != d:
            groups.append({"day": d, "items": []})
        groups[-1]["items"].append(dict(r))
    return groups


# --------------------------------------------------------------------------
# 服务
# --------------------------------------------------------------------------

STATE = {"progress": "正在扫描本机 Agent 记录…", "ready": False, "last_scan": 0.0}
REFRESH_MIN_INTERVAL = 45     # 秒。扫描在后台线程循环跑，查询请求永远只读索引，不陪它等


def serve(port, open_browser, initial_query):
    url = f"http://127.0.0.1:{port}/"
    if initial_query:
        url += "?q=" + quote(initial_query)
    if already_running(port):
        print(f"已有 AgentFind 服务在运行 → {url}")
        # Only the listening process publishes readiness for a new launcher.
        if open_browser:
            webbrowser.open(url)
        return

    con = connect()

    def worker():
        first = True
        while True:
            try:
                if first:
                    try:
                        n = retitles(con)
                        if n:
                            print(f"标题规则升级：重命名 {n} 场会话")
                    except Exception as e:
                        print(f"标题回填失败：{type(e).__name__}: {e}")
                # 每轮重新发现一次源：新装/卸载的 Agent 就是这么被跟上的（discover 自带 10 分钟缓存）
                stats = refresh(con, discover_sources(), log=print if first else None)
                STATE["progress"] = (f"索引已就绪：新增 {stats['new']}、更新 {stats['updated']} 个记录文件")
            except Exception as e:
                STATE["progress"] = f"索引失败：{type(e).__name__}: {e}"
                print(STATE["progress"])
            STATE["ready"] = True
            STATE["last_scan"] = time.time()
            first = False
            time.sleep(REFRESH_MIN_INTERVAL)

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def _send(self, raw, ctype):
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def _json(self, obj, code=200):
            self._send(json.dumps(obj, ensure_ascii=False).encode("utf-8"),
                       "application/json; charset=utf-8")

        def do_GET(self):
            u = urlparse(self.path)
            q = {k: v[0] for k, v in parse_qs(u.query).items()}
            try:
                if u.path in ("/", "/index.html"):
                    self._send(PAGE.encode("utf-8"), "text/html; charset=utf-8")
                elif u.path == "/api/desktop-feed":
                    self._json(desktop_feed(read_con()))
                elif u.path == "/api/live-tasks":
                    self._json(live_tasks(read_con()))
                elif u.path == "/api/agentfind":
                    self._json({"service": "AgentFind", "sessions_ui": 1,
                                "script": SCRIPT_FINGERPRINT, "sessions_contract": SESSIONS_CONTRACT,
                                "pid": os.getpid()})
                elif u.path == "/api/meta":
                    ov = overview(read_con())
                    ov.update(progress=STATE["progress"], ready=STATE["ready"], pid=os.getpid(),
                              registry_sources=REGISTRY_MAP)
                    self._json(ov)
                elif u.path == "/api/sessions":
                    self._json({"sessions": session_index(read_con()), "last_scan": STATE["last_scan"],
                                "progress": STATE["progress"], "ready": STATE["ready"]})
                elif u.path == "/api/search":
                    # 只有显式点「刷新索引」才同步扫描；平时后台线程在刷，查询一律只读索引
                    forced = q.get("fresh") == "1"
                    if forced:
                        refresh(con, discover_sources(), force=False)
                        STATE["last_scan"] = time.time()
                    srcs = [s for s in q.get("sources", "").split(",") if s] or None
                    kw = (q.get("q") or "").strip()
                    flt = dict(sources=srcs, day_from=q.get("from") or None,
                               day_to=q.get("to") or None, project=q.get("project") or None,
                               project_query=(q.get("project_query") or "").strip() or None,
                               limit=min(int(q.get("limit", 60)), 300),
                               hide_auto=q.get("auto") == "0")
                    if kw:
                        res = search(read_con(), kw, sort=q.get("sort", "relevance"), **flt)
                        total, browsing = None, False
                    else:
                        res, total = recent_sessions(read_con(), **flt)
                        browsing = True
                    self._json({"results": res, "total": total, "browse": browsing,
                                "progress": STATE["progress"], "scanned": forced,
                                "last_scan": STATE["last_scan"]})
                elif u.path == "/api/wordcloud":
                    # Strict read-only index access; never refresh raw clients here.
                    self._json(conversation_wordcloud(q))
                elif u.path == "/api/session":
                    self._json(session_detail(read_con(), q.get("id", "")) or {"error": "会话不在索引中"})
                elif u.path == "/api/browse":
                    self._json({"days": browse(read_con())})
                else:
                    self._json({"error": "not found"}, 404)
            except Exception as e:
                self._json({"error": f"{type(e).__name__}: {e}"}, 500)

        def do_POST(self):
            """只有 /api/open：会启动本机应用，所以要求自定义头 + 同源，挡掉别的网页跨站调用。"""
            u = urlparse(self.path)
            if u.path != "/api/open":
                return self._json({"error": "not found"}, 404)
            if self.headers.get("X-Requested-With") != "agentfind":
                return self._json({"error": "forbidden"}, 403)
            origin = (urlparse(self.headers.get("Origin") or "").netloc).lower()
            bound = self.server.server_address[1]
            if origin and origin not in (f"127.0.0.1:{bound}", f"localhost:{bound}"):
                return self._json({"error": "forbidden"}, 403)
            try:
                n = min(int(self.headers.get("Content-Length") or 0), 4096)
                payload = json.loads(self.rfile.read(n).decode("utf-8") or "{}")
                sid = str(payload.get("sid", ""))[:200]
                self._json(open_session(read_con(), sid, payload.get("level"), payload.get("start") is True))
            except Exception as e:
                self._json({"error": f"{type(e).__name__}: {e}"}, 500)

    ThreadingHTTPServer.allow_reuse_address = True
    httpd = None
    for cand in range(port, port + PORT_SPAN):
        try:
            srv = ThreadingHTTPServer(("127.0.0.1", cand), Handler)
        except OSError:
            continue
        # 自证走不碰数据库的 /api/agentfind（带 pid），扫描写库再慢也不会把
        # 归我们的好端口误判成"没抢到"、白往后漂。
        threading.Thread(target=srv.serve_forever,
                         kwargs={"poll_interval": 0.05}, daemon=True).start()
        if is_me_running(cand):
            httpd, port = srv, cand
            break
        print(f"端口 {cand} 上应答的不是本进程（被别的程序影子绑定了），换下一个")
        srv.shutdown()
        srv.server_close()
    if httpd is None:
        print(f"{port} 往后 {PORT_SPAN} 个端口都没真抢到——多半是被别的程序用 "
              f"SO_REUSEADDR 影子绑了（bind 成功但请求到不了我们）。"
              f"换个端口试试：agentfind --port 9000")
        con.close()
        return
    threading.Thread(target=worker, daemon=True).start()
    url = f"http://127.0.0.1:{port}/"
    if initial_query:
        url += "?q=" + quote(initial_query)
    write_port_file(port)
    print(f"AgentFind → {url}")
    print("只读索引，不改任何原始记录。Ctrl+C 停止服务。")
    if open_browser:
        threading.Timer(1.5, lambda: webbrowser.open(url)).start()
    try:
        threading.Event().wait()
    except KeyboardInterrupt:
        print("\n已停止。")
    finally:
        httpd.server_close()


# --------------------------------------------------------------------------
# 前端
# --------------------------------------------------------------------------

PAGE = r"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>AgentFind · 本机 Agent 对话检索</title>
<script>
const launchParams=new URLSearchParams(location.search);
const embedded=launchParams.get('embed')==='cockpit' && window.parent!==window;
document.documentElement.classList.toggle('embedded',embedded);
const colorPreference=matchMedia('(prefers-color-scheme:dark)');
function setPageTheme(theme){document.documentElement.dataset.theme=['light','dark'].includes(theme)?theme:colorPreference.matches?'dark':'light'}
setPageTheme(embedded?launchParams.get('theme'):null);
colorPreference.addEventListener('change',()=>{if(!embedded)setPageTheme(null)});
window.addEventListener('message',e=>{if(embedded && e.source===parent && e.data?.type==='cockpit-theme')setPageTheme(e.data.theme)});
</script><style>
:root{--ink:#0F172A;--mid:#334155;--mute:#64748B;--line:#E2E8F0;--bg:#F8FAFC;--red:#B91C1C}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--ink);
 font:14px/1.65 "Segoe UI","Microsoft YaHei",system-ui,sans-serif}
header{background:#fff;border-bottom:1px solid var(--line);padding:15px 0}
.inner{max-width:1180px;margin:0 auto;padding:0 26px}
h1{margin:0;font-size:16px;letter-spacing:.4px}
h1 small{font-weight:400;color:var(--mute)}
.sub{color:var(--mute);font-size:12px;margin-top:3px}
.wrap{max-width:1180px;margin:0 auto;padding:0 26px 70px}
.bar{background:#fff;border:1px solid var(--line);border-radius:8px;padding:13px;margin:16px 0;
 position:sticky;top:0;z-index:20;box-shadow:0 2px 10px rgba(15,23,42,.05)}
.q{display:flex;gap:8px;flex-wrap:wrap}
input[type=text]{flex:1;min-width:240px;border:1px solid var(--line);border-radius:6px;
 padding:9px 12px;font-size:15px;color:var(--ink);background:#fff}
input[type=text]:focus{outline:2px solid var(--ink);outline-offset:-1px}
button{border:1px solid var(--ink);background:var(--ink);color:#fff;border-radius:6px;
 padding:8px 15px;font-size:13px;cursor:pointer;white-space:nowrap}
button.ghost{background:#fff;color:var(--ink)}
button.go{background:var(--red);border-color:var(--red)}
button.go:disabled{opacity:.45;cursor:wait}
.filters{display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin-top:10px;font-size:12px}
.chip{border:1px solid var(--line);border-radius:999px;padding:2px 10px;cursor:pointer;
 user-select:none;background:#fff;color:var(--mid);display:inline-block}
.chip.on{background:var(--ink);color:#fff;border-color:var(--ink)}
.chip .n{opacity:.55;margin-left:4px;font-size:11px}
input[type=date]{border:1px solid var(--line);border-radius:5px;padding:2px 5px;font-size:12px}
select{border:1px solid var(--line);border-radius:5px;padding:4px 6px;font-size:12px;background:#fff}
.status{color:var(--mute);font-size:12px;margin-left:auto}
.row{display:flex;gap:12px;margin-top:11px;align-items:center;flex-wrap:wrap}
.lnk{font-size:12px;color:var(--mute);cursor:pointer;text-decoration:underline}
.lnk:hover{color:var(--red)}
#mask{position:fixed;inset:0;background:rgba(15,23,42,.45);display:none;z-index:50}
#drawer{position:fixed;top:0;height:100%;z-index:51}
/* 表格视图：按列排序、看条数、比大小 */
.twrap{overflow:auto;border:1px solid var(--line);border-radius:8px;max-height:78vh}
table.tbl{width:100%;border-collapse:collapse;font-size:12.5px}
.tbl thead th{position:sticky;top:0;z-index:1;background:var(--bg);text-align:left;padding:7px 9px;
 border-bottom:1px solid var(--line);white-space:nowrap;color:var(--mid);cursor:pointer;
 user-select:none}
.tbl thead th:hover,.tbl th.on{color:var(--red)}
.tbl th i{font-style:normal;margin-left:3px;font-size:10px}
.tbl .table-group{text-align:left;padding:9px;background:var(--sunken);color:var(--ink);overflow-wrap:anywhere}
.table-group span,.table-group small{margin-left:10px;font-weight:400;color:var(--mute)}
.tbl .table-more{font-size:12px;padding:4px 10px}
.tbl td{padding:6px 9px;border-bottom:1px solid var(--line);vertical-align:top}
.tbl tr:hover td{background:var(--bg)}
.tbl .num{text-align:right;font-variant-numeric:tabular-nums;white-space:nowrap;color:var(--mid)}
.tbl .ell{max-width:420px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.au{font-size:10px;color:var(--mute);border:1px solid var(--line);border-radius:3px;
 padding:0 3px;margin-left:4px}
.day{margin:18px 0 6px;font-size:13px;font-weight:700;color:var(--mid);
 border-bottom:1px solid var(--line);padding-bottom:4px}
.guide{background:#fff;border:1px solid var(--line);border-radius:8px;padding:18px 22px;margin:6px 0}
.guide h3{margin:0 0 8px;font-size:15px}
.guide ol{margin:0;padding-left:20px;color:var(--mid)}
.guide li{margin:4px 0}
.ex{display:flex;flex-wrap:wrap;gap:8px;margin-top:12px}
.ex b{border:1px solid var(--line);background:var(--bg);border-radius:14px;padding:5px 13px;
 font-weight:400;font-size:13px;cursor:pointer;color:var(--mid)}
.ex b:hover{border-color:var(--ink);color:var(--ink);background:#fff}
.note{font-size:12.5px;color:var(--mute);margin-top:14px;border-top:1px dashed var(--line);padding-top:11px}
.note em{font-style:normal;color:var(--red);font-weight:700}
#jump-status:not([hidden]){display:flex;align-items:center;gap:12px;position:fixed;bottom:14px;right:16px;
 max-width:min(470px,calc(100vw - 32px));padding:10px 12px;border-radius:10px;
 color:var(--ink);background:var(--bg);border:1px solid var(--link);box-shadow:0 3px 16px #0002;z-index:62}
#jump-message{overflow-wrap:anywhere;line-height:1.5;font-size:13px;max-height:28vh;overflow:auto}
#jump-status button{flex:none}
.toast{position:fixed;left:50%;bottom:32px;transform:translateX(-50%);background:var(--ink);
 color:#fff;padding:8px 16px;border-radius:6px;font-size:12px;opacity:0;transition:.2s;z-index:60}
.toast.on{opacity:1}
html:root{color-scheme:light;--ink:#172239;--mid:#384456;--mute:#6b6359;--line:#ded5c5;--bg:#f3ede3;--dot:#ddd3c1;--surface:#fffdf8;--sunken:#f2eee6;--red:#874014;--tint:#fff2bf;--on-accent:white;--navy:#152239;--active:white;--link:#244ca0;--tape:#fffdf4b8}
html[data-theme=dark]:root{color-scheme:dark;--ink:#f3eee6;--mid:#ded9d2;--mute:#bbb6ac;--line:#474644;--bg:#191a1c;--dot:#333538;--surface:#24262b;--sunken:#30343b;--red:#ffd990;--tint:#49402b;--on-accent:#241c11;--navy:#ede4ce;--active:#202838;--link:#adcfff;--tape:#faf3da32}
body{font:13px/1.5 "Segoe UI","Microsoft YaHei UI",sans-serif;min-height:100dvh;background:radial-gradient(var(--dot) .85px,transparent 1px) 0 0/21px 21px var(--bg)}
header{background:var(--surface);padding:12px 0;border-color:var(--line)}
h1{font-size:19px}h1 small{font-size:13px}
html.embedded header{display:none}
.inner,.wrap{max-width:1640px;padding:0 13px;margin:auto}
html.embedded .wrap{max-width:none}
button,input,select{font:inherit}
button,button.ghost,select,input[type=text],input[type=date],input[type=search],.guide,.twrap,.tbl,.chip,.card,.dh,#drawer{background:var(--surface);color:var(--ink);border:1px solid var(--line)}
button,select,input[type=text],input[type=date],input[type=search]{padding:4px 9px;min-width:0;font-size:12px;border-radius:7px}
select{padding-inline:6px}
button.ghost:hover,button:hover,select:hover{border-color:var(--mute);background:var(--sunken)}
button:focus-visible,summary:focus-visible,select:focus-visible,input:focus-visible{outline:2px solid var(--link);outline-offset:1px}
button:disabled{cursor:wait;opacity:.6}
button.go,.chip.on,.board-tools button.active,.tool-line button[aria-pressed=true],#filters .on{background:var(--navy);border-color:var(--navy);color:var(--active)}
button.go:hover{opacity:.87}
button[hidden],[hidden]{display:none!important}
.bar{margin:0 -13px;padding:7px 13px;background:var(--surface);border:0;border-bottom:1px solid var(--line);border-radius:0;box-shadow:0 2px 5px #392e1710;overflow-anchor:none;max-height:70dvh;overflow:auto}
.search-row{display:grid;grid-template-columns:minmax(0,1fr) minmax(110px,15%) auto auto auto;gap:6px}
.search-row>*{height:30px}.search-row button{padding-inline:13px}
.query{position:relative;min-width:0}
.query svg{position:absolute;left:10px;top:7px;color:var(--mute)}
#q{width:100%;height:100%;padding-left:33px;background:var(--sunken);font-size:13px}
.filter-row,.tool-line,.board-tools,.session-actions,.note-head,.detail-top,.detail-tools{display:flex;align-items:center;gap:6px;min-width:0}
.filter-row{flex-wrap:wrap;margin-top:7px;font-size:12px}
#project-query{flex:1 1 122px}#proj{max-width:145px}
@media(max-width:990px){.filter-row button{padding-inline:6px}#proj{max-width:117px}}
#chips{gap:4px}.note{margin-top:8px;padding-top:6px}
#bar-restore{margin-top:8px}
.tool-line{padding:8px 0 2px;flex-wrap:wrap;gap:4px}
.tool-line button{padding:3px 10px;border-radius:16px;background:transparent;border-color:transparent}
.tool-line button:hover{background:var(--surface);border-color:var(--line)}
.tool-line .board-tools{gap:2px;border-right:1px solid var(--line);padding-right:7px;margin-right:3px}
.tool-line button[aria-pressed=true]:hover{background:var(--navy)}
.tool-line>#status{margin:0 3px 0 auto;min-width:0;color:var(--mute);font-variant-numeric:tabular-nums}
#clear-filter{color:var(--link)}
.board,.board-items{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(234px,100%),1fr));gap:13px 11px;align-items:stretch}
.board{padding:8px 0 35px}
.board-column{grid-column:1/-1;min-width:0}
.board-column.single{grid-column:auto;display:flex;flex-direction:column}
.single .board-items{flex:1;grid-template-columns:minmax(0,1fr)}
.board-heading{display:flex;align-items:baseline;gap:8px;margin:0 0 10px 1px;min-width:0}
.board-heading strong,.board-location,.agent-badge,.project,.detail-title{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.board-heading strong{font-size:14px;min-width:0}
.board-heading span,.board-location{font-size:11.5px;color:var(--mute);white-space:nowrap}
.board-location{flex:1}.single .board-location{display:none}
[data-tone]{--paper:#fff5be;--brand:#805307}
[data-tone=mint]{--paper:#def4e8;--brand:#126650}
[data-tone=lilac]{--paper:#eee6ff;--brand:#61329d}
[data-tone=sky]{--paper:#dfedff;--brand:#144f94}
[data-tone=peach]{--paper:#ffe5d5;--brand:#963c22}
[data-theme=dark] [data-tone]{--paper:#393422;--brand:#ffdd79}
[data-theme=dark] [data-tone=mint]{--paper:#203830;--brand:#78ddba}
[data-theme=dark] [data-tone=lilac]{--paper:#332c47;--brand:#d2b1ff}
[data-theme=dark] [data-tone=sky]{--paper:#22344b;--brand:#94caff}
[data-theme=dark] [data-tone=peach]{--paper:#412d26;--brand:#ffaf90}
.board-card{min-width:0;position:relative;display:flex;flex-direction:column;padding:10px 12px 8px;gap:6px;border:1px solid #6552250d;border-radius:5px 5px 9px 5px;background:var(--paper);box-shadow:0 1px 2px #392e1714,0 6px 12px -8px #392e1745}
.board-card::before{content:"";position:absolute;top:-5px;left:calc(50% - 22px);width:44px;height:10px;transform:rotate(-3deg);background:var(--tape);box-shadow:0 1px 2px #261c0821;pointer-events:none}
.board-card:nth-child(even)::before{transform:rotate(3deg)}
.board-card:focus-within,.board-card:hover{box-shadow:0 0 0 1px var(--brand),0 6px 13px -6px #392e1740}
.agent-badge{display:inline-flex;align-items:center;gap:6px;color:var(--brand);font-size:14px;font-weight:750;letter-spacing:.1px;line-height:1.35;flex-shrink:0}
.agent-badge::before{content:"";height:12px;width:4px;border-radius:2px;background:currentColor}
.note-head{justify-content:space-between;flex-wrap:wrap}
.note-head time,.session-meta{font-size:11px;color:var(--mid);font-variant-numeric:tabular-nums}
.session-name,.excerpt{background:none;border:0;padding:0;border-radius:2px;text-align:left;white-space:normal;overflow-wrap:anywhere;display:-webkit-box;-webkit-box-orient:vertical;overflow:hidden;-webkit-line-clamp:2}
.session-name{font-size:13px;font-weight:600;line-height:1.52}
.excerpt{border-left:2px solid color-mix(in srgb,var(--brand) 40%,transparent);padding-left:7px;font-size:12px;color:var(--mid);line-height:1.5}
.session-name:hover,.excerpt:hover{background:none;color:var(--brand)}
mark{background:#ffce66;color:#472400;border-radius:2px}
.session-actions{margin-top:auto;border-top:1px dashed color-mix(in srgb,var(--brand) 24%,transparent);padding-top:6px;gap:4px;flex-wrap:wrap}
.session-meta{display:flex;gap:5px;align-items:center;flex:1;min-width:44px;white-space:nowrap;overflow:hidden}
.session-meta span:last-child{overflow:hidden;text-overflow:ellipsis;flex:0 0 auto;max-width:100%}
.session-meta:has(.project){flex-basis:100%;justify-content:space-between}
.session-actions button.ghost{font-size:11.5px;padding:2px 6px;border-radius:5px;background:color-mix(in srgb,var(--surface) 50%,transparent);border-color:color-mix(in srgb,var(--brand) 24%,transparent)}
button.jump{color:var(--link);font-weight:600}
.session-actions button.ghost:hover{border-color:var(--brand);background:var(--surface)}
.board-more{grid-column:1/-1;justify-self:center;padding:3px 14px}
.twrap{margin-top:8px}.tbl tr:hover td{background:var(--sunken)}
.tbl .agent-badge{font-size:12px}.tbl td{vertical-align:middle}
body.reading{overflow:hidden}
#drawer{width:min(850px,87vw);right:0;display:flex;flex-direction:column;overflow:hidden;box-shadow:-10px 0 30px #10172722;visibility:hidden}
#drawer.open{visibility:visible}
.dh{flex:none;padding:9px 14px;max-height:48dvh;overflow:auto;border:0;border-bottom:1px solid var(--line)}
.detail-title{font-size:13px;font-weight:600;flex:1}
.detail-tools{margin-top:7px;flex-wrap:wrap}
.detail-tools input{flex:1;min-width:110px}
.detail-tools button,.detail-top button{padding:3px 8px}
#detail-info,#read-count,.who{font-size:11.5px;color:var(--mute)}
#detail-info{overflow-wrap:anywhere;margin:6px 0}
.db{overflow:auto;overscroll-behavior:contain;padding:0 18px 24px;min-height:0}
.m{margin:10px 0;display:flex;flex-direction:column;align-items:flex-start}
.m.user{align-items:flex-end}
.who{border:0;padding:0;margin:0 2px 3px;font-weight:600}
.who time{margin-left:4px;font-weight:400}
.bubble{max-width:94%;background:var(--sunken);border-radius:3px 10px 10px 10px;padding:8px 11px;font-size:13px;line-height:1.65;white-space:pre-wrap;overflow-wrap:anywhere}
.m.user .bubble{background:var(--tint);border-radius:10px 3px 10px 10px}
.bubble pre,.bubble code{font:12px/1.55 Consolas,monospace;white-space:pre-wrap;overflow-wrap:anywhere;background:var(--surface);border-radius:4px;padding:1px 4px}
.bubble pre{padding:8px;margin:4px 0}
.m.focused .bubble{box-shadow:0 0 0 1.5px var(--link)}
.extras{border-left:2px solid var(--line);padding:2px 9px;margin:6px 0}
.extras summary,.note summary{font-size:12px;color:var(--mute);cursor:pointer}
.extra .bubble{font:12px/1.55 Consolas,"Microsoft YaHei UI",monospace;color:var(--mid)}
.dsep{text-align:center;color:var(--mute);font-size:11px;margin-top:10px}
.toast{background:var(--navy);color:var(--active);pointer-events:none}
@media(max-width:680px){
 .search-row{grid-template-columns:1fr auto auto auto;gap:4px}
 .query{grid-column:1/-1}.search-row button{padding-inline:7px}
 .tool-line button{padding-inline:6px}#drawer{width:100vw}
 .detail-top .agent-badge{font-size:12px}.db{padding-inline:10px}
 .board,.board-items{grid-template-columns:repeat(auto-fill,minmax(min(212px,100%),1fr))}
}

/* Conversation vocabulary: local-only, the same source/project scope as the board. */
#wordcloud[hidden]{display:none}#wordcloud{--wc-tone-1:#97532c;--wc-tone-2:#326e83;--wc-tone-3:#726097;--wc-tone-4:#47765c;--wc-tone-5:#936b25;margin:14px 0;overflow-anchor:none}
html[data-theme=dark] #wordcloud{--wc-tone-1:#dfaa83;--wc-tone-2:#83bdcf;--wc-tone-3:#b6a0dc;--wc-tone-4:#94c2a5;--wc-tone-5:#d8bc78}
.wc-head{display:flex;justify-content:space-between;gap:14px;align-items:center;margin-bottom:14px}.wc-head h2{font-size:20px;margin:0}.wc-kicker{font-size:12px;color:var(--mute)}
.wc-controls{display:flex;align-items:center;gap:9px;flex-wrap:wrap;margin-bottom:12px}.wc-controls label{font-size:12px;color:var(--mid)}.wc-controls select{font-size:13px;padding:6px 9px}.wc-controls input{background:var(--surface);color:var(--ink);padding:5px}
#wc-source{min-width:150px;max-width:260px;height:auto;min-height:32px;padding:4px 8px}
.wc-modes{display:flex;gap:4px;flex-wrap:wrap}.wc-modes button{border:1px solid var(--line);padding:6px 12px;border-radius:8px;background:var(--surface);color:var(--mid)}.wc-modes button[aria-pressed=true]{color:var(--red);background:var(--tint);border-color:var(--red)}
.wc-stats{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:10px;margin:12px 0}.wc-stat{border:1px solid var(--line);border-radius:10px;padding:10px 13px;background:var(--surface)}.wc-stat strong{display:block;font-size:23px;line-height:1.4;font-variant-numeric:tabular-nums}.wc-stat span{color:var(--mute);font-size:12px}
.wc-grid{display:grid;grid-template-columns:minmax(0,1.5fr) minmax(240px,1fr);gap:14px}.wc-panel{background:var(--surface);border:1px solid var(--line);border-radius:13px;padding:14px;min-width:0}.wc-panel h3{font-size:13px;margin:0 0 9px}.wc-cloud{min-height:290px;display:flex;align-items:center;justify-content:center}.wc-cloud svg{display:block;width:100%;height:auto}.wc-cloud text{cursor:pointer;transition:opacity .15s}.wc-cloud text:hover,.wc-cloud text:focus{opacity:.65;outline:none;text-decoration:underline}
.wc-list{max-height:360px;overflow:auto;margin:0;padding:0;list-style:none}.wc-list li{margin:0 0 9px}.wc-rank{position:relative;display:grid;grid-template-columns:23px minmax(0,1fr) auto;gap:8px;width:100%;text-align:left;border:0!important;background:transparent;color:var(--ink);padding:4px 0 8px;font-size:12px}.wc-rank em{font-style:normal;color:var(--mute);font-variant-numeric:tabular-nums}.wc-rank b{font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.wc-rank small{color:var(--mute);font-variant-numeric:tabular-nums}.wc-rank::after{content:'';position:absolute;left:31px;bottom:0;height:3px;width:calc((100% - 31px) * var(--ratio));border-radius:4px;background:var(--red);opacity:.48}
.wc-notes{font-size:12px;color:var(--mute);line-height:1.8;margin:12px 0}.wc-notes summary{cursor:pointer}.wc-notes ul{margin:5px 0;padding-left:19px}.wc-warning{color:var(--red);font-size:12px;margin:7px 0}.wc-evidence{margin-top:14px}.wc-evidence[hidden]{display:none}.wc-evidence article{border-top:1px solid var(--line);padding:10px 0}.wc-evidence article p{white-space:pre-wrap;overflow-wrap:anywhere;color:var(--mid);font-size:12px;margin:4px 0}.wc-evidence button{font-size:12px;padding:4px 8px}.wc-evidence .session-meta{white-space:normal}.wc-busy{opacity:.55;pointer-events:none}
@media(max-width:760px){.wc-grid{grid-template-columns:minmax(0,1fr)}.wc-cloud{min-height:210px}.wc-head{align-items:flex-start}.wc-stats{gap:6px}.wc-stat{padding:8px}.wc-stat strong{font-size:20px}}
</style></head><body>
<header><div class="inner">
<h1>会话看板 <small>AgentFind</small></h1>
<div class="sub" id="sub">加载中…</div>
</div></header>
<div class="wrap">
<button class="ghost" id="bar-restore" type="button" onclick="restoreBar()" hidden
 aria-label="显示搜索与筛选栏">▸ 显示搜索与筛选</button>
<div class="bar" id="search-panel">
 <div id="search-body">
  <div class="search-row" role="search" aria-label="搜索会话内容">
   <div class="query">
    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><circle cx="10" cy="10" r="7"/><path d="m15 15 6 6"/></svg>
    <input id="q" type="search" aria-label="搜索会话" placeholder="搜索标题、正文或文件名    /">
   </div>
   <select id="source" aria-label="会话来源"><option value="">全部 Agent</option></select>
   <select id="sort" aria-label="排序"><option value="relevance">按相关度</option><option value="time">最新在前</option><option value="time_asc">最早在前</option></select>
   <button class="ghost" id="search-toggle" type="button" aria-expanded="true" aria-controls="filters">筛选 ▴</button>
   <button class="go" onclick="go()">查找</button>
  </div>
  <div class="fold" id="filters">
   <div class="filter-row">
    <input id="project-query" type="text" aria-label="搜索项目名称或路径" placeholder="项目名称或路径">
    <select id="proj" aria-label="选择项目" onchange="apply()"><option value="">全部项目</option></select>
    <input type="date" id="from" aria-label="起始日期" onchange="apply()"><span>至</span><input type="date" id="to" aria-label="结束日期" onchange="apply()">
    <button class="ghost" id="noauto" onclick="this.classList.toggle('on');apply()">隐藏自动任务</button>
    <button class="ghost" id="advanced-toggle" type="button" aria-expanded="false" aria-controls="advanced-filters">多选 Agent ▾</button>
    <button class="ghost" id="pin-toggle" type="button" aria-pressed="false" title="滚动时保留筛选条件">固定展开</button>
    <button class="ghost" onclick="clearF()">重置筛选</button>
   </div>
   <div id="advanced-filters" hidden><div class="filters" id="chips"></div>
    <details class="note"><summary>索引范围与未收录来源</summary><div id="coverage"></div></details>
   </div>
  </div>
 </div>
</div>
<div class="tool-line">
 <div class="board-tools" id="board-tools" role="group" aria-label="会话分组">
  <button id="group-project" class="active" type="button" aria-pressed="true" onclick="groupBy('project')">按项目</button>
  <button id="group-agent" type="button" aria-pressed="false" onclick="groupBy('agent')">按 Agent</button>
 </div>
 <button class="ghost" id="vbtn" onclick="flip()">表格</button>
 <button class="ghost" id="timeline" aria-pressed="false" onclick="browse()">时间线</button>
 <button class="ghost" id="wordcloud-toggle" type="button" onclick="openWordcloud()" aria-pressed="false">对话词云</button>
 <div class="status" role="status" id="status"></div>
 <button class="ghost" id="clear-filter" onclick="clearF()" hidden>清除筛选</button>
 <button class="ghost" onclick="go(1)">刷新索引</button>
</div>

<section id="wordcloud" aria-labelledby="wc-title" hidden>
 <div class="wc-head"><div><div class="wc-kicker">对话里的高频表达</div><h2 id="wc-title">我的对话词云</h2></div>
  <div class="wc-controls"><button id="wc-usage" type="button" class="ghost" onclick="wcUsage()" hidden>同范围用量</button><button type="button" class="ghost" onclick="closeWordcloud()">返回会话</button></div></div>
 <div class="wc-controls">
  <label>统计谁 <select id="wc-role" onchange="wcLoad()"><option value="user">我提问</option><option value="assistant">Agent 回答</option><option value="both">双方对话</option></select></label>
  <label>Agent <select id="wc-source" multiple size="1" onchange="wcSourceChanged()" title="可多选；按住 Ctrl 多选。留空表示全部 Agent"><option value="">全部 Agent</option></select></label>
  <label>语言 <select id="wc-lang" onchange="wcLoad()" title="默认只统计中文词与技术名词；选全部语言会连英文一起统计，可能混入系统注入词"><option value="zh">中文优先</option><option value="all">全部语言</option></select></label>
  <label>时间 <select id="wc-range" onchange="wcPreset(this.value)"><option value="today">今天</option><option value="yesterday">昨天</option><option value="month" selected>这个月</option><option value="year">这一年</option><option value="all">全部时间</option><option value="custom">自定义</option></select></label>
  <label>从 <input type="date" id="wc-from" aria-label="词云开始日期" onchange="wcCustom()"></label>
  <label>至 <input type="date" id="wc-to" aria-label="词云结束日期" onchange="wcCustom()"></label>
  <button class="ghost" type="button" onclick="wcLoad()">重新统计</button>
 </div>
 <div class="wc-controls"><div class="wc-modes" role="group" aria-label="词云统计维度">
  <button type="button" data-wc-mode="words" aria-pressed="true" onclick="wcMode('words')">高频词</button>
  <button type="button" data-wc-mode="phrases" aria-pressed="false" onclick="wcMode('phrases')">常用短句</button>
  <button type="button" data-wc-mode="topics" aria-pressed="false" onclick="wcMode('topics')">问题线索 · 规则分类</button>
 </div></div>
 <div class="wc-kicker" id="wc-scope"></div>
 <div class="wc-stats" id="wc-stats"></div>
 <div id="wc-warning" class="wc-warning" role="status" aria-live="polite"></div>
 <div class="wc-grid" id="wc-result"><section class="wc-panel"><h3 id="wc-cloud-title">点一个词，看看在哪些对话里说过</h3><div id="wc-cloud" class="wc-cloud"></div></section>
  <section class="wc-panel"><h3 id="wc-ranking-title">高频词排行</h3><ol id="wc-list" class="wc-list"></ol></section></div>
 <details class="wc-notes"><summary>统计口径与覆盖范围</summary><ul id="wc-notes"></ul></details>
 <section id="wc-evidence" class="wc-panel wc-evidence" hidden aria-live="polite"></section>
</section>
<div id="out"></div>
</div>
<div id="mask" onclick="closeD()"></div><div id="drawer" role="dialog" aria-modal="true" aria-labelledby="detail-title" inert></div>
<aside id="jump-status" role="status" aria-live="polite" hidden>
 <span id="jump-message"></span>
 <button class="ghost" type="button" onclick="$('jump-status').hidden=true">关闭</button>
</aside>
<div class="toast" id="toast"></div>
<script>
const $=id=>document.getElementById(id);
const searchBody=$('search-body'),searchToggle=$('search-toggle'),pinToggle=$('pin-toggle');
const searchFolds=[...searchBody.querySelectorAll('.fold')];
let searchScrollDistance=0,searchScrollSettling=false,searchCollapsed=false,searchAutoCollapsed=false;
let searchPinned=localStorage.getItem('agentfind.searchPinned')==='1';
const searchScrollPositions=new WeakMap();
function setSearchCollapsed(collapsed){
 if(searchCollapsed===collapsed)return;
 searchScrollSettling=true;
 searchCollapsed=collapsed;
 const focused=document.activeElement;
 if(collapsed && focused?.closest?.('#search-body .fold'))searchToggle.focus({preventScroll:true});
 searchFolds.forEach(node=>{node.hidden=collapsed;});
 searchToggle.setAttribute('aria-expanded',String(!collapsed));
 searchToggle.textContent=collapsed?'筛选 ▾':'筛选 ▴';
 searchScrollDistance=0;
 if(!collapsed)searchAutoCollapsed=false;
 // Folding changes document height. Ignore the resulting scroll anchoring events.
 requestAnimationFrame(()=>requestAnimationFrame(()=>{
  searchScrollPositions.set(document,window.scrollY);
  searchScrollSettling=false;
 }));
}
searchToggle.onclick=()=>{searchAutoCollapsed=false;setSearchCollapsed(!searchCollapsed);};
function renderPin(){
 pinToggle.classList.toggle('on',searchPinned);
 pinToggle.setAttribute('aria-pressed',String(searchPinned));
 pinToggle.textContent=searchPinned?'已固定':'固定展开';
}
pinToggle.onclick=()=>{
 searchPinned=!searchPinned;
 localStorage.setItem('agentfind.searchPinned',searchPinned?'1':'0');
 renderPin();
 if(searchPinned)setSearchCollapsed(false);
 toast(searchPinned?'已固定：向下滚动时筛选条件一直显示':'已取消固定：向下滚动会收起筛选条件');
};
renderPin();setSearchCollapsed(!searchPinned);
$('advanced-toggle').onclick=()=>{
 const panel=$('advanced-filters'),button=$('advanced-toggle');
 panel.hidden=!panel.hidden;
 button.setAttribute('aria-expanded',String(!panel.hidden));
 button.textContent='多选 Agent '+(panel.hidden?'▾':'▴');
};
document.addEventListener('scroll',event=>{
 const target=event.target;
 if(target!==document && !target.classList?.contains('twrap'))return;
 const position=target===document?window.scrollY:target.scrollTop;
 const previous=searchScrollPositions.get(target)||0;
 searchScrollPositions.set(target,position);
 if(searchPinned || searchScrollSettling)return;
 if(searchCollapsed){
  // 滚回页面初始位置时，把滚动自动收起的筛选区还回来；手动收起的不强行展开。
  if(searchAutoCollapsed && position<=0 && previous>0)setSearchCollapsed(false);
  return;
 }
 const delta=position-previous;
 searchScrollDistance=delta>0?searchScrollDistance+delta:0;
 if(searchScrollDistance>=80){setSearchCollapsed(true);searchAutoCollapsed=true;}
},{capture:true,passive:true});
const esc=s=>String(s==null?'':s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;')
 .replace(/"/g,'&quot;');
let sel=new Set(), MSGS=[], META=null, SLBL='', WC_BAR_HIDDEN=false;
function EX(){return (META&&META.examples&&META.examples.length)?META.examples:['报错','总结','README']}
function unc(){const m=META||{},u=(m.uncovered||[]).join(' / '),k=(m.unrecognized||[]).join(' / '),n=(m.no_chat||[]).join(' / ');
 let s=u?`注意：暂时读不到 <em>${esc(u)}</em> 里的记录，所以「没查到」不等于「没聊过」。`:'';
 if(k)s+=`<br>另外自动发现了 <em>${esc(k)}</em>：像是 Agent 的数据目录，但还没有对应解析器（把这句话发给任意 AI 让它加即可）。`;
 if(n)s+=`<br><em>${esc(n)}</em> 已确认是浏览器配置 / 控制台数据，没有可检索的对话，已忽略。`;
 return s}
function home(){$('q').value='';clearF()}
function ex(q){$('q').value=q;go()}
function clearF(){sel.clear();syncSource();if(ALL)projFill();[...document.querySelectorAll('.chip.on')].forEach(c=>c.classList.remove('on'));
 $('from').value='';$('to').value='';$('proj').value='';$('project-query').value='';$('noauto').classList.remove('on');
 const q=$('q').value.trim();q?go():filt()}
function toast(t){const x=$('toast');x.textContent=t;x.classList.add('on');
 setTimeout(()=>x.classList.remove('on'),t.length>36?4200:1700)}
async function j(u){const r=await fetch(u);if(!r.ok)throw new Error(r.status);return r.json()}
// 按会话能力显示入口。命令行恢复只作为桌面客户端的可选操作。
const LVL={chat:['跳回对话','发送当前会话链接到对应的桌面客户端'],
 locate:['定位会话','优先使用原窗口，未运行时自动启动。仅在侧栏找到唯一匹配并核对后报告成功'],
 focus:['打开应用','切回原窗口或启动应用，不切换会话'],
 terminal:['命令行恢复','在新的终端窗口中恢复会话'],
 app:['打开应用','此记录仅支持打开应用'],
 file:['定位文件','在资源管理器中选中原始记录']};
async function jpost(u,body){
 const r=await fetch(u,{method:'POST',headers:{'Content-Type':'application/json',
  'X-Requested-With':'agentfind'},body:JSON.stringify(body)});
 if(!r.ok)throw new Error(r.status);return r.json()}
let jumpSequence=0;
async function requestBoardFocus(){
 if(window.parent===window||typeof MessageChannel==='undefined')return;
 const channel=new MessageChannel();
 try{
  await new Promise(resolve=>{
   const timeout=setTimeout(resolve,600);
   channel.port1.onmessage=()=>{clearTimeout(timeout);resolve()};
   window.parent.postMessage({type:'agentfind-focus'},'*',[channel.port2]);
  });
 }finally{channel.port1.close()}
}
async function jump(b){
 const t=b.dataset.sid, lv=b.dataset.lv||'file', seq=++jumpSequence;
 const before=b.textContent, panel=$('jump-status');
 panel.hidden=true;
 b.disabled=true;
 if(lv==='locate')b.textContent='定位中…';
 function report(message){
  if(seq!==jumpSequence)return;
  const item=ALL?.find(x=>x.sid===t);
  $('jump-message').textContent=(item?item.label+' · '+sessionTitle(item).slice(0,42)+'。':'')+message;
  panel.hidden=false;
 }
 try{
  if(['chat','locate','focus','app'].includes(lv))await requestBoardFocus();
  if(seq!==jumpSequence)return;
  const r=await jpost('/api/open',{sid:t,level:lv,start:lv==='trae-ide'});
  if(seq!==jumpSequence)return;
  if(r.error||r.unverified||['focus','app'].includes(lv)){
   report(r.error||r.text||'未能核对目标会话');return
  }
  toast(r.text)
 }catch(e){report('会话服务未返回结果，无法确认是否切换成功')}
 finally{if(lv==='locate')b.textContent=before;setTimeout(()=>{b.disabled=false},1200)}
}
function fmt(ts){if(!ts)return '时间未知';const d=new Date(ts*1000),p=n=>String(n).padStart(2,'0');
 return `${d.getFullYear()}-${p(d.getMonth()+1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`}
function tgl(el){const s=el.dataset.s;
 if(sel.has(s)){sel.delete(s);el.classList.remove('on')}else{sel.add(s);el.classList.add('on')}
 syncSource();projFill();apply()}
/* ---- 客户端筛选：会话元数据一次拉到浏览器，点标签 / 选项目 / 改日期都不再走网络 ---- */
let searched=false,ALL=null,VIEW='card',SJ='t',SUP=false,LAST=[],REQ=0;
let GROUP='project',ORDER='desc';
const GROUP_PAGE_SIZE=20;
const tkey=x=>x.ended||x.started||0;
const sval=x=>SJ==='n'?x.n_msg:SJ==='p'?(x.project_name||''):SJ==='l'?x.label:tkey(x);
async function loadIdx(){const d=await j('/api/sessions');ALL=d.sessions||[];projFill()}
function projFill(){
 const s=$('proj');if(!s||!ALL)return;
 const c=Object.create(null);
 for(const x of ALL)if(!sel.size||sel.has(x.source))c[x.project_name]=(c[x.project_name]||0)+1;
 const top=Object.keys(c).filter(k=>k).sort((a,b)=>c[b]-c[a]).slice(0,120);
 const cur=s.value;
 s.innerHTML='<option value="">全部项目</option>'
  +top.map(k=>`<option value="${esc(k)}">${esc(k.slice(0,26))} (${c[k]})</option>`).join('');
 if(top.includes(cur))s.value=cur;
}
function picked(){
 let a=ALL.filter(x=>!sel.size||sel.has(x.source));
 const f=$('from').value,g=$('to').value,p=$('proj').value;
 if(f)a=a.filter(x=>(x.day||'')>=f);
 if(g)a=a.filter(x=>(x.day||'')<=g);
 if(p)a=a.filter(x=>x.project_name===p);
 const projectQuery=$('project-query').value.trim().toLocaleLowerCase().replace(/\\/g,'/');
 if(projectQuery)a=a.filter(x=>(x.project||'').toLocaleLowerCase().replace(/\\/g,'/').includes(projectQuery)
  ||(x.project_name||'').toLocaleLowerCase().includes(projectQuery));
 if($('noauto').classList.contains('on'))a=a.filter(x=>!x.auto);
 return a.sort((x,y)=>{const A=sval(x),B=sval(y);
  return SUP?(A>B?1:A<B?-1:0):(A<B?1:A>B?-1:0)});
}
const lbls=()=>[...sel].map(s=>((META.sources||[]).find(x=>x.source===s)||{}).label||s).join('、');
// 框里有词 → 交给服务端全文检索；没词 → 本地筛，可任意多选、毫秒出结果
function apply(){if(WC_OPEN){wcSyncDates();wcLoad();return}if($('q').value.trim())go();else filt()}
function filt(){
 if(WC_OPEN){wcLoad();return}
 ++REQ;
 if(!ALL){loadIdx().then(apply).catch(()=>toast('索引暂时不可用'));return}
 if(!SJ){SJ='t';SUP=ORDER==='asc'}
 searched=false;LAST=picked();
 sessionURL();
 $('status').textContent=`${sel.size?`只看 ${lbls()}`:($('proj').value?`项目 ${$('proj').value}`:'全部')}`
  +` · ${LAST.length} 场对话`;
 paint();
}
function paint(){
 if(WC_OPEN)return;
 $('board-tools').hidden=false;
 if(VIEW==='timeline')VIEW='card';
 for(const mode of ['agent','project']){
  const button=$('group-'+mode);
  button.classList.toggle('active',GROUP===mode);
  button.setAttribute('aria-pressed',String(GROUP===mode));
 }
 $('timeline').setAttribute('aria-pressed','false');
 $('vbtn').textContent=VIEW==='card'?'表格':'看板';
 $('clear-filter').hidden=!(sel.size||['from','to','proj','project-query'].some(id=>$(id).value)||$('noauto').classList.contains('on'));
 if(!LAST.length){
  $('out').innerHTML=searched?guideQ($('q').value.trim()):guide0();
  return;
 }
 const groups=groupSessions(LAST);
 if(VIEW==='table')renderTable(groups);
 else renderBoard(groups);
}
function guide0(){return `<div class="guide"><h3>这个筛选条件下没有记录</h3>
 <ol><li>再点一下产品标签取消选中，或点「去掉全部筛选」。</li><li>放宽日期：清空两边的日期框。</li>
  <li>「隐藏自动任务」开着时，产品自己跑的会话不会显示。</li></ol>
 <div class="row" style="margin-top:13px"><button onclick="clearF()">去掉全部筛选</button>
  <button class="ghost" onclick="home()">回首页</button></div></div>`}
function setsort(k){if(SJ===k)SUP=!SUP;else{SJ=k;SUP=(k==='p'||k==='l')}
 if(k==='t')ORDER=SUP?'asc':'desc';
 if(searched){LAST.sort((x,y)=>{const a=sval(x),b=sval(y);return (SUP?1:-1)*(a>b?1:a<b?-1:0)});paint()}
 else if(ALL){LAST=picked();paint()}}
function flip(){if(WC_OPEN){closeWordcloud();return}if(VIEW==='timeline'){VIEW='card';apply();return}VIEW=VIEW==='card'?'table':'card';
 paint()}
function tableRow(x){
 const action=LVL[x.open_level]||LVL.file;
 return `<tr><td class="num">${fmt(tkey(x)).slice(0,10)}</td>`
   +`<td><strong class="agent-badge" data-tone="${tone(x.source)}">${esc(x.label)}</strong>${x.auto?'<span class="au">自动</span>':''}</td><td class="num">${x.n_msg}</td>`
   +`<td class="ell" title="${esc(x.project||x.project_name||'')}">${esc(x.project_name||'')}</td>`
   +`<td class="ell"><span class="lnk" data-sid="${esc(x.sid)}" onclick="openS(this.dataset.sid)">${esc(sessionTitle(x))}</span></td>`
   +`<td><button class="go" data-sid="${esc(x.sid)}" data-lv="${x.open_level||'file'}" `
   +`title="${action[1]}" onclick="jump(this)">${action[0]}</button></td></tr>`;
}
function renderTable(groups){
 const wrap=node('div','twrap'),table=node('table','tbl');
 table.setAttribute('aria-label',GROUP==='agent'?'按 Agent 分组的会话表格':'按项目分组的会话表格');
 const th=(key,label)=>`<th scope="col" class="${SJ===key?'on':''}" onclick="setsort('${key}')" `
  +`title="点一下按这列排序，再点反向">${label}<i>${SJ===key?(SUP?'▲':'▼'):''}</i></th>`;
 table.createTHead().insertRow().innerHTML=th('t','时间')+th('l','产品')+th('n','消息数')+th('p','项目')
  +'<th scope="col">标题（点开看原文）</th><th scope="col">操作</th>';
 for(const {title,path,items} of groups){
  const body=table.createTBody(),heading=node('th','table-group');
  heading.scope='rowgroup';
  heading.colSpan=6;
  heading.append(node('strong','',title),node('span','',items.length+' 场'));
  if(path && path!==title)heading.append(node('small','',path));
  body.insertRow().append(heading);
  let shown=0;
  function appendPage(){
   const page=items.slice(shown,shown+GROUP_PAGE_SIZE);
   body.insertAdjacentHTML('beforeend',page.map(tableRow).join(''));
   shown+=page.length;
   if(shown===items.length)return;
   const row=body.insertRow(),cell=row.insertCell();
   cell.colSpan=6;
   const more=node('button','ghost table-more','显示更多（余 '+(items.length-shown)+' 场）');
   more.onclick=()=>{row.remove();appendPage()};
   cell.append(more);
  }
  appendPage();
 }
 wrap.append(table);
 $('out').replaceChildren(wrap);
}
async function go(fresh){
 if(WC_OPEN){
  if(fresh){$('wc-warning').textContent='正在刷新会话索引…';try{await j('/api/search?fresh=1&limit=1');await loadIdx();await meta()}catch(e){$('wc-warning').textContent='索引刷新失败，请重新连接。';return}}
  await wcLoad();return;
 }
 const q=$('q').value.trim();
 if(!q){
  if(fresh){const request=++REQ;$('status').textContent='正在扫描新记录…';
   try{await j('/api/search?fresh=1&limit=1');await loadIdx();await meta()}catch(e){if(request===REQ)$('status').textContent='刷新失败，请检查 AgentFind 服务。';return}
   if(request!==REQ)return;
  }
  filt();return
 }
 const me=++REQ;
 sessionURL(q);
 $('status').textContent=fresh?'重建索引中，稍等…':'检索中…';
 const p=new URLSearchParams({q,sort:$('sort').value,fresh:fresh?'1':'0'});
 if(sel.size)p.set('sources',[...sel].join(','));
 if($('from').value)p.set('from',$('from').value);
 if($('to').value)p.set('to',$('to').value);
 if($('proj').value)p.set('project',$('proj').value);
 if($('project-query').value.trim())p.set('project_query',$('project-query').value.trim());
 if($('noauto').classList.contains('on'))p.set('auto','0');
 let r;try{r=await j('/api/search?'+p)}catch(e){$('status').textContent='检索失败：服务可能已被关闭，重新双击桌面图标即可';return}
 if(me!==REQ)return;              // 连点之后旧请求才回来，别让它盖掉新结果
 if(r.error){$('status').textContent='出错了：'+r.error;return}
 searched=true;LAST=r.results;
 SJ=p.get('sort')==='relevance'?'':'t';
 SUP=p.get('sort')==='time_asc';
 $('status').textContent=`找到 ${r.results.length} 场对话${r.scanned?' · 已扫描过新记录':''}`;
 paint();
}
function syncSource(){
 const picker=$('source');picker.replaceChildren(new Option('全部 Agent',''));
 for(const src of META?.sources||[])picker.add(new Option(src.label+' ('+src.n+')',src.source));
 for(const id of sel)if(![...picker.options].some(o=>o.value===id))picker.add(new Option(id+' (0)',id));
 if(sel.size>1){picker.add(new Option('已选 '+sel.size+' 个 Agent','__multi'));picker.value='__multi'}
 else picker.value=sel.size?[...sel][0]:'';
 $('q').placeholder=sel.size?'搜索所选 Agent 的会话':'搜索标题、正文或文件名';
}
$('source').onchange=()=>{
 const value=$('source').value;if(value==='__multi')return;
 sel.clear();if(value)sel.add(value);
 $('chips').innerHTML=chipHtml(META.sources);syncSource();projFill();apply();
};
function sessionURL(q){
 const params=new URLSearchParams();if(embedded){params.set('embed','cockpit');params.set('theme',document.documentElement.dataset.theme)}if(q)params.set('q',q);
 if($('project-query').value.trim())params.set('project_query',$('project-query').value.trim());
 for(const id of ['from','to','proj'])if($(id).value)params.set(id,$(id).value);
 if(WC_OPEN){params.set('view','wordcloud');params.set('wc_role',$('wc-role').value);params.set('wc_mode',WC_MODE);params.set('wc_range',$('wc-range').value);params.set('wc_lang',$('wc-lang').value);params.set('bar','hidden')}
 for(const id of sel)params.append('source',id);
 history.replaceState(null,'',location.pathname+(params.size?'?'+params:''));
}
function node(tag,cls,text){
 const n=document.createElement(tag);if(cls)n.className=cls;if(text!=null)n.textContent=text;return n;
}
/* ---- Local dialogue vocabulary; no CDN, external service or raw-record writes ---- */
let WC_OPEN=false,WC_MODE='words',WC_REQ=0,WC_PARAMS=null;
const wcDay=d=>`${d.getFullYear()}-${String(d.getMonth()+1).padStart(2,'0')}-${String(d.getDate()).padStart(2,'0')}`;
function wcBounds(range,now=new Date()){
 const end=new Date(now.getFullYear(),now.getMonth(),now.getDate()),start=new Date(end);
 if(range==='all')return {from:'',to:''};
 if(range==='yesterday'){start.setDate(start.getDate()-1);return {from:wcDay(start),to:wcDay(start)}}
 if(range==='month')start.setDate(1);
 if(range==='year'){start.setMonth(0,1)}
 return {from:wcDay(start),to:wcDay(end)};
}
function wcSyncDates(){
 $('wc-from').value=$('from').value;$('wc-to').value=$('to').value;
 const current=wcBounds($('wc-range').value);
 if(current.from!==$('from').value||current.to!==$('to').value)$('wc-range').value='custom';
}
function wcPreset(range,load=true){
 if(range!=='custom'){
  const bounds=wcBounds(range);$('wc-from').value=bounds.from;$('wc-to').value=bounds.to;
  $('from').value=bounds.from;$('to').value=bounds.to;
 }
 if(load)wcLoad();
}
function wcCustom(){
 $('wc-range').value='custom';$('from').value=$('wc-from').value;$('to').value=$('wc-to').value;wcLoad();
}
function openWordcloud(){
 if(WC_OPEN){closeWordcloud();return}
 $('wc-usage').hidden=!embedded;
 ++REQ;WC_OPEN=true;$('wordcloud').hidden=false;$('out').hidden=true;$('board-tools').hidden=true;
 $('wordcloud-toggle').setAttribute('aria-pressed','true');
 // 词云自带全部筛选控件，搜索栏整体收起，只留一个恢复按钮。
 WC_BAR_HIDDEN=true;$('search-panel').hidden=true;$('bar-restore').hidden=false;
 wcFillSources();
 if($('from').value||$('to').value){$('wc-range').value='custom';wcSyncDates()}else wcPreset($('wc-range').value,false);
 wcLoad();
}
function closeWordcloud(reload=true){
 WC_OPEN=false;++WC_REQ;++REQ;$('wordcloud').hidden=true;$('out').hidden=false;
 $('wordcloud-toggle').setAttribute('aria-pressed','false');
 if(WC_BAR_HIDDEN){WC_BAR_HIDDEN=false;$('search-panel').hidden=false;$('bar-restore').hidden=true}
 if(reload)apply();else $('board-tools').hidden=false;
}
function restoreBar(){
 // 从词云恢复搜索栏：直接退出词云回到看板，而不是只把搜索栏叠在词云上。
 if(WC_OPEN)closeWordcloud();
}
function wcUsage(){
 if(!embedded)return;
 // 一个 Agent 在索引里可能对应多个来源（ChatGPT = codex-desktop + codex）。
 // 回程必须带全部 app id，否则用量页匹配不上就退化成「全部 Agent」，往返一次范围就变了。
 const sources=[...sel],registry=META?.registry_sources||{},apps=[];
 for(const source of sources){
  for(const [app,key] of Object.entries(registry)) if(key===source&&!apps.includes(app))apps.push(app);
  if(!apps.length&&registry[source]&&!apps.includes(source))apps.push(source);
 }
 parent.postMessage({type:'cockpit-wordcloud-usage',from:$('wc-from').value,to:$('wc-to').value,app:apps.length===1?apps[0]:'',apps,sourceCount:sources.length},'*');
}
// 词云内置的 Agent 多选：与看板共享同一份来源选择，筛选词云不必展开搜索栏。
function wcFillSources(){
 const picker=$('wc-source');if(!picker)return;
 const chosen=new Set(sel),current=[...picker.selectedOptions].map(o=>o.value).filter(Boolean);
 picker.replaceChildren(new Option('全部 Agent',''));
 for(const src of META?.sources||[])picker.add(new Option(src.label+' ('+src.n+')',src.source));
 for(const id of chosen)if(![...picker.options].some(o=>o.value===id))picker.add(new Option(id+' (0)',id));
 // 保留用户刚才的选择；没有选择时回落到看板当前选择。
 const target=current.length?current.filter(id=>[...picker.options].some(o=>o.value===id)):[...chosen];
 for(const option of picker.options)option.selected=target.includes(option.value);
 if(!target.length)picker.options[0].selected=true;
}
function wcSourceChanged(){
 const picker=$('wc-source'),picked=[...picker.selectedOptions].map(o=>o.value).filter(Boolean);
 sel.clear();
 for(const id of picked)sel.add(id);
 if(!picked.length){picker.options[0].selected=true}
 syncSource();wcLoad();
}
function wcMode(mode){
 WC_MODE=mode;
 document.querySelectorAll('[data-wc-mode]').forEach(button=>button.setAttribute('aria-pressed',String(button.dataset.wcMode===mode)));
 wcLoad();
}
function wcParams(){
 const p=new URLSearchParams({mode:WC_MODE,role:$('wc-role').value,lang:$('wc-lang').value});
 for(const [key,id] of [['from','wc-from'],['to','wc-to'],['project','proj'],['project_query','project-query'],['q','q']]){
  const value=$(id).value.trim();if(value)p.set(key,value);
 }
 if(sel.size)p.set('sources',[...sel].join(','));
 if($('noauto').classList.contains('on'))p.set('auto','0');
 return p;
}
async function wcLoad(){
 if(!WC_OPEN)return;
 const me=++WC_REQ,p=wcParams(),role=$('wc-role').value;
 sessionURL($('q').value.trim());
 $('wc-title').textContent=role==='user'?'我的对话词云':role==='assistant'?'Agent 回答词云':'双方对话词云';
 $('wc-evidence').hidden=true;$('wc-result').classList.add('wc-busy');WC_PARAMS=null;
 $('wc-stats').replaceChildren();$('wc-cloud').replaceChildren();$('wc-list').replaceChildren();
 if(p.get('from')&&p.get('to')&&p.get('from')>p.get('to')){
  $('wc-warning').textContent='开始日期不能晚于结束日期。';$('wc-result').classList.remove('wc-busy');return;
 }
 $('wc-warning').textContent='正在本机统计…';$('status').textContent='对话词云 · 本地计算，不上传对话';
 $('wc-scope').textContent=`${sel.size?lbls():'全部 Agent'} · ${p.get('project')||p.get('project_query')||'全部项目'} · ${p.get('from')||'最早记录'} 至 ${p.get('to')||'最新记录'} · 按消息记录日期${p.get('q')?' · 正文包含「'+p.get('q')+'」':''}`;
 try{
  const result=await j('/api/wordcloud?'+p);
  if(me!==WC_REQ||!WC_OPEN)return;
  if(result.error)throw new Error(result.error);
  WC_PARAMS=p;
  const summary=result.summary||{},items=result.items||[];
  for(const [value,label] of [[summary.messages||0,'条有效文本块'],[summary.sessions||0,'场涉及对话'],[summary.characters||0,'字清洗后正文']]){
   const cell=node('div','wc-stat');cell.append(node('strong','',Number(value).toLocaleString()),node('span','',label));$('wc-stats').append(cell);
  }
  $('wc-warning').textContent=summary.truncation_reasons?.includes('busy')?'另一项词云统计正在进行，请稍后重新统计。':summary.truncated?'本次只统计了部分近期记录；请缩小日期范围，并在下方查看截断原因。':!items.length?(WC_MODE==='phrases'?'这个范围内没有重复出现的短句。':'这个范围内暂无可统计内容，试试放宽时间或切换 Agent。'):'';
  const notes=[...(result.notes||[]),'以 AgentFind 已收录文本块为单位，不等于发送轮数；单条索引最长 20,000 字符，未接入来源不在统计中。','日期采用各来源记录的消息时间；有些来源仅有会话级时间，不能保证精确到发送时刻。',WC_MODE==='words'?'中文采用本地轻量词典分词，英文技术名按统一形式统计；不是完整语言学分词。':WC_MODE==='phrases'?'常用短句表示重复表达候选，不等于已经判定是你的口癖。':'主题为关键词规则归类，可交叉命中；不是大模型语义分析。'];
  if(summary.unknown_time)notes.push(`所选角色与来源中有 ${summary.unknown_time} 条时间未知文本；有日期范围时不计入。`);
  $('wc-notes').replaceChildren(...[...new Set(notes)].map(text=>node('li','',text)));
  $('wc-ranking-title').textContent=WC_MODE==='words'?'高频词 · 出现次数':WC_MODE==='phrases'?'重复短句 · 出现次数':'问题线索 · 命中文本数';
  const maximum=Math.max(1,...items.map(item=>item.count));
  for(const [index,item] of items.entries()){
   const row=node('li'),button=node('button','wc-rank');button.type='button';button.style.setProperty('--ratio',Math.max(.01,item.count/maximum));
   button.title=`${item.count} 次 · ${item.messages} 条文本 · ${item.sessions} 场对话`;
   button.append(node('em','',String(index+1).padStart(2,'0')),node('b','',item.text),node('small','',item.count+' 次'));
   button.onclick=()=>wcEvidence(item);row.append(button);$('wc-list').append(row);
  }
  wcDraw(items.slice(0,60));
 }catch(error){if(me===WC_REQ){$('wc-warning').textContent='统计失败：'+error.message;$('wc-cloud').textContent='请重新连接会话看板后再试。'}}
 finally{if(me===WC_REQ)$('wc-result').classList.remove('wc-busy')}
}
function wcDraw(items){
 const box=$('wc-cloud');box.replaceChildren();if(!items.length)return;
 const ns='http://www.w3.org/2000/svg',svg=document.createElementNS(ns,'svg');
 svg.setAttribute('viewBox','0 0 760 350');svg.setAttribute('role','group');svg.setAttribute('aria-label','对话词云，词语越大表示出现越多，可点击查看原文');
 const canvas=document.createElement('canvas'),context=canvas.getContext('2d'),placed=[];
 const maximum=Math.max(1,...items.map(item=>item.count)),minimum=Math.min(...items.map(item=>item.count));
 for(const [index,item] of items.entries()){
  const weight=maximum===minimum ? 0.45 : (Math.sqrt(item.count)-Math.sqrt(minimum))/(Math.sqrt(maximum)-Math.sqrt(minimum));
  const size=Math.min(53,16+weight*37,650/Math.max(1,item.text.length));
  context.font=`600 ${size}px "Microsoft YaHei UI", "Segoe UI", sans-serif`;
  const width=Math.min(710,context.measureText(item.text).width+12),height=size*1.3;
  let spot=null;
  for(let step=0;step<1800;step++){
   const angle=step*.23+index*.8,radius=step*.19,x=380+Math.cos(angle)*radius*1.8,y=175+Math.sin(angle)*radius;
   const rect={x:x-width/2,y:y-height/2,w:width,h:height};
   if(rect.x<8||rect.y<8||rect.x+width>752||rect.y+height>342)continue;
   if(placed.every(other=>rect.x+rect.w<other.x||other.x+other.w<rect.x||rect.y+rect.h<other.y||other.y+other.h<rect.y)){spot={x,y,rect};break}
  }
  if(!spot)continue;
  placed.push(spot.rect);
  const text=document.createElementNS(ns,'text');text.setAttribute('x',spot.x);text.setAttribute('y',spot.y);
  text.setAttribute('text-anchor','middle');text.setAttribute('dominant-baseline','central');text.setAttribute('font-size',size);text.setAttribute('font-weight','600');
  text.setAttribute('fill',`var(--wc-tone-${index%5+1})`);text.setAttribute('role','button');text.setAttribute('tabindex','0');text.setAttribute('aria-label',`${item.text}，${item.count} 次，查看原文`);
  text.textContent=item.text;const title=document.createElementNS(ns,'title');title.textContent=`${item.text} · ${item.count} 次 · ${item.sessions} 场对话`;text.append(title);
  text.onclick=()=>wcEvidence(item);text.onkeydown=event=>{if(event.key==='Enter'||event.key===' '){event.preventDefault();wcEvidence(item)}};svg.append(text);
 }
 box.append(svg);
}
async function wcEvidence(item){
 if(!WC_PARAMS)return;
 const me=++WC_REQ,p=new URLSearchParams(WC_PARAMS);p.set('term',item.text);
 const panel=$('wc-evidence');panel.hidden=false;panel.replaceChildren(node('h3','',`「${item.text}」出现在哪些对话里`),node('p','wc-kicker','正在读取同一统计范围内的原文…'));
 try{
  const result=await j('/api/wordcloud?'+p);if(me!==WC_REQ||!WC_OPEN)return;if(result.error)throw new Error(result.error);
  panel.replaceChildren(node('h3','',`「${item.text}」的原文依据`));
  const matches=result.matches||[];
  panel.append(node('p','wc-kicker',`展示 ${matches.length} 条${result.has_more?' · 还有更多命中，缩小时间范围可继续查看':''}${result.summary?.truncated?' · 本次扫描已达上限':''}；与当前角色、日期和清洗规则一致。`));
  for(const match of matches){
   const article=node('article'),button=node('button','ghost',match.title||'未命名会话');button.onclick=()=>openS(match.sid,match.seq);
   article.append(button,node('div','session-meta',`${match.label||match.source} · ${match.day||'时间未知'} · ${ROLE_CN(match.role)}`),node('p','',match.text));panel.append(article);
  }
  if(!matches.length)panel.append(node('p','wc-kicker','未找到原文，索引可能刚被更新，请重新统计。'));
 }catch(error){if(me===WC_REQ)panel.replaceChildren(node('p','wc-warning','原文读取失败：'+error.message))}
}
function groupBy(value){
 if(value!==GROUP){GROUP=value;paint()}
}
function groupSessions(rows){
 const groups=new Map();
 for(const x of rows){
  const path=x.project||'';
  let key=GROUP==='agent'?(x.source||x.label||'未知 Agent')
   :(path ? path.replace(/\\/g,'/').replace(/\/$/,'') : (x.project_name||''));
  if(GROUP==='project' && (/^[a-z]:\//i.test(key)||key.startsWith('//')))key=key.toLowerCase();
  if(!groups.has(key)){
   const title=GROUP==='agent'?(x.label||'未知 Agent'):(x.project_name||path||'未记录项目');
   groups.set(key,{title,path:GROUP==='project'?path:'',items:[]});
  }
  groups.get(key).items.push(x);
 }
 return [...groups.values()];
}
// 只整理阅读副本。对应序号始终指向未改动的索引消息。
const palettes={'.workbuddy':'lemon','.workbuddy-ai':'lilac',codex:'mint',zcode:'sky',
 '.qoder-cn':'peach','.qoder':'sky','.qwenworkcn':'mint','.claude':'peach','trae-cn':'lilac'};
const tone=source=>palettes[source]||'lemon';
function cleanText(value){
 return String(value??'')
  .replace(/<image_local_path>[\s\S]*?<\/image_local_path>/gi,' ')
  .replace(/@image#\d+:[^\r\n]*?\.(?:png|jpe?g|gif|webp|bmp|avif|heic)(?=$|[\s，。！？、；：）)])/gi,' ')
  .replace(/<image\s+[^>]*\bpath="[^"]*"[^>]*>[\s\S]*?<\/image>/gi,' ')
  .replace(/^\s*# Files mentioned by the user:[\s\S]*?^##? My request:\s*/im,'')
  .replace(/^[ \t]*Image attachment: true[ \t]*$/gmi,'')
  .trim();
}
function plainText(value){
 return cleanText(value).replace(/\*\*([^*\n]+)\*\*|`([^`\n]+)`/g,(_,a,b)=>a||b)
  .replace(/\s+/g,' ').trim();
}
const sessionTitle=x=>plainText(x.title)||'图片或附件会话';
function badge(x){
 const el=node('strong','agent-badge',x.label||x.source||'Agent');
 el.dataset.tone=tone(x.source);return el;
}
async function copySearchTitle(x){
 if(!['focus','locate'].includes(x.open_level))return cp(sessionTitle(x));
 try{
  const r=await jpost('/api/open',{sid:x.sid,level:'hint'});
  if(r.hint)return cp(r.hint);
 }catch(_){}
 toast('暂时无法读取客户端会话标题');
}
function jumpButton(x){
 const [text,hint]=LVL[x.open_level]||LVL.file;
 const b=node('button','ghost jump',text+' ↗');
 b.title=hint;b.dataset.sid=x.sid;b.dataset.lv=x.open_level;b.onclick=()=>jump(b);return b;
}
function noteCard(x,showProject){
 const card=node('article','board-card'),head=node('div','note-head'),foot=node('div','session-actions');
 card.dataset.tone=tone(x.source);
 const date=fmt(tkey(x)),sameYear=date.startsWith(new Date().getFullYear()+'-');
 const time=node('time','',sameYear?date.slice(5):date.slice(0,10));
 time.title=date;head.append(badge(x),time);
 const title=node('button','session-name',sessionTitle(x));
 const snippet=x.snippets?.find(s=>['user','assistant'].includes(s.role))||x.snippets?.[0];
 title.title=title.textContent;
 title.onclick=()=>openS(x.sid,snippet?.seq);
 card.append(head,title);
 if(snippet){
  const excerpt=node('button','excerpt');
  // 仅还原服务生成的加粗片段，历史对话中的标签一律当作文字。
  for(const [i,part] of String(snippet.html).split(/<\/?b>/g).entries()){
   const text=part.replace(/&lt;/g,'<').replace(/&gt;/g,'>').replace(/&amp;/g,'&');
   const body=plainText(text);
   if(body){
    const padded=(/^\s/.test(text)?' ':'')+body+(/\s$/.test(text)?' ':'');
    excerpt.append(i%2?node('mark','',padded):document.createTextNode(padded));
   }
  }
  excerpt.title='查看命中原文 · '+excerpt.textContent;
  excerpt.onclick=title.onclick;
  if(excerpt.textContent)card.append(excerpt);
 }
 const info=node('div','session-meta');
 if(showProject){
  const project=node('span','project',x.project_name||'未记录项目');
  project.title=x.project||project.textContent;info.append(project);
 }
 info.append(node('span','',[(x.auto?'自动':'') ,x.n_msg+' 条',x.hits?x.hits+' 次命中':''].filter(Boolean).join(' · ')));
 const read=node('button','ghost','看对话');
 read.onclick=()=>openS(x.sid);
 foot.append(info,read);
 if(x.open_level==='focus'&&x.title){
  const copy=node('button','ghost','复制标题');
  copy.title='复制标题，方便在客户端内搜索';copy.onclick=()=>copySearchTitle(x);foot.append(copy);
 }
 foot.append(jumpButton(x));card.append(foot);
 return card;
}
function renderBoard(groups){
 const board=node('div','board');
 board.setAttribute('aria-label',GROUP==='agent'?'按 Agent 分组的会话看板':'按项目分组的会话看板');
 // 保留服务端的相关度及时间顺序。组内再次按时间排序会覆盖搜索排名。
 for(const {title,path,items} of groups){
  const column=node('section','board-column'),heading=node('div','board-heading');
  if(items.length===1&&groups.length>1)column.classList.add('single');
  const label=node('strong','',title);label.title=path||title;
  heading.append(label,node('span','',items.length+' 场'));
  if(path&&path!==title){
   const location=node('small','board-location',path);location.title=path;heading.append(location);
  }
  const list=node('div','board-items');list.setAttribute('aria-label',title+'的会话');
  column.append(heading,list);board.append(column);
  let count=0;
  function appendPage(){
   const end=Math.min(count+GROUP_PAGE_SIZE,items.length);
   for(;count<end;count++)list.append(noteCard(items[count],GROUP==='agent'));
   if(count<items.length){
    const more=node('button','ghost board-more','再看 '+Math.min(GROUP_PAGE_SIZE,items.length-count)+' 场 · 余 '+(items.length-count));
    more.onclick=()=>{more.remove();appendPage()};list.append(more);
   }
  }
  appendPage();
 }
 $('out').replaceChildren(board);
}

function chipHtml(sources){
 return sources.map(s=>`<span class="chip${sel.has(s.source)?' on':''}" data-s="${esc(s.source)}" `
  +`onclick="tgl(this)">${esc(s.label)}<span class="n">${s.n}</span></span>`).join(' ');
}
async function meta(){
 const m=await j('/api/meta'); META=m;
 $('sub').innerHTML=`本机已收录 <b>${m.total}</b> 场对话、<b>${m.messages.toLocaleString()}</b> 条消息`
  +`（${m.sources.length} 个产品 · 跨 ${m.days} 天）· 最近扫描 ${m.last_refresh?fmt(m.last_refresh):'—'}`;
 const sig=m.sources.map(s=>s.source+'='+s.n).join(',');
 if(sig!==(window.CHIP_SIG||'')){
  $('chips').innerHTML=chipHtml(m.sources);
  syncSource();
  if(WC_OPEN)wcFillSources();
  $('coverage').innerHTML=unc();
  window.CHIP_SIG=sig;
 }
 if(!ALL&&!$('q').value&&m.progress)$('status').textContent=m.progress;
}
function guideQ(q){return `<div class="guide"><h3>这场没查到，多半是线索太长</h3>
  <ol><li>词缩短：「季度报告整理」→ 只写「报告」。</li>
   <li>换一类线索：产物文件名（如 答辩稿.docx）、项目名片段、或你记得的一句原话。</li>
   <li>去掉上面的产品 / 项目 / 日期筛选再查一次（筛选还留着时会一直限定范围）。</li></ol>
  <div class="row" style="margin-top:13px"><button onclick="clearF()">去掉筛选，重查「${esc(q)}」</button>
   <button class="ghost" onclick="home()">回首页</button></div>
  <div class="note">${unc()}</div></div>`}
const ROLE_CN=r=>({user:'我',assistant:'Agent',summary:'摘要',tool:'工具调用'}[r]||'系统记录');
const contextStart=/^\s*(?:# AGENTS\.md instructions for |<(?:INSTRUCTIONS|user_instructions|environment_context|turn_context|user_action|system_warning|permissions_input|persisted-file|system-reminder|environment_details|local-command-stdout|task-notification|ide_opened_file)\b)/i;
function readingCopy(m){
 const raw=String(m.text||'');
 if(m.role==='summary')return raw.trim();
 if(!['user','assistant'].includes(m.role))return '';
 if(m.role==='assistant')return raw.trim();
 let text=cleanText(raw);
 if(contextStart.test(text)){
  text=text.replace(/^# AGENTS\.md instructions for [^\n]*\n/i,'')
   .replace(/<(INSTRUCTIONS|user_instructions|environment_context|turn_context|system-reminder|environment_details|ide_opened_file)\b[^>]*>[\s\S]*?<\/\1>/gi,'').trim();
  if(contextStart.test(text))return '';
 }
 return text;
}
function richText(text){
 // 先转义再排版，不加载附件、远程图片或对话中的 HTML。
 return text.split(/(```[\s\S]*?```)/g).map((piece,i)=>{
  if(i%2)return '<pre>'+esc(piece.slice(3,-3).replace(/^[\w+-]*\n/,''))+'</pre>';
  return esc(piece).replace(/^#{1,5} +(.+)$/gm,'<strong>$1</strong>')
   .replace(/`([^`\n]+)`|\*\*([^*\n]+)\*\*/g,(_,code,bold)=>code?'<code>'+code+'</code>':'<strong>'+bold+'</strong>');
 }).join('');
}
let detailRequest=0,returnFocus=null;
async function openS(id,targetSeq=null){
 const req=++detailRequest;
 let d;
 try{d=await j('/api/session?id='+encodeURIComponent(id))}
 catch{if(req===detailRequest)toast('原文载入失败，请重试');return}
 if(req!==detailRequest)return;
 if(d.error){toast(d.error);return}
 const s=d.session,drawer=$('drawer');
 SLBL=s.label||'Agent';MSGS=d.messages.map(m=>({...m,copy:readingCopy(m)}));
 returnFocus=document.activeElement;
 drawer.innerHTML=`<div class="dh">
  <div class="detail-top"><span class="detail-title" id="detail-title"></span>
   <button class="ghost" id="info-toggle" aria-expanded="false" aria-controls="detail-info">信息</button>
   <button class="ghost" onclick="closeD()" id="drawer-close" title="关闭 (Esc)">关闭</button>
  </div>
  <div id="detail-info" hidden>${esc(fmt(s.started))} 至 ${esc(fmt(s.ended))} · ${s.n_msg} 条记录
   <br>${esc([s.project,s.branch,s.models].filter(Boolean).join(' · '))}
   <br>${esc(s.src_file)} <button class="ghost" id="path-copy">复制路径</button>
   <button class="ghost" id="id-copy">复制会话 ID</button>
   <button class="ghost" id="title-copy">复制标题</button></div>
  <div class="detail-tools">
   <select aria-label="阅读范围" id="read-mode"><option value="dialog">只看对话</option><option value="mine">只看我的提问</option><option value="all">全部记录</option></select>
   <input type="search" id="filt" aria-label="搜索这场对话" placeholder="查找原文，含工具与附件">
   <span id="read-count"></span>
   <button class="ghost" id="prev-msg" aria-label="上一处" title="上一处">↑</button>
   <button class="ghost" id="next-msg" aria-label="下一处" title="下一处">↓</button>
   <button class="ghost" id="read-end">末尾</button>
  </div></div><div class="db" id="dbody" tabindex="0"></div>`;
 const title=$('detail-title');title.title=title.textContent=sessionTitle(s);
 title.before(badge(s));
 drawer.querySelector('.detail-tools').append(jumpButton(s));
 $('title-copy').onclick=()=>copySearchTitle(s);
 $('path-copy').onclick=()=>cp(s.src_file);
 $('id-copy').onclick=()=>cp(s.resume_id||s.sid.slice(s.sid.indexOf('|')+1));
 if(s.trae_ide_available){
  const link=node('button','ghost','尝试用 Trae IDE 打开');
  link.dataset.sid=s.sid;link.dataset.lv='trae-ide';
  link.title='将交给 Trae IDE 打开，可能另开 IDE 窗口';
  link.onclick=()=>jump(link);
  $('detail-info').append(link);
 }
 if(s.terminal_available){
  const cli=node('button','ghost','在命令行恢复');
  cli.title='将另外打开终端窗口，用命令行恢复这场对话';
  cli.dataset.sid=s.sid;cli.dataset.lv='terminal';
  cli.onclick=()=>jump(cli);
  $('detail-info').append(cli);
 }
 $('info-toggle').onclick=()=>{
  const info=$('detail-info');info.hidden=!info.hidden;
  $('info-toggle').setAttribute('aria-expanded',String(!info.hidden));
 };
 $('read-mode').onchange=()=>renderM();
 $('filt').oninput=()=>renderM();
 $('filt').onkeydown=e=>{if(e.key==='Enter'&&!e.isComposing)moveMatch(e.shiftKey?-1:1)};
 $('prev-msg').onclick=()=>moveMatch(-1);$('next-msg').onclick=()=>moveMatch(1);
 $('read-end').onclick=()=>{$('dbody').scrollTop=$('dbody').scrollHeight};
 $('mask').style.display='block';drawer.classList.add('open');drawer.inert=false;
 document.body.classList.add('reading');document.querySelector('.wrap').inert=true;
 $('drawer-close').focus({preventScroll:true});
 if(!MSGS.some(m=>m.copy)||MSGS.some(m=>m.seq===targetSeq&&!m.copy))$('read-mode').value='all';
 renderM(targetSeq);
}
let matches=[],matchIndex=-1;
function moveMatch(step){
 if(!matches.length)return;
 matchIndex=(matchIndex+step+matches.length)%matches.length;
 $('read-count').textContent=(matchIndex+1)+' / '+matches.length;
 revealMessage(matches[matchIndex]);
}
function revealMessage(target){
 for(const el of $('dbody').querySelectorAll('.focused'))el.classList.remove('focused');
 if(!target)return;
 const group=target.closest('details');if(group)group.open=true;
 target.classList.add('focused');
 const body=$('dbody'),mark=target.querySelector('mark')||target;
 body.scrollTop+=mark.getBoundingClientRect().top-body.getBoundingClientRect().top-24;
}
function renderM(targetSeq=null){
 const body=$('dbody'),query=$('filt').value.trim(),mode=$('read-mode').value;
 const pattern=query?new RegExp('('+query.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')+')','gi'):null;
 const needle=query.toLowerCase();
 let day='',extras=null,count=0;
 const html=[];
 function finishExtra(){
  if(!extras)return;
  html.push(`<details class="extras"><summary>过程记录 · ${extras.length} 条</summary>${extras.join('')}</details>`);
  extras=null;
 }
 for(const m of MSGS){
  const raw=String(m.text||''),aux=!m.copy;
  if(needle){
   if(!raw.toLowerCase().includes(needle))continue;
  }else if(mode!=='all'&&(aux||(mode==='mine'&&m.role!=='user')))continue;
  const group=aux&&!needle;
  if(!group||day!==m.day)finishExtra();
  if(m.day&&day!==m.day)html.push('<div class="dsep"><span>'+esc(m.day)+'</span></div>');
  day=m.day;
  const text=needle||mode==='all'?raw:m.copy;
  const content=needle?text.split(pattern).map((t,i)=>i%2?'<mark>'+esc(t)+'</mark>':esc(t)).join('')
   :mode==='all'?esc(text):richText(text);
  const role=aux&&m.role==='user'?'附件或上下文':m.role==='assistant'?SLBL:ROLE_CN(m.role);
  const line=`<article class="m ${aux?'extra':m.role}" data-seq="${Number(m.seq)}">
    <div class="who">${esc(role)} <time>${fmt(m.ts).slice(-5)}</time></div><div class="bubble">${content}</div></article>`;
  if(group)(extras??=[]).push(line);else html.push(line);
  count++;
 }
 finishExtra();
 body.innerHTML=html.join('')||'<div class="empty">没有符合条件的记录</div>';
 body.scrollTop=0;
 $('read-mode').disabled=!!needle;
 $('prev-msg').hidden=$('next-msg').hidden=!needle;
 $('read-count').textContent=count+' 条';
 matches=needle?[...body.querySelectorAll('[data-seq]')]:[];matchIndex=-1;
 if(needle)moveMatch(1);
 else if(targetSeq!=null)revealMessage(body.querySelector(`[data-seq="${Number(targetSeq)}"]`));
}
function closeD(){
 ++detailRequest;
 $('mask').style.display='none';$('drawer').classList.remove('open');$('drawer').inert=true;
 document.body.classList.remove('reading');document.querySelector('.wrap').inert=false;
 $('drawer').replaceChildren();MSGS=[];matches=[];
 returnFocus?.focus({preventScroll:true});returnFocus=null;
}

async function browse(){
 if(VIEW==='timeline'){VIEW='card';apply();return}
 if(WC_OPEN)closeWordcloud(false);
 const me=++REQ;
 $('status').textContent='载入时间线…';
 if(!ALL)await loadIdx();if(me!==REQ)return;
 const items=(searched && $('q').value.trim()?LAST.slice():picked()).sort((a,b)=>tkey(b)-tkey(a)).slice(0,400);
 const days=new Map();for(const item of items){const day=item.day||'未知日期';if(!days.has(day))days.set(day,[]);days.get(day).push(item)}
 const r={days:[...days].map(([day,items])=>({day,items}))};
 $('board-tools').hidden=true;
 $('status').textContent='时间线 · 当前范围内最近 '+items.length+' 场';
 $('timeline').setAttribute('aria-pressed','true');
 $('vbtn').textContent='看板';
 VIEW='timeline';
 $('out').replaceChildren();
 for(const g of r.days){
  const list=node('div','board-items');
  $('out').append(node('div','day',g.day+' · '+g.items.length+' 场'),list);
  for(const x of g.items)list.append(noteCard(x,true));
 }
}
async function cp(t){try{await navigator.clipboard.writeText(t);toast('已复制到剪贴板')}
 catch(_){prompt('手动复制：',t)}}
$('sort').onchange=()=>{
 if($('sort').value!=='relevance')ORDER=$('sort').value==='time_asc'?'asc':'desc';
 if($('q').value.trim())go();else{SJ='t';SUP=$('sort').value==='time_asc';filt()}
};
$('q').addEventListener('keydown',ev=>{if(ev.key==='Enter')go()});
let projectTimer;
$('project-query').addEventListener('input',event=>{
 if(event.isComposing)return;
 clearTimeout(projectTimer);projectTimer=setTimeout(apply,250);
});
$('project-query').addEventListener('compositionend',()=>{clearTimeout(projectTimer);projectTimer=setTimeout(apply,250)});
$('project-query').addEventListener('keydown',event=>{if(event.key==='Enter'){clearTimeout(projectTimer);apply()}});
$('q').addEventListener('search',()=>{if(!$('q').value)apply()});
document.addEventListener('keydown',ev=>{
 if(ev.isComposing)return;
 if(ev.key==='Escape'&&$('drawer').classList.contains('open')){ev.preventDefault();closeD()}
 if(ev.key==='/'&&!ev.ctrlKey&&!ev.altKey&&!ev.metaKey&&!ev.target.closest('input,textarea,select,[contenteditable]')){
  ev.preventDefault();
  if($('drawer').classList.contains('open'))$('filt').focus();
  else if(!WC_OPEN)$('q').focus();
 }
});
setInterval(()=>{meta().catch(()=>{})},20000);
setInterval(()=>{if(ALL&&!$('q').value.trim())loadIdx().catch(()=>{})},120000);   // 浏览时顺手补新会话
(async()=>{
 const u=new URLSearchParams(location.search);await meta();
 $('project-query').value=u.get('project_query')||'';
 const agent=u.get('agent');
 const registry=META.registry_sources||{};
 // 一个 app 可能对应多个对话来源（ChatGPT = codex-desktop + codex）。
 // 选中该 app 指向的全部来源，避免只看其中一个（常见为空）导致统计落空。
 const apps=u.getAll('app').filter(Boolean);
 if(apps.length){
  for(const app of apps)sel.add(registry[app]||app);
 }else if(agent){
  sel.add(registry[agent]||agent);
  if(agent==='codex-desktop')sel.add(registry.codex||'codex');
 }else for(const source of u.getAll('source'))sel.add(source);
 syncSource();$('chips').innerHTML=chipHtml(META.sources);
 await loadIdx();
 for(const id of ['from','to','proj'])if(u.get(id))$(id).value=u.get(id);
 if(['from','to','proj','project_query'].some(key=>u.get(key)))setSearchCollapsed(false);
 if(u.get('view')==='wordcloud'){
  $('q').value=u.get('q')||'';
  if(['user','assistant','both'].includes(u.get('wc_role')))$('wc-role').value=u.get('wc_role');
  if(['today','yesterday','month','year','all','custom'].includes(u.get('wc_range')))$('wc-range').value=u.get('wc_range');
  if(['zh','all'].includes(u.get('wc_lang')))$('wc-lang').value=u.get('wc_lang');
  WC_MODE=['words','phrases','topics'].includes(u.get('wc_mode'))?u.get('wc_mode'):'words';
  document.querySelectorAll('[data-wc-mode]').forEach(button=>button.setAttribute('aria-pressed',String(button.dataset.wcMode===WC_MODE)));
  openWordcloud();
 }
 else if(u.get('q')){$('q').value=u.get('q');await go()}
 else if(u.get('sid')){LAST=picked();paint();await openS(u.get('sid'))}
 else filt();
})().catch(()=>{$('status').textContent='会话索引未能载入，请刷新页面重试。'});
</script></body></html>
"""


# --------------------------------------------------------------------------
# CLI
# --------------------------------------------------------------------------

def _http_json(path, port):
    with local_open(f"http://127.0.0.1:{port}{path}", timeout=180) as r:
        return json.loads(r.read().decode("utf-8"))


def cmd_status(port):
    if already_running(port):
        # 服务在跑就直接问它：再开一个写者会和它抢 SQLite 锁（database is locked）
        ov = _http_json("/api/meta", port)
    else:
        con = connect()
        ov = overview(con)
        con.close()
    counts = {s["source"]: s for s in ov["sources"]}
    print(f"索引文件: {DB_PATH}")
    print(f"{'产品':<22}{'会话数':>8}   最近活跃")
    print("-" * 58)
    for sid, label, _kind, _roots in discover_sources():
        c = counts.get(sid)
        print(f"{label:<20}{(c['n'] if c else 0):>8}   {fmt_time(c['b']) if c else '—'}")
    print("-" * 58)
    print(f"合计 {ov['total']} 场对话、{ov['messages']} 条消息，跨 {ov['days']} 天")
    if ov["last_refresh"]:
        print(f"索引更新于 {fmt_time(ov['last_refresh'])}")


def cmd_cli(q, port):
    if already_running(port):
        res = _http_json("/api/search?q=" + quote(q) + "&limit=25", port)["results"]
    else:
        con = connect()
        refresh(con, discover_sources(), log=lambda *_: None)
        res = search(con, q, limit=25)
        con.close()
    if not res:
        print("没有命中。试试更短的关键词，或只搜产物文件名。")
        return
    for r in res:
        print(f"\n[{r['label']}] {fmt_time(r['started'])}  {r['title']}")
        print(f"    项目   {r['project']}")
        print(f"    记录   {r['src_file']}")
        print(f"    命中   {r['hits']} 处" + (f"，产物 {len(r['artifacts'])} 个" if r["artifacts"] else ""))
        for s in r["snippets"][:2]:
            print(f"      · {re.sub('<[^>]+>', '', s['html'])[:180]}")


def cmd_stop(port):
    """停掉本机所有 AgentFind 服务进程（索引文件保留）。

    Windows 上 allow_reuse_address 允许多个进程绑同一端口，改完代码后旧实例可能仍在服务，
    所以这里按命令行匹配全部清掉，而不是只杀端口上那一个。
    """
    was = already_running(port)
    ps = ("Get-CimInstance Win32_Process | "
          "Where-Object { $_.Name -match '^python' -and $_.CommandLine -like '*agentfind.py*' "
          "-and $_.ProcessId -ne " + str(os.getpid()) + " } | "
          "ForEach-Object { $_.ProcessId }")
    try:
        out = subprocess.run(["powershell", "-NoProfile", "-Command", ps],
                             capture_output=True, text=True,
                             encoding="gbk", errors="replace", timeout=30).stdout
    except (OSError, subprocess.SubprocessError):
        out = ""
    pids = [x.strip() for x in out.splitlines() if x.strip().isdigit()]
    for pid in pids:
        subprocess.run(["taskkill", "/PID", pid, "/F"], capture_output=True)
    if pids:
        print(f"已停止 {len(pids)} 个 AgentFind 服务进程（{', '.join(pids)}）。"
              f"索引保留在 {DB_PATH}，双击桌面图标即可再起。")
    elif was:
        print(f"端口 {port} 上有服务但没找到可结束的进程，请用任务管理器确认。")
    else:
        print(f"没有正在运行的 AgentFind 服务，无需关闭。")


def main(argv=None):
    ap = argparse.ArgumentParser(prog="agentfind", description="本机多 Agent 对话全局检索")
    ap.add_argument("query", nargs="*", help="搜索线索，自动填入网页搜索框")
    ap.add_argument("--status", action="store_true", help="打印索引状态后退出")
    ap.add_argument("--rebuild", action="store_true", help="全量重建索引后退出")
    ap.add_argument("--cli", metavar="Q", help="终端里直接搜索，不起服务")
    ap.add_argument("--stop", action="store_true", help="关闭本机 AgentFind 服务后退出")
    ap.add_argument("--port", type=int, default=None,
                    help=f"服务端口，默认读 ~/.agentfind/running.port，没有则 {DEFAULT_PORT}")
    ap.add_argument("--no-open", action="store_true", help="不自动打开浏览器")
    a = ap.parse_args(argv)
    attach_log()
    # 没显式给端口时跟着实际在跑的那个走：自动换过口之后还按默认口去探，会把
    # "服务活着" 误判成 "没跑"，于是又起一个实例来抢索引库的写锁。
    port = a.port if a.port is not None else (read_port_file() or DEFAULT_PORT)

    if a.status:
        cmd_status(port)
    elif a.cli:
        cmd_cli(a.cli, port)
    elif a.stop:
        cmd_stop(port)
    elif a.rebuild:
        con = connect()
        print("全量重建索引…")
        rebuild(con, discover_sources(), log=print)
        con.close()
        cmd_status(port)
    else:
        serve(port, not a.no_open, " ".join(a.query))
    return 0


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    main()
