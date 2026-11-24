"""词云在完全合成的临时 AgentFind 索引上的契约测试。"""

import ast
import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
    "wordcloud_core", Path(__file__).resolve().parents[1] / "src-tauri/scripts/wordcloud_core.py")
core = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(core)

# 匹配生产索引的相关字段，不导入会探测本机数据目录的 AgentFind。
SCHEMA = """
create table session(sid text primary key, source text, label text, title text, project text,
  project_name text, started real, ended real, day text, n_msg integer, models text, branch text,
  src_file text, artifacts text, auto integer not null default 0);
create index session_day on session(day);
create virtual table msg_fts using fts5(
  body, sid unindexed, role unindexed, ts unindexed, day unindexed, seq unindexed, tokenize='trigram');
"""


def open_fixture(path):
    con = sqlite3.connect(path)
    con.executescript(SCHEMA)
    con.execute("pragma journal_mode=wal")
    return con


def add_session(con, sid, *, day="2026-11-23", source="source-a", project="团队", auto=0, title="合成案例"):
    con.execute("insert into session(sid,source,label,title,project,project_name,day,auto) values(?,?,?,?,?,?,?,?)",
                (sid, source, "合成来源", title, "D:\\Demo\\" + project, project, day, auto))


def add_message(con, sid, seq, body, *, day="2026-11-21", role="user", ts=None):
    con.execute("insert into msg_fts(body,sid,role,ts,day,seq) values(?,?,?,?,?,?)",
                (body, sid, role, seq if ts is None else ts, day, seq))


class WordCloudTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="cockpit-wordcloud-")
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name) / "合成 #index.sqlite"
        self.con = open_fixture(self.path)
        self.addCleanup(self.con.close)
        core._CACHE.clear()
        self.addCleanup(core._CACHE.clear)

    def query(self, **params):
        self.con.commit()
        # 绝大多数夹具用英文合成词测日期/角色/清洗/上限逻辑，默认放开英文；
        # 语言过滤本身由 test_zh_default_filters_english 单独验证。
        params.setdefault("lang", "all")
        result = core.query(self.path, params)
        json.dumps(result, ensure_ascii=False, allow_nan=False)
        return result

    def test_service_syntax_and_fingerprint_include_both_components(self):
        service = Path(__file__).resolve().parents[1] / "src-tauri/scripts/agentfind.py"
        tree = ast.parse(service.read_text(encoding="utf-8"))
        function = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                        and node.name == "_script_fingerprint")
        namespace = {"Path": Path, "__file__": str(service)}
        exec(compile(ast.Module(body=[function], type_ignores=[]), str(service), "exec"), namespace)
        expected = 0xcbf29ce484222325
        for byte in service.read_bytes() + service.with_name("wordcloud_core.py").read_bytes():
            expected = ((expected ^ byte) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
        self.assertEqual(namespace["_script_fingerprint"](), f"{expected:016x}")

    def test_machine_field_lines_and_hyphen_words_are_excluded(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, """OS Version: win32
Asia/Shanghai
build.lock status: completed elapsed: 10m
otherwise-unqualified visual-judge preparing
what does this error mean and how do I fix it""")
        add_message(self.con, "sid", 2, "帮我看看 node.js 和 package.json 的问题，R 模型不对")
        add_message(self.con, "sid", 3, "这个 json 解析报错了，修复一下")
        add_message(self.con, "sid", 4, "fix the python error in build.lock and rerun node.js")
        result = self.query()
        terms = {item["text"] for item in result["items"]}
        # 「帮」属于停用词，不能出现在词云里；技术名和中英混合正文都要保留。
        self.assertTrue({"看看", "node.js", "package.json", "json", "解析", "报错", "修复",
                         "python", "error", "build.lock", "rerun"} <= terms)
        self.assertNotIn("帮", terms)
        for machine in ("asia", "shanghai", "zone", "otherwise-unqualified", "visual-judge",
                        "elapsed", "completed", "loadable", "what", "mean"):
            self.assertNotIn(machine, terms)
        self.assertEqual(self.query(q="asia")["summary"]["messages"], 0)
        self.assertEqual(self.query(q="修复一下")["summary"]["messages"], 1)
        self.assertEqual(self.query(q="rerun node.js")["summary"]["messages"], 1)

    def test_skill_list_lines_are_excluded(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, """- academic-paper (file: docs)
- agent-collab (file: tools)
- documents:docx (also loadable as docx) (file: paths)
- canvas-design:
- documents:docx:""")
        add_message(self.con, "sid", 2, "- 第一步要做数据清洗，第二步跑模型")
        add_message(self.con, "sid", 3, "帮我看看 node.js 和 package.json 的问题，R 模型不对")
        result = self.query()
        terms = {item["text"] for item in result["items"]}
        self.assertTrue({"数据清洗", "模型", "看看", "node.js", "package.json"} <= terms)
        for machine in ("file", "loadable", "academic-paper", "agent-collab", "canvas-design",
                        "documents", "docx", "path", "description", "version"):
            self.assertNotIn(machine, terms)
        self.assertEqual(self.query(q="loadable")["summary"]["messages"], 0)
        self.assertEqual(self.query(q="数据清洗")["summary"]["messages"], 1)

    def test_tool_receipts_logs_and_attachment_prefix_are_excluded(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, """Time sampled while preparing turn 4, step 63: 2026-11-21T23:09:20+08:00[Asia/Shanghai]
npm run build finished [status: completed, exit code: 1]. Output:
[agsync] build.lock 被 wb-wordcloud 持有，等待中...""")
        add_message(self.con, "sid", 2, "@image#1: .png Magpie里Trae的模型怎么就剩这几个了")
        add_message(self.con, "sid", 3, "@image#1: .png")
        result = self.query()
        terms = {item["text"] for item in result["items"]}
        self.assertTrue({"magpie", "trae", "模型"} <= terms)
        for machine in ("sampled", "preparing", "turn", "step", "asia", "shanghai", "status",
                        "completed", "output", "agsync", "image", "png", "npm"):
            self.assertNotIn(machine, terms)
        self.assertEqual(self.query(q="asia")["summary"]["messages"], 0)
        self.assertEqual(self.query(q="Magpie")["summary"]["messages"], 1)
        self.assertEqual(self.query(term="Magpie")["matches"][0]["text"],
                         "Magpie里Trae的模型怎么就剩这几个了")

    def test_system_notifications_and_inline_attachments_are_excluded(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, """这是我想问的正文中文字。
[SYSTEM NOTIFICATION - NOT USER INPUT] This is an automated background-task event, not a message from the user.
Elapsed since the preceding model-visible message: unavailable.""")
        add_message(self.con, "sid", 2, "我原来一个请求 @image#2: .png 这个分组的模型怎么固定显示")
        result = self.query()
        terms = {item["text"] for item in result["items"]}
        self.assertTrue({"原来", "请求", "分组", "模型", "固定", "显示"} <= terms)
        for machine in ("user", "message", "automated", "acknowledgement", "elapsed",
                        "preceding", "notification", "image", "png"):
            self.assertNotIn(machine, terms)
        self.assertEqual(self.query(q="SYSTEM NOTIFICATION")["summary"]["messages"], 0)
        self.assertEqual(self.query(q="固定显示")["summary"]["messages"], 1)

    def test_agents_header_and_clipboard_attachment_are_excluded_but_tech_terms_kept(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, "# AGENTS.md instructions for D:/repo\n\n请帮我改词云")
        add_message(self.con, "sid", 2, "第三 @image#2: .png 只是获取模型 @image#3:Clipboard 内容")
        add_message(self.con, "sid", 3, "base 的检测弹窗固定这个 base，只选密钥+模型")
        result = self.query()
        terms = {item["text"] for item in result["items"]}
        self.assertTrue({"词云", "base", "检测", "模型", "密钥"} <= terms)
        for machine in ("image", "png", "clipboard", "agents", "instructions", "repo"):
            self.assertNotIn(machine, terms)
        self.assertEqual(self.query(q="instructions")["summary"]["messages"], 0)
        self.assertEqual(self.query(q="base")["summary"]["messages"], 1)

    def test_zh_default_filters_english_but_all_language_keeps_it(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, "请修复 base 的 python 脚本，图片 image 和 user 指令不重要")
        zh = self.query(lang="zh")
        zh_terms = {item["text"] for item in zh["items"]}
        self.assertTrue({"修复", "base", "python", "脚本"} <= zh_terms)
        self.assertFalse({"image", "user"} & zh_terms)
        self.assertTrue(any("只统计中文词与技术名词" in n for n in zh["notes"]))
        all_lang = self.query(lang="all")
        all_terms = {item["text"] for item in all_lang["items"]}
        self.assertTrue({"image", "user"} <= all_terms)
        with self.assertRaises(ValueError):
            self.query(lang="fr")

    def test_message_dates_and_actual_roles(self):
        add_session(self.con, "sid", day="2026-11-25")
        for seq, day, role, body in (
            (1, "2026-11-19", "user", "outsidebefore"),
            (2, "2026-11-20", "user", "startday"),
            (3, "2026-11-21", "assistant", "assistantonly"),
            (4, "2026-11-21", "user", "middle role: assistant"),
            (5, "2026-11-22", "user", "endday"),
            (6, "2026-11-23", "user", "outsideafter"),
            (7, "", "user", "unknownday"),
            (8, None, "assistant", "nullassistant"),
            (9, "2026-02-30", "user", "invalidday"),
            (10, "2026-11-21", "tool", "toolonly"),
            (11, "2026-11-21", "system", "systemonly"),
        ):
            add_message(self.con, "sid", seq, body, day=day, role=role)
        bounds = {"from": "2026-11-20", "to": "2026-11-22"}
        users = self.query(**bounds)
        self.assertEqual(users["role"], "user")
        self.assertEqual(users["summary"]["messages"], 3)
        self.assertEqual(users["summary"]["unknown_time"], 2)
        self.assertTrue(users["summary"]["unknown_time_exact"])
        values = {item["text"] for item in users["items"]}
        self.assertTrue({"startday", "endday", "middle"} <= values)
        self.assertFalse({"outsidebefore", "outsideafter", "assistantonly", "unknownday", "invalidday"} & values)
        self.assertEqual(self.query(**bounds, role="assistant")["summary"]["messages"], 1)
        self.assertEqual(self.query(**bounds, role="both")["summary"]["messages"], 4)
        self.assertEqual(self.query(**bounds, role="both")["summary"]["unknown_time"], 3)
        self.assertEqual(self.query(role="both")["summary"]["messages"], 9)
        self.assertEqual(self.query(**{"from": "2026-11-22"})["summary"]["messages"], 2)
        self.assertEqual(self.query(**{"to": "2026-11-20"})["summary"]["messages"], 2)
        exact = self.query(term="endday", **{"from": "2026-11-22", "to": "2026-11-22"})
        self.assertEqual([(hit["seq"], hit["day"]) for hit in exact["matches"]], [(5, "2026-11-22")])
        unknown = self.query(term="unknownday")
        self.assertEqual(unknown["matches"][0]["day"], "")

    def test_validation_empty_and_missing_database(self):
        for params in ({"from": "2026-02-30"}, {"to": "2026-11-1"}, {"from": "2026-11-22", "to": "2026-11-21"},
                       {"role": "system"}, {"mode": "tokens"}):
            with self.subTest(params=params), self.assertRaises(ValueError):
                self.query(**params)
        self.assertEqual(self.query()["summary"]["messages"], 0)
        self.assertEqual(self.query(term="python")["matches"], [])
        missing = self.path.with_name("missing.sqlite")
        with self.assertRaisesRegex(FileNotFoundError, "索引数据库不存在"):
            core.query(missing, {})
        self.assertFalse(missing.exists())
        self.assertFalse(missing.with_name("missing.sqlite-wal").exists())

    def test_wrappers_code_credentials_and_titles_are_cleaned(self):
        add_session(self.con, "sid", title="合成标题 token=pretendtitlevalue")
        add_message(self.con, "sid", 1, '''<system-reminder>boilerplate</system-reminder>
<INSTRUCTIONS>instructionnoise</INSTRUCTIONS>
<user_info>userinfononcontent</user_info>
<project_context>projectnoise</project_context>
<working_memory>memorynoise</working_memory>
<skills>skillnoise</skills><task_notification>tasknoise</task_notification>
<vendor-wrapper>unrecognizednoise</vendor-wrapper>
## My request: wrapperdecoy
<user_query>
请修复数据库缓存，用 Python C++ C# 和 `Node.js`。
> quotednoise
```python
fencednoise = "synthetic"
```
Traceback (most recent call last):
  File "/tmp/fake-frame.py", line 10, in framenoise
ValueError: stacknoise
{"jsonkey": "jsonvalue"}
这里有 https://example.invalid/urlnoise 和 fake@example.invalid。
这里有 "C:\\example folder\\pathnoise.py" 和 ./fixtures/relativenoise.py。
这里有 api_key=pretendsecretvalue token: pretendtokenvalue，并且有 00000000-0000-0000-0000-000000000000。
旧段 `some code noise` 不参与。
</user_query>
''')
        add_message(self.con, "sid", 2, '''## Context from my IDE setup:
headernoise
## My request: 继续修复。
```text
unclosednoise
<user_query>fakedquery</user_query>''')
        add_message(self.con, "sid", 3, "<working_memory>unclosedcontextnoise")
        add_message(self.con, "sid", 4, "System prompt:\nunknownsystemnoise")
        result = self.query()
        terms = {item["text"] for item in result["items"]}
        self.assertTrue({"修复", "数据库", "缓存", "python", "c++", "c#", "node.js", "继续"} <= terms)
        self.assertEqual(result["summary"]["removed"], 2)
        self.assertEqual(result["summary"]["cleaned"], 4)
        hit = self.query(term="python")["matches"][0]
        self.assertEqual(hit["title"], "合成标题")
        for removed in ("boilerplate", "instructionnoise", "projectnoise", "memorynoise", "skillnoise", "tasknoise",
                        "wrapperdecoy", "unrecognizednoise", "quotednoise", "fencednoise", "stacknoise", "jsonvalue",
                        "urlnoise", "fake@example", "pathnoise", "relativenoise", "pretendsecretvalue",
                        "pretendtokenvalue", "00000000", "unclosednoise", "fakedquery", "unknownsystemnoise"):
            with self.subTest(removed=removed):
                self.assertNotIn(removed, hit["text"])
                self.assertEqual(self.query(q=removed)["summary"]["messages"], 0)
        indexed = self.con.execute("select body from msg_fts where seq = 1").fetchone()[0]
        self.assertIn("pretendsecretvalue", indexed)

    def test_frequency_distinguishes_repetitions_messages_and_sessions(self):
        for sid in ("one", "two"):
            add_session(self.con, sid)
        add_message(self.con, "one", 1, "数据库数据库； Python python PYTHON。")
        add_message(self.con, "one", 2, "Python。")
        add_message(self.con, "two", 1, "Python 与量子芯片。")
        items = {item["text"]: item for item in self.query()["items"]}
        self.assertEqual(items["python"], {"text": "python", "count": 5, "messages": 3, "sessions": 2})
        self.assertEqual(items["数据库"], {"text": "数据库", "count": 2, "messages": 1, "sessions": 1})
        self.assertIn("量子芯片", items)
        self.assertNotIn("据库", items)
        self.assertNotIn("库数", items)

    def test_phrases_and_topics_drilldown_have_the_same_units(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, "继续。继续！只说一次。只说一次。修复报错，修复报错。")
        add_message(self.con, "sid", 2, "继续。请继续。配置部署。")
        add_message(self.con, "sid", 3, "修复报错。配置部署。")
        phrases = {item["text"]: item for item in self.query(mode="phrases")["items"]}
        self.assertEqual(phrases["继续"], {"text": "继续", "count": 3, "messages": 2, "sessions": 1})
        self.assertNotIn("只说一次", phrases)
        self.assertNotIn("请继续", phrases)
        for mode in ("phrases", "topics"):
            for item in self.query(mode=mode)["items"]:
                result = self.query(mode=mode, term=item["text"])
                self.assertEqual(result["items"], [item])
                self.assertEqual(result["match_total"], item["messages"])
                self.assertEqual(len(result["matches"]), item["messages"])
        self.assertEqual(self.query(mode="phrases", term="只说一次")["match_total"], 0)
        topics = {item["text"]: item for item in self.query(mode="topics")["items"]}
        self.assertEqual(topics["调试修复"]["count"], 2)
        self.assertEqual(topics["配置部署"]["count"], 2)

    def test_filters_exact_drilldown_pagination_and_excerpt(self):
        add_session(self.con, "ok", project="研发团队")
        add_session(self.con, "other-source", project="研发团队", source="source-b")
        add_session(self.con, "other-project", project="另一个项目")
        add_session(self.con, "auto", project="研发团队", auto=1)
        add_session(self.con, "only-title", project="研发团队", title="锚点 Python")
        for sid in ("other-source", "other-project", "auto"):
            add_message(self.con, sid, 1, "锚点 Python")
        add_message(self.con, "only-title", 1, "没有目标")
        add_message(self.con, "ok", 1, "锚点 Pythonista")
        add_message(self.con, "ok", 2, "锚点 Python Python")
        add_message(self.con, "ok", 3, "很远的正文。" * 65 + "锚点 Python 关键上下文。" + "尾部正文。" * 80)
        add_message(self.con, "ok", 4, "锚点 Python", role="assistant")
        add_message(self.con, "ok", 5, "Python <system-reminder>锚点</system-reminder>")
        filters = {"sources": "source-a,unused", "project": "研发团队", "project_query": "demo/研发", "auto": "0", "q": "锚点"}
        result = self.query(**filters)
        self.assertEqual(result["summary"]["messages"], 3)
        item = next(item for item in result["items"] if item["text"] == "python")
        self.assertEqual(item, {"text": "python", "count": 3, "messages": 2, "sessions": 1})
        first = self.query(**filters, term="Python", limit=1)
        self.assertEqual(first["items"], [item])
        self.assertEqual(first["match_total"], 2)
        self.assertTrue(first["has_more"])
        hit = first["matches"][0]
        self.assertEqual(set(hit), {"sid", "seq", "role", "day", "title", "label", "source", "text"})
        self.assertEqual((hit["sid"], hit["seq"], hit["role"], hit["source"]), ("ok", 3, "user", "source-a"))
        self.assertLessEqual(len(hit["text"]), 240)
        self.assertIn("Python 关键上下文", hit["text"])
        second = self.query(**filters, term="python", limit=1, offset=1)
        self.assertEqual(second["matches"][0]["seq"], 2)
        self.assertFalse(second["has_more"])
        self.assertEqual(self.query(**filters, role="both", term="python")["match_total"], 3)

    def test_limits_are_visible_and_apply_to_drilldown(self):
        add_session(self.con, "sid")
        for seq, day in enumerate(("2026-11-21", "2026-11-20", "2026-11-22"), 1):
            add_message(self.con, "sid", seq, "Python", day=day)
        with patch.object(core, "MAX_ROWS", 1):
            result = self.query()
            self.assertTrue(result["summary"]["truncated"])
            self.assertIn("rows", result["summary"]["truncation_reasons"])
            self.assertEqual(result["summary"]["scanned"], 1)
            down = self.query(term="python")
            self.assertEqual(down["match_total"], 1)
            self.assertEqual(down["matches"][0]["seq"], 3)
        with patch.object(core, "MAX_CHARS", 7):
            result = self.query()
            self.assertEqual(result["summary"]["raw_characters"], 6)
            self.assertEqual(result["summary"]["scanned"], 1)
            self.assertIn("characters", result["summary"]["truncation_reasons"])
        with patch.object(core, "MAX_BODY_CHARS", 5):
            result = self.query()
            self.assertEqual(result["summary"]["oversized"], 3)
            self.assertEqual(result["items"], [])
            self.assertIn("message_size", result["summary"]["truncation_reasons"])
        with patch.object(core, "MAX_SECONDS", 0):
            self.assertIn("deadline", self.query()["summary"]["truncation_reasons"])

    def test_cache_params_database_wal_and_mutation_isolation(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, "Python")
        add_message(self.con, "sid", 2, "Rust", role="assistant")
        cached = self.query()
        self.assertEqual(len(core._CACHE), 1)
        cached["items"][0]["text"] = "tampered"
        cached["summary"]["messages"] = 99
        self.assertEqual(self.query()["items"][0]["text"], "python")
        self.assertEqual(self.query()["summary"]["messages"], 1)
        self.assertEqual(self.query(role="assistant")["items"][0]["text"], "rust")
        for i in range(12):
            self.query(q=f"different{i}")
        self.assertLessEqual(len(core._CACHE), 8)
        self.query()
        add_message(self.con, "sid", 3, "Python")
        self.assertEqual(self.query()["items"][0]["count"], 2)
        add_message(self.con, "sid", 4, "snapshottest")
        self.con.commit()
        old_clean = core.clean_message
        written = False

        def write_during_snapshot(text):
            nonlocal written
            if not written:
                add_message(self.con, "sid", 5, "snapshottest")
                self.con.commit()
                written = True
            return old_clean(text)

        with patch.object(core, "clean_message", side_effect=write_during_snapshot):
            self.assertEqual(self.query(q="snapshottest")["summary"]["messages"], 1)
        self.assertTrue(written)
        self.assertEqual(self.query(q="snapshottest")["summary"]["messages"], 2)
        another = self.path.with_name("another.sqlite")
        other = open_fixture(another)
        self.addCleanup(other.close)
        add_session(other, "sid")
        add_message(other, "sid", 1, "SQLite")
        other.commit()
        self.assertEqual(core.query(another, {})["items"][0]["text"], "sqlite")

    def test_stat_item_limit_is_capped_at_eighty(self):
        add_session(self.con, "sid")
        add_message(self.con, "sid", 1, " ".join(f"item{i}" for i in range(100)))
        self.assertEqual(len(self.query(limit=200)["items"]), 80)
        self.assertEqual(len(self.query(limit=2)["items"]), 2)


if __name__ == "__main__":
    unittest.main()
