#!/usr/bin/env python3
"""TraeCN 任务卡片跳转前台与运行状态回归测试（零第三方依赖，不碰真实用户数据）。"""
import ctypes
import importlib.util
import json
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


af = _load("af_trj_test", ROOT / "src-tauri/scripts" / "agentfind.py")
tc = _load("tc_trj_test", ROOT / "src-tauri/scripts/task-card/app.py")


class FakeUser32:
    """最小 Win32 模拟：未附加线程输入时 SetForegroundWindow 返回 0，附加后成功。"""

    def __init__(self, target=4242, fg=1000):
        self.target = target
        self.fg = fg
        self.attached_pairs = set()
        self.attach_calls = []

    def IsWindowVisible(self, _w):
        return 1

    def IsWindowEnabled(self, _w):
        return 1

    def IsIconic(self, _w):
        return 0

    def IsHungAppWindow(self, _w):
        return 0

    def SendMessageTimeoutW(self, *args):
        return 1

    def SetForegroundWindow(self, w):
        hwnd = int(getattr(w, "value", w))
        if hwnd == self.fg:
            return 1
        attached = {pair[0] for pair in self.attached_pairs}
        if 111 in attached:  # 当前线程已附加到前台线程
            self.fg = hwnd
            return 1
        return 0

    def GetForegroundWindow(self):
        return self.fg

    def GetWindowThreadProcessId(self, h, _unused):
        hwnd = int(getattr(h, "value", h))
        return {self.target: 222, 1000: 333}.get(hwnd, 444)

    def AttachThreadInput(self, tid_from, tid_to, attach):
        self.attach_calls.append((tid_from, tid_to, bool(attach)))
        pair = (tid_from, tid_to)
        if attach:
            self.attached_pairs.add(pair)
        else:
            self.attached_pairs.discard(pair)
        return 1

    def BringWindowToTop(self, _w):
        return 1

    def SetActiveWindow(self, _w):
        return 1


class ForegroundFallbackTest(unittest.TestCase):
    def test_attach_input_handoff_when_plain_setforeground_denied(self):
        u = FakeUser32()
        with patch.object(af.ctypes, "windll", create=True) as windll:
            # 保留 user32 Mock，只替换 kernel32.GetCurrentThreadId 固定为 111
            import unittest.mock as m
            k32 = m.Mock()
            k32.GetCurrentThreadId.return_value = 111
            windll.user32 = u
            windll.kernel32 = k32
            with patch.object(af.time, "sleep", lambda *_: None):
                msg = af.foreground_client(u, 4242, lambda: True)
        self.assertEqual(msg, "已切回原窗口")
        self.assertEqual(u.fg, 4242)
        self.assertEqual(u.attached_pairs, set(), "所有 AttachThreadInput 都必须在结束时解除")

    def test_still_raises_when_fallback_cannot_focus(self):
        u = FakeUser32()
        u.AttachThreadInput = lambda *a: 0  # 附加也被拒绝
        with patch.object(af.ctypes, "windll", create=True) as windll, \
                patch.object(af.time, "sleep", lambda *_: None):
            import unittest.mock as m
            k32 = m.Mock()
            k32.GetCurrentThreadId.return_value = 111
            windll.kernel32 = k32
            with self.assertRaises(ValueError):
                af.foreground_client(u, 4242, lambda: True)


class TraeJumpRequestTest(unittest.TestCase):
    def test_jump_to_agent_passes_locate_level_for_trae(self):
        captured = {}

        class Resp:
            def __enter__(self):
                return self

            def __exit__(self, *a):
                return False

            def read(self):
                return json.dumps({"ok": True, "level": "locate", "verified": True, "text": "已核对"}).encode()

        def fake_open(req, timeout=0):
            captured["body"] = json.loads(req.data.decode("utf-8"))
            captured["timeout"] = timeout
            captured["method"] = req.get_method()
            return Resp()

        with patch.object(tc, "agentfind_base", return_value="http://127.0.0.1:8790"), \
                patch.object(tc.urllib.request, "urlopen", fake_open):
            res = tc.jump_to_agent("trae-cn|trae:6b2e2a5ed728fe6c0d054292")
            self.assertTrue(res["ok"])
            self.assertEqual(captured["body"]["level"], "locate")
            self.assertGreaterEqual(captured["timeout"], 15)
            # 非 Trae / 小浣熊客户端不带 level，避免改变原有行为
            tc.jump_to_agent("codex|" + "a" * 36)
            self.assertNotIn("level", captured["body"])
            # 小浣熊不走自动侧栏点击（防卡死），走 focus 聚焦
            tc.jump_to_agent("raccoon|01a2adc0-834c-707f-871e-4197d4c18d09")
            self.assertNotIn("level", captured["body"])


class TraeLiveStatusTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="tc-trae-status-"))
        self.appdata = self.tmp / "Roaming"
        logdir = self.appdata / "Trae CN/logs/20261225T163132/window1"
        logdir.mkdir(parents=True)
        self.key = "6b2930e59411d2df1363bb75"
        tc._TRAE_STATUS_CACHE.update(at=0.0, data={})

    def _write_log(self, events, extra_lines=()):
        from datetime import datetime, timedelta, timezone
        tz = timezone(timedelta(hours=8))
        logdir = self.appdata / "Trae CN/logs/20261225T163132/window1"
        lines = []
        for e in events:
            ms = e.get("updated_at")
            ts = (datetime.fromtimestamp(ms / 1000, tz).isoformat(timespec="milliseconds")
                  if ms else "2026-12-25T22:00:00.000+08:00")
            lines.append(f"{ts} [info] [RealtimeInitService][local] Handle event: session_updated {json.dumps(e)}")
        lines.extend(extra_lines)
        (logdir / "renderer.log").write_text("\n".join(lines) + "\n", encoding="utf-8")

    def _write_vscdb(self, session):
        db_path = self.appdata / "Trae CN/User/globalStorage/state.vscdb"
        db_path.parent.mkdir(parents=True, exist_ok=True)
        con = sqlite3.connect(db_path)
        con.execute("create table if not exists ItemTable(k text primary key, v text)")
        con.execute("insert or replace into ItemTable values(?,?)", (
            "solo-lite-mode-state-map-860256117728512",
            json.dumps({"code": {"session": session}})))
        con.commit()
        con.close()

    def test_status_3_running_and_5_review(self):
        self._write_log([
            {"chat_session_id": self.key, "status": 5, "updated_at": 1798188371770},
            {"chat_session_id": self.key, "is_unread": True, "updated_at": 1798206000000},
        ])
        with patch.dict("os.environ", {"APPDATA": str(self.appdata)}), \
                patch.object(tc, "TRAE_CN_ROOT", self.appdata / "Trae CN"):
            self.assertEqual(tc._trae_statuses().get(self.key, (0,))[0], 5)

        self._write_log([
            {"chat_session_id": self.key, "status": 5, "updated_at": 1798188371770},
            {"chat_session_id": self.key, "status": 3, "updated_at": 1798205852446},
            {"chat_session_id": self.key, "is_unread": True, "updated_at": 1798206000000},
        ])
        tc._TRAE_STATUS_CACHE.update(at=0.0, data={})
        with patch.object(tc, "TRAE_CN_ROOT", self.appdata / "Trae CN"):
            self.assertEqual(tc._trae_statuses()[self.key], (3, 1798205852.446))

        # 实测收尾事件 status=5 的 updated_at 会退回本轮开始时间（早于 status=3），
        # 必须按日志先后覆盖，不能按 updated_at 取最大。
        self._write_log([
            {"chat_session_id": self.key, "status": 5, "updated_at": 1798188371770},
            {"chat_session_id": self.key, "status": 3, "updated_at": 1798205852446},
            {"chat_session_id": self.key, "is_unread": True, "updated_at": 1798209364834},
            {"chat_session_id": self.key, "status": 5, "updated_at": 1798205852000},
        ])
        tc._TRAE_STATUS_CACHE.update(at=0.0, data={})
        with patch.object(tc, "TRAE_CN_ROOT", self.appdata / "Trae CN"):
            self.assertEqual(tc._trae_statuses()[self.key], (5, 1798205852.0))

    def test_done_stream_marks_finished_and_stale_snapshot_cannot_override(self):
        # 复现实测：22:36:08 done finalized stream 结束，state.vscdb 却残留 status=3 / 21:37:32.446
        done = ('2026-12-25T22:36:08.068+08:00 [info] [trae-chat-core] [stream-diagnostics][done] '
                'done finalized stream {"sessionId":"%s","transformedStatus":"completed","stopType":"complete"}'
                % self.key)
        self._write_log([
            {"chat_session_id": self.key, "status": 3, "updated_at": 1798205852446},
            {"chat_session_id": self.key, "is_unread": True, "updated_at": 1798209364834},
            {"chat_session_id": self.key, "status": 5, "updated_at": 1798205852000},
        ], extra_lines=[done])
        self._write_vscdb({"sessionId": self.key, "status": 3, "updateAt": 1798205852446})
        tc._TRAE_STATUS_CACHE.update(at=0.0, data={})
        with patch.object(tc, "TRAE_CN_ROOT", self.appdata / "Trae CN"):
            self.assertEqual(tc._trae_statuses()[self.key], (5, 1798209368.068))

    def test_extract_agentfind_marks_running_despite_stale_ended(self):
        now = 1798208400.0  # 22:20
        self._write_log([
            {"chat_session_id": self.key, "status": 3, "updated_at": 1798205852446},
        ])
        db_path = self.tmp / "index.sqlite"
        con = sqlite3.connect(db_path)
        con.executescript(tc_sqlite_schema())
        src_file = str(self.tmp / f"session_memory_{self.key}.jsonl")
        con.execute("insert into session values(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", (
            "trae-cn|trae:msg1", "trae-cn", "TraeCN", "用户反馈历史地图中各政权疆域混乱重叠",
            "D:\\Development", "Development", 1798188378.0, 1798188378.0, "20261225", 1, "[]", "", src_file, "[]", 0))
        con.execute("insert into msg_fts(body,sid,role,ts,day,seq) values(?,?,?,?,?,?)", (
            "用户反馈历史地图中各政权疆域混乱重叠", "trae-cn|trae:msg1", "user", 1798188378.0, "20261225", "0"))
        con.commit()
        con.close()

        with patch.object(tc, "AGENTFIND_DB", db_path), \
                patch.object(tc, "TRAE_CN_ROOT", self.appdata / "Trae CN"):
            tc._TRAE_STATUS_CACHE.update(at=0.0, data={})
            with patch.object(tc, "_codex_internal", return_value=set()):
                tasks, info, live = tc._extract_agentfind(now - 86400 * 7, now)
            self.assertTrue(info["ok"], info)
            self.assertEqual(len(live), 1)
            self.assertEqual(live[0]["status"], "running")
            self.assertGreaterEqual(live[0]["active_ts"], 1798205852.446)
            self.assertLess(live[0]["active_ts"], now + 1)

            # status=8 实测对应 waiting_confirm（等用户确认）→ 等你回复；4/5/6 为已停止 → 待验收
            for st_code, expect in ((8, "waiting"), (4, "review"), (5, "review"), (6, "review")):
                self._write_log([{"chat_session_id": self.key, "status": st_code, "updated_at": 1798207000000}])
                tc._TRAE_STATUS_CACHE.update(at=0.0, data={})
                with patch.object(tc, "_codex_internal", return_value=set()):
                    _, _, rows = tc._extract_agentfind(now - 86400 * 7, now)
                self.assertEqual(rows[0]["status"], expect, f"status={st_code}")

    def test_card_snapshot_heals_millisecond_active_ts_and_updates_running(self):
        tid = "s:1bd42793f3f4"
        sid = "trae-cn|trae:msg1"
        state_path = self.tmp / "state.json"
        state_path.write_text(json.dumps({
            "review_since": 1798000000, "card_schema": tc.CARD_SCHEMA_VERSION,
            "overrides": {}, "manual": [],
            "cards": {tid: {"id": tid, "sid": sid, "text": "旧任务", "agent": "TraeCN",
                            "project": "Development", "session_title": "旧任务",
                            "ts": 1798188378.0, "active_ts": 1798205852446.0, "history": []}},
        }, ensure_ascii=False), encoding="utf-8")
        row = {"id": tid, "sid": sid, "text": "旧任务", "agent": "TraeCN", "project": "Development",
               "session_title": "旧任务", "status": "running", "ts": 1798188378.0,
               "active_ts": 1798210336.025, "history": []}
        now = 1798210400.0
        with patch.object(tc, "STATE_FILE", state_path), patch.object(tc.time, "time", return_value=now):
            state, current = tc.card_snapshot([row], now, True, [{"id": "agentfind", "ok": True, "_internal": set()}])
        self.assertEqual(current[tid]["status"], "running")
        self.assertEqual(state["cards"][tid]["active_ts"], 1798210336.025)
        saved = json.loads(state_path.read_text(encoding="utf-8"))
        self.assertEqual(saved["cards"][tid]["active_ts"], 1798210336.025)


    def test_live_status_ignores_stale_running_signal_after_finish(self):
        now = 1798214562.0  # 00:02:42
        # 实测：WorkBuddy AI 会话 ended 48 分钟前，desktop_signal 仍停在 60 分钟前的 running
        self.assertEqual(tc._live_status(("running", now - 3636), now - 2877, now - 3000, now), "review")
        # 信号之后还在活动（15 分钟内）→ 真在跑
        self.assertEqual(tc._live_status(("running", now - 600), now - 120, now - 300, now), "running")
        # 信号比最后活动还新 → 真在跑
        self.assertEqual(tc._live_status(("running", now - 60), now - 3600, now - 3700, now), "running")

    def test_trae_rows_merge_by_chat_key_across_days(self):
        now = 1798214562.0
        self._write_log([{"chat_session_id": self.key, "status": 5, "updated_at": 1798211492000}])
        db_path = self.tmp / "index.sqlite"
        con = sqlite3.connect(db_path)
        con.executescript(tc_sqlite_schema())
        old_file = str(self.tmp / "20261223" / f"session_memory_{self.key}.jsonl")
        new_file = str(self.tmp / "20261225" / f"session_memory_{self.key}.jsonl")
        rows = [
            ("trae-cn|trae:old", "TraeWork CN", "让世系的范围栏可以上下拉动调整高度", 1798017852.0, "20261223", old_file),
            ("trae-cn|trae:new", "TraeCN", "用户反馈历史地图中各政权疆域混乱重叠", 1798188378.0, "20261225", new_file),
        ]
        for sid, label, title, ts, day, src in rows:
            con.execute("insert into session values(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", (
                sid, "trae-cn", label, title, "D:\\Development", "Development", ts, ts, day, 1, "[]", "", src, "[]", 0))
            con.execute("insert into msg_fts(body,sid,role,ts,day,seq) values(?,?,?,?,?,?)",
                        (title, sid, "user", ts, day, "0"))
        con.commit(); con.close()
        with patch.object(tc, "AGENTFIND_DB", db_path), \
                patch.object(tc, "TRAE_CN_ROOT", self.appdata / "Trae CN"):
            tc._TRAE_STATUS_CACHE.update(at=0.0, data={})
            with patch.object(tc, "_codex_internal", return_value=set()):
                _, info, live = tc._extract_agentfind(now - 86400 * 7, now)
        self.assertEqual(len(live), 1)
        self.assertEqual(live[0]["agent"], "TraeCN")
        self.assertIn("历史地图", live[0]["text"])
        self.assertEqual(info["_trae_keys"], {"trae-cn|trae:old": self.key, "trae-cn|trae:new": self.key})

    def test_card_snapshot_dedupes_legacy_trae_cards_by_chat_key(self):
        state_path = self.tmp / "state.json"
        cards = {}
        for tid, sid, agent, ts, active in (
            ("s:5a71", "trae-cn|trae:old23", "TraeWork CN", 1798017852.0, 1798211492.344),
            ("s:1bd4", "trae-cn|trae:new25", "TraeCN", 1798188378.0, 1798211492.344),
            ("s:d281", "trae-cn|trae:old22", "TraeWork CN", 1797935653.0, 1798211492.344),
        ):
            cards[tid] = {"id": tid, "sid": sid, "text": "旧任务" + tid, "agent": agent,
                          "project": "Development", "session_title": "旧任务", "ts": ts,
                          "active_ts": active, "history": [{"text": "历史" + tid, "ts": ts}]}
        state_path.write_text(json.dumps({
            "review_since": 1798000000, "card_schema": tc.CARD_SCHEMA_VERSION,
            "overrides": {"s:5a71": {"done": True}, "s:1bd4": {"parked": True}}, "cards": cards,
        }, ensure_ascii=False), encoding="utf-8")
        row = {"id": "s:merged", "sid": "trae-cn|trae:new25", "text": "新任务", "agent": "TraeCN",
               "project": "Development", "session_title": "新任务", "status": "running",
               "ts": 1798188378.0, "active_ts": 1798211492.344, "history": [{"text": "新提问", "ts": 1798188378.0}]}
        now = 1798214600.0
        sources = [{"id": "agentfind", "ok": True, "_internal": set(), "_trae_keys": {
            "trae-cn|trae:old23": self.key, "trae-cn|trae:new25": self.key, "trae-cn|trae:old22": self.key}}]
        with patch.object(tc, "STATE_FILE", state_path), patch.object(tc.time, "time", return_value=now):
            state, current = tc.card_snapshot([row], now, True, sources)
        self.assertEqual(list(current.keys()), ["s:1bd4"])
        self.assertEqual(current["s:1bd4"]["status"], "running")
        self.assertEqual(current["s:1bd4"]["agent"], "TraeCN")
        self.assertNotIn("s:5a71", state["overrides"])
        self.assertNotIn("s:d281", state["overrides"])
        self.assertTrue(state["overrides"]["s:1bd4"]["parked"])

    def test_failed_trae_jump_never_repeats_or_reports_success(self):
        bodies = []

        class Resp:
            def __init__(self, obj):
                self.obj = obj

            def __enter__(self):
                return self

            def __exit__(self, *a):
                return False

            def read(self):
                return json.dumps(self.obj, ensure_ascii=False).encode("utf-8")

        def fake_open(req, timeout=0):
            body = json.loads(req.data.decode("utf-8"))
            bodies.append(body)
            if body.get("level") == "locate":
                return Resp({"error": "侧栏没有选中可核实的会话「中国历史沙盘地图系统」", "unverified": True})
            return Resp({"ok": True, "level": "focus", "text": "已切回原窗口，未切换会话",
                         "hint": "中国历史沙盘地图系统", "copy": ""})

        with patch.object(tc, "agentfind_base", return_value="http://127.0.0.1:8790"), \
                patch.object(tc.urllib.request, "urlopen", fake_open):
            res = tc.jump_to_agent("trae-cn|trae:new25")
        self.assertFalse(res["ok"])
        self.assertTrue(res["unverified"])
        self.assertIn("中国历史沙盘地图系统", res["error"])
        self.assertEqual([b.get("level") for b in bodies], ["locate"])

    def test_timeout_after_dispatch_never_replays(self):
        with patch.object(tc.urllib.request, "urlopen", side_effect=TimeoutError()) as send, \
                patch.object(tc, "_ensure_agentfind_service") as start:
            self.assertFalse(tc.jump_to_agent("zcode|sess_123")["ok"])
            self.assertEqual(send.call_count, 1)
            start.assert_not_called()

    def test_labels_and_unverified_result(self):
        for source, name in (("trae-cn","TraeCN"),("dsh","DeepSeek Harness"),(".catpaw","妙手"),(".qoder","Qoder")):
            self.assertEqual(tc.session_label(source+"|example", "old"),name)
        with patch.object(tc.urllib.request, "urlopen") as send:
            send.return_value.__enter__.return_value.read.return_value=b'{"ok":true,"level":"focus"}'
            res=tc.jump_to_agent("raccoon|one")
            self.assertFalse(res["ok"])
            self.assertTrue(res["unverified"])


