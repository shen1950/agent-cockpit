"""增量刷新必须真增量：mtime+size 没变的文件不许重新解析。

2026-11-23 实录：refresh() 先调 parse_*() 再在 handle() 里查 sig，
于是每 45 秒把全部 1550 个会话文件（9.6 万条消息）完整重解析一遍，
单轮 61.7 秒——CPU 占满、写锁长持、WAL 涨到 250MB，查询跟着抖动。
"只重读变过的文件"是 docstring 的承诺，这里把它变成断言。
"""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    "agentfind_incremental",
    Path(__file__).resolve().parents[1] / "src-tauri/scripts/agentfind.py")
agentfind = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = agentfind
SPEC.loader.exec_module(agentfind)


def write_session(path: Path, text: str):
    rows = [
        {"type": "user", "timestamp": "2026-11-23T10:00:00Z",
         "cwd": "D:/proj/demo", "message": {"role": "user", "content": text}},
        {"type": "assistant", "timestamp": "2026-11-23T10:00:05Z",
         "message": {"role": "assistant", "content": "ok: " + text}},
    ]
    path.write_text("\n".join(json.dumps(r, ensure_ascii=False) for r in rows) + "\n",
                    encoding="utf-8")


class IncrementalRefresh(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="cockpit-agentfind-incr-")
        self.root = Path(self.temp.name)
        self.srcdir = self.root / "sessions"
        self.srcdir.mkdir()
        self.file = self.srcdir / "s1.jsonl"
        write_session(self.file, "hello")
        self.saved = (agentfind.APP_DIR, agentfind.DB_PATH,
                      agentfind.parse_transcript_file)
        agentfind.APP_DIR = self.root
        agentfind.DB_PATH = self.root / "index.sqlite"
        self.con = agentfind.connect()
        self.calls = 0
        original = agentfind.parse_transcript_file

        def counting(path, source, label):
            self.calls += 1
            return original(path, source, label)

        agentfind.parse_transcript_file = counting
        self.sources = [("tst", "Test", "plain_jsonl", [self.srcdir])]

    def tearDown(self):
        self.con.close()
        (agentfind.APP_DIR, agentfind.DB_PATH,
         agentfind.parse_transcript_file) = self.saved
        self.temp.cleanup()

    def sessions(self):
        return self.con.execute("select count(*) c from session").fetchone()["c"]

    def test_unchanged_file_is_not_reparsed(self):
        agentfind.refresh(self.con, self.sources)
        self.assertEqual(self.calls, 1)
        self.assertEqual(self.sessions(), 1)
        self.calls = 0
        agentfind.refresh(self.con, self.sources)
        self.assertEqual(self.calls, 0, "mtime+size 未变的文件不许重新解析")
        self.assertEqual(self.sessions(), 1)

    def test_append_after_read_is_indexed_on_next_scan(self):
        parse = agentfind.parse_transcript_file

        def append_after_read(path, source, label):
            result = parse(path, source, label)
            with path.open("a", encoding="utf-8") as stream:
                stream.write(json.dumps({"type": "user", "message": {
                    "role": "user", "content": "tail after read"}}) + "\n")
            return result

        agentfind.parse_transcript_file = append_after_read
        agentfind.refresh(self.con, self.sources)
        agentfind.parse_transcript_file = parse
        agentfind.refresh(self.con, self.sources)
        bodies = [r[0] for r in self.con.execute("select body from msg_fts")]
        self.assertIn("tail after read", bodies)
        self.assertEqual(self.calls, 2)

    def test_changed_file_is_reparsed(self):
        agentfind.refresh(self.con, self.sources)
        self.calls = 0
        write_session(self.file, "changed")
        agentfind.refresh(self.con, self.sources)
        self.assertEqual(self.calls, 1)
        self.assertEqual(self.sessions(), 1)


if __name__ == "__main__":
    unittest.main()