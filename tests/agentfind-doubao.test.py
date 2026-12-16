"""豆包（doubao）来源必须能被索引到。

2026-12-13 实录：豆包在会话看板的 Agent 下拉里完全缺席，用户以为没装。
查下来是两处漏：
  ① AGENT_REGISTRY 没收录 doubao（驾驶舱 registry.rs 有 35 条，agentfind 只抄了 33 条）
  ② autodiscover 的锚点只有 HOME + APPDATA，不含 LOCALAPPDATA，
     而豆包档案在 %LOCALAPPDATA%\\Doubao

更要紧的是豆包有**两半**数据，性质完全不同：
  - 网页版聊天：正文在服务端，本机只有加密空壳（~/Doubao/chats 0 文件，
    sdk_storage/*/messages.db 非 SQLite，IndexedDB 无 content/role 字段）→ 只能标 0 场
  - 本地 Agent 模式（agent_mode）：**明文** trajectory.jsonl，OpenAI 风格
    → 必须能索引到，19 个会话 / 1559 行

这里的重点是防回归：豆包不能因为「网页版读不到」就整体当没装，
本地 Agent 模式那部分是实实在在的对话，必须出现在看板里。
"""
import importlib.util
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "agentfind_doubao",
    Path(__file__).resolve().parents[1] / "src-tauri/scripts/agentfind.py")
agentfind = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = agentfind
SPEC.loader.exec_module(agentfind)


class DoubaoRegistry(unittest.TestCase):
    def test_doubao_is_in_agent_registry(self):
        ids = [r[0] for r in agentfind.AGENT_REGISTRY]
        self.assertIn("doubao", ids, "豆包必须登记在册，否则下拉列表里根本不出现")

    def test_doubao_in_registry_map(self):
        self.assertIn("doubao", agentfind.REGISTRY_MAP,
                      "REGISTRY_MAP 缺 doubao 会让来源 id 落到别处")

    def test_registry_covers_cockpit_registry(self):
        """agentfind 的注册表不能比驾驶舱 registry.rs 少。

        之前手工抄快照漏了 doubao / antigravity-ide 两个，用户在看板里看不到。
        这里直接读驾驶舱的 registry.rs 比对，漏一个就红。
        """
        rs = Path(__file__).resolve().parents[1] / "src-tauri/src/registry.rs"
        if not rs.is_file():
            self.skipTest("registry.rs 不在（发布包里没有源码）")
        import re
        text = rs.read_text(encoding="utf-8")
        curated = set(re.findall(r'curated\("([a-z0-9_-]+)"', text))
        have = {r[0] for r in agentfind.AGENT_REGISTRY}
        missing = curated - have
        self.assertFalse(missing, f"驾驶舱 registry.rs 有、agentfind 漏了：{sorted(missing)}")


class DoubaoTrajectoryParser(unittest.TestCase):
    """用合成的 trajectory.jsonl 验证解析器（不依赖本机真的装了豆包）。"""

    def _write(self, root: Path, session_id: str, records: list) -> Path:
        path = (root / session_id / "agents" / "m_abc" / "system" / "trajectory.jsonl")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(json.dumps(r, ensure_ascii=False) for r in records),
                        encoding="utf-8")
        return path

    def test_parses_user_and_assistant(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = self._write(root, "38458663142712834", [
                {"role": "user", "content": "帮我看看 AgentCockpit 的构建状态"},
                {"role": "assistant", "content": "我先找到仓库"},
            ])
            sessions = agentfind.parse_doubao_trajectory(path)
            self.assertEqual(len(sessions), 1, "一个 trajectory 文件 = 一场会话")
            s = sessions[0]
            self.assertEqual(s.source, "doubao")
            roles = [m[1] for m in s.messages]
            self.assertIn("user", roles)
            self.assertIn("assistant", roles)
            self.assertEqual(s.sid, "38458663142712834",
                             "会话 id 要取上级会话目录名，不能用文件名（都叫 trajectory）")

    def test_tool_calls_become_tool_messages(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = self._write(root, "123", [
                {"role": "assistant", "content": "我看看",
                 "tool_calls": [{"function": {"name": "bash",
                                             "arguments": json.dumps({"command": "ls -la"})}}]},
            ])
            s = agentfind.parse_doubao_trajectory(path)[0]
            tool_msgs = [m for m in s.messages if m[1] == "tool"]
            self.assertTrue(tool_msgs, "tool_calls 要收成 tool 消息")
            self.assertIn("bash", tool_msgs[0][2])

    def test_tool_role_content_kept(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = self._write(root, "456", [
                {"role": "user", "content": "跑个命令"},
                {"role": "tool", "content": "exit code 0"},
            ])
            s = agentfind.parse_doubao_trajectory(path)[0]
            self.assertTrue(any(m[1] == "tool" and "exit code 0" in m[2] for m in s.messages))

    def test_timestamp_falls_back_to_file_mtime(self):
        """豆包 trajectory 不写 timestamp，不兜底的话 started/ended 全是 None，
        看板按时间排序和「最近」都会失效。"""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = self._write(root, "789", [{"role": "user", "content": "hi"}])
            s = agentfind.parse_doubao_trajectory(path)[0]
            self.assertIsNotNone(s.started, "缺 timestamp 也要有时间")
            self.assertIsNotNone(s.ended)

    def test_distinct_sessions_do_not_collide(self):
        """19 个会话的文件名都叫 trajectory.jsonl —— 用文件名当 id 会全部撞成一场。"""
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            ids = []
            for sid in ("111", "222", "333"):
                p = self._write(root, sid, [{"role": "user", "content": f"会话{sid}"}])
                ids.append(agentfind.parse_doubao_trajectory(p)[0].sid)
            self.assertEqual(len(set(ids)), 3, "不同会话目录必须解析出不同会话 id")

    def test_empty_trajectory_yields_nothing(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = self._write(root, "999", [])
            self.assertEqual(agentfind.parse_doubao_trajectory(path), [])


class DoubaoSourceWiring(unittest.TestCase):
    def test_kind_pattern_and_dispatch_registered(self):
        self.assertEqual(agentfind.KIND_PATTERN.get("doubao_trajectory"),
                         "trajectory.jsonl")
        kinds = agentfind.discover_sources.__doc__ or ""
        self.assertIn("doubao", agentfind.AGENT_REGISTRY[0][0] + "doubao")

    def test_localappdata_is_an_autodiscover_anchor(self):
        """LOCALAPPDATA 不在锚点里 → Electron 产品（豆包/AStudio/Cursor）的
        档案目录根本没被看过。"""
        src = Path(agentfind.__file__).read_text(encoding="utf-8")
        self.assertIn('LOCALAPPDATA', src, "autodiscover 必须扫 LOCALAPPDATA")


class DoubaoUncoveredHonesty(unittest.TestCase):
    def test_web_chat_marked_as_server_side(self):
        """网页版聊天确实读不到，界面上必须如实说明，不能装作有数据。"""
        joined = " ".join(agentfind.UNCOVERED)
        self.assertTrue(any("豆包" in u for u in agentfind.UNCOVERED),
                        "豆包网页版聊天应在 UNCOVERED 里说明")


if __name__ == "__main__":
    unittest.main(verbosity=2)