class WorkBuddySignalTest(unittest.TestCase):
    def test_acp_terminal_state_is_complete(self):
        t1, t2 = 1798210000.0, 1798211685.816
        sig = af.desktop_signal((t1, "running", "", ""),
                                {"type": "acp-terminal-state", "stopReason": "end_turn"}, t2)
        self.assertEqual(sig[:2], (t2, "complete"))


class AgentFindAutoStartTest(unittest.TestCase):
    def test_jump_autostarts_service_on_connection_refused(self):
        calls = []

        class Resp:
            def __enter__(self): return self
            def __exit__(self, *a): return False
            def read(self):
                return json.dumps({"ok": True, "level": "chat", "text": "已跳回"}).encode("utf-8")

        state = {"attempts": 0}

        def fake_urlopen(req, timeout=0):
            state["attempts"] += 1
            if state["attempts"] == 1:
                raise tc.urllib.error.URLError(OSError(10061, "refused"))
            return Resp()

        with patch.object(tc.urllib.request, "urlopen", fake_urlopen), \
                patch.object(tc, "_ensure_agentfind_service", return_value=True) as m_ensure:
            res = tc.jump_to_agent(".workbuddy|985d6e5a-bf68-41ab-90d8-4e7f80ad7ca8")
        self.assertTrue(res["ok"], res)
        self.assertEqual(state["attempts"], 2)
        m_ensure.assert_called_once()

    def test_failed_autostart_returns_original_error(self):
        def fake_urlopen(req, timeout=0):
            raise tc.urllib.error.URLError(OSError(10061, "refused"))
        with patch.object(tc.urllib.request, "urlopen", fake_urlopen), \
                patch.object(tc, "_ensure_agentfind_service", return_value=False):
            res = tc.jump_to_agent(".workbuddy|985d6e5a-bf68-41ab-90d8-4e7f80ad7ca8")
        self.assertFalse(res["ok"])
        self.assertIn("服务未响应", res["error"])


