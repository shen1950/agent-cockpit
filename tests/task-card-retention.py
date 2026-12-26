"""使用临时索引与卡片目录，禁止读写用户任务。"""
import json
import sqlite3
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src-tauri/scripts/task-card"))
import app

now = 1800000000
with tempfile.TemporaryDirectory() as tmp, patch.object(app, "agentfind_base", return_value=""), \
     patch.object(app, "_extract_agenthub", return_value=([], [], {"id":"dispatch"}, {"id":"memory"})), \
     patch.object(app.time, "time", side_effect=lambda: now):
    app.STATE_FILE = Path(tmp) / "state.json"
    app.CODEX_HOME = Path(tmp)
    app.AGENTFIND_DB = Path(tmp) / "index.sqlite"
    db = sqlite3.connect(app.AGENTFIND_DB)
    db.executescript("""
        CREATE TABLE session(sid, source, label, title, project_name, started, ended, auto, src_file);
        CREATE TABLE desktop_signal(sid, ts, kind);
        CREATE TABLE msg_fts(sid, role, seq, body, ts);
    """)
    def add(sid, age, signal=None):
        ts = now - age
        db.execute("INSERT INTO session VALUES (?,?,?,?,?,?,?,?,?)",
                   (sid,"antigravity","Antigravity","会话名称" + sid,"项目",ts,ts,0,""))
        db.execute("INSERT INTO msg_fts VALUES (?,?,?,?,?)",
                   (sid,"user",1,"请帮我排查会话连接和用量记录",ts))
        if signal:
            db.execute("INSERT INTO desktop_signal VALUES (?,?,?)",(sid,ts,signal))
        db.commit()

    def read():
        return {t["sid"]: t for t in app.live_payload(force=True)["tasks"]}

    add("usage", 23*60)
    add("connect", 23*60)
    add("run", 60)
    add("finish", 60, "complete")
    add("question", 70*3600, "choice")
    add("archive", 2*86400)
    add("handled", 1200)
    old_id = app._make_id("session","handled","请帮我排查会话连接和用量记录")
    app.STATE_FILE.write_text(json.dumps({"overrides": {old_id: {"done": True}}, "manual":[]}))
    tasks = read()
    assert set(tasks) == {"usage","connect","run","finish","question"}, tasks
    assert tasks["usage"]["status"] == tasks["connect"]["status"] == "review"
    assert tasks["run"]["status"] == "running" and tasks["finish"]["status"] == "review"
    assert tasks["question"]["status"] == "waiting"
    assert all(t["jumpable"] for t in tasks.values())
    with patch.object(app, "save_state") as write:
        assert read() == tasks
        write.assert_not_called()
    def act(sid, op, when=None):
        return app.apply_action({"op":op, "id":tasks[sid]["id"], "when":when})["ok"]

    def ordered():
        return list(read())

    assert act("usage","pin")
    assert ordered()[0]=="usage"
    assert not act("usage","snooze","invalid")
    assert act("usage","snooze","30m")
    assert ordered()[-1]=="usage"
    wall=app.build_payload(0)
    assert wall["stats"]["later"]==wall["stats"]["starred"]==1
    snoozed=next(t for t in wall["tasks"] if t["session_sid"]=="usage")
    assert snoozed["snooze_until"]==now+1800 and snoozed["pinned"]
    assert snoozed["status"]=="review"
    app._CACHE.update(at=0, tasks=[], live=[], sources=[])
    assert ordered()[-1]=="usage"
    now+=1800
    assert ordered()[0]=="usage" and not read()["usage"]["snooze_until"]
    assert act("usage","snooze","2h")
    assert read()["usage"]["snooze_until"]==now+7200
    assert act("usage","unpin") and ordered()[-1]=="usage"
    assert act("usage","resume") and not read()["usage"]["snooze_until"]
    assert act("question","snooze","tomorrow")
    tomorrow=app.datetime.fromtimestamp(read()["question"]["snooze_until"])
    assert (tomorrow.hour, tomorrow.minute)==(9,0)
    assert tomorrow.date()==app.datetime.fromtimestamp(now).date()+app.timedelta(days=1)
    assert read()["question"]["status"]=="waiting"
    assert act("question","resume")
    assert act("connect","snooze","2h")
    assert act("connect","done") and not act("connect","snooze","30m")
    assert act("connect","undone") and not read()["connect"]["snooze_until"]
    print("PASS starred, snooze, early resume, expiration, restart, finish")
    now += 4*3600
    assert all(t["status"]=="review" for t in read().values())
    now += 4*86400
    add("missed", 3*86400)
    assert "missed" in read()
    for sid, op in (("connect","done"), ("usage","ignore")):
        assert app.apply_action({"op":op, "id": tasks[sid]["id"]})["ok"]
    assert not {"connect","usage"} & read().keys()
    assert act("run","park") and ordered()[-1]=="run"
    assert read()["run"]["parked"] and not read()["run"]["snooze_until"]
    assert app.build_payload(0)["stats"]["parked"]==1
    now += 100*86400
    db.close()
    app._CACHE.update(at=0, tasks=[], live=[], sources=[])
    assert set(read()) == {"run","finish","question","missed"}
    assert ordered()[-1]=="run" and read()["run"]["parked"]
    assert act("run","snooze","30m") and not read()["run"]["parked"]
    assert act("run","park") and act("run","resume")
    assert not read()["run"]["parked"] and not read()["run"]["snooze_until"]
    assert act("run","park") and act("run","done") and act("run","undone")
    assert not read()["run"]["parked"]
    print("PASS parked tasks survive restart, 100 days and resume")
    wall = app.build_payload(0)
    assert any(t["done"] and t["session_sid"]=="connect" for t in wall["tasks"])
    assert any(t["ignored"] and t["session_sid"]=="usage" for t in wall["tasks"])
    for sid, op in (("connect","undone"), ("usage","unignore")):
        assert app.apply_action({"op":op, "id": tasks[sid]["id"]})["ok"]
    assert {"connect","usage"} <= read().keys()
    db = sqlite3.connect(app.AGENTFIND_DB)
    for sid in ("codex|main","codex|child","codex|side","codex|same","codex|boundary","codex|other"):
        add(sid, 15)
    db.execute("update session set source='codex',label='Codex',title='一个主会话的标题' where sid like 'codex|%'")
    db.execute("update msg_fts set body='Side conversation boundary. Everything before this boundary is inherited' where sid='codex|boundary'")
    db.commit()
    assert "codex|child" in read() and "codex|boundary" not in read()
    with sqlite3.connect(Path(tmp)/"state_5.sqlite") as cs:
        cs.executescript("""
            create table threads(id,thread_source,attached_thread_parent_id,source);
            create table thread_spawn_edges(child_thread_id,parent_thread_id);
            insert into threads values ('main','user',null,'vscode'),('side','user','main','vscode'),
            ('other','subagent',null,'{}');
            insert into thread_spawn_edges values('child','main');
        """)
    cs.close()
    expected = {"codex|main","codex|same"}
    assert {sid for sid in read() if sid.startswith("codex|")}==expected
    for days in (0,7):
        wall=app.build_payload(days)
        json.dumps(wall)
        assert {x["session_sid"] for x in wall["tasks"] if x["session_sid"].startswith("codex|")}==expected
    assert any(t.get("internal") for t in app.load_state()["cards"].values())
    print("PASS child, side, boundary, previous snapshots and same-title independent threads")
    db.close()
    app.AGENTFIND_DB = Path(tmp)/"missing.sqlite"
    assert app.live_payload(force=True)["index_error"] and len(read()) == 8
    app.STATE_FILE.write_text("{")
    try:
        read()
    except ValueError:
        assert app.STATE_FILE.read_text()=="{"
    else:
        raise AssertionError("损坏的记录不应被覆盖")
    print("PASS retention, prior decisions, offline gap, missing index, restart, restore and damaged state")