class RaccoonRestoreTest(unittest.TestCase):
    class FakeU:
        def __init__(self, visible):
            self.visible = visible
            self.show_calls = []
        def IsWindowVisible(self, _w):
            return 1 if self.visible else 0
        def ShowWindow(self, w, cmd):
            self.show_calls.append(cmd)
            return 1

    def test_hidden_window_restored_only_by_app_itself_never_showwindow(self):
        u = self.FakeU(visible=False)
        def fake_launch(source):
            self.assertEqual(source, "raccoon")
            u.visible = True
        with patch.object(af, "launch_desktop", side_effect=fake_launch) as m_launch, \
                patch.object(af.time, "sleep", lambda _s: None):
            ok = af.restore_raccoon_window(u, 1234)
        self.assertTrue(ok)
        self.assertTrue(u.visible)
        self.assertEqual(u.show_calls, [], "must NEVER SW_SHOW hidden raccoon window externally")
        self.assertEqual(m_launch.call_count, 1)

    def test_visible_window_untouched(self):
        u = self.FakeU(visible=True)
        with patch.object(af, "launch_desktop") as m_launch:
            ok = af.restore_raccoon_window(u, 1234)
        self.assertTrue(ok)
        self.assertEqual(u.show_calls, [])
        m_launch.assert_not_called()


def tc_sqlite_schema():
    return (
        "create table session(sid text primary key, source text, label text, title text, project text, "
        "project_name text, started real, ended real, day text, n_msg integer, models text, branch text, "
        "src_file text, artifacts text, auto integer not null default 0);"
        "create table desktop_signal(sid text primary key, ts real not null, kind text not null, summary text, call_id text);"
        "create virtual table msg_fts using fts5(body, sid unindexed, role unindexed, ts unindexed, day unindexed, seq unindexed);"
    )


if __name__ == "__main__":
    unittest.main(verbosity=2)
