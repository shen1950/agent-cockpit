"""Offline regression for the boundary between an accepted task and a new request."""
import sqlite3
import sys
import tempfile
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src-tauri/scripts/task-card"))
import app

now = 1800000000
with tempfile.TemporaryDirectory() as tmp, patch.object(app, "agentfind_base", return_value=""), \
     patch.object(app, "_extract_agenthub", return_value=([], [], {"id":"dispatch"}, {"id":"memory"})), \
     patch.object(app, "_trae_statuses", return_value={}) as trae, \
     patch.object(app.time,"time", side_effect=lambda:now):
    app.STATE_FILE = Path(tmp)/"state.json"
    app.CODEX_HOME = Path(tmp)
    app.AGENTFIND_DB = Path(tmp)/"index.sqlite"
    with closing(sqlite3.connect(app.AGENTFIND_DB)) as db:
        db.executescript("""
          create table session(sid,source,label,title,project_name,started,ended,auto,src_file);
          create table desktop_signal(sid,ts,kind);
          create table msg_fts(sid,role,seq,body,ts);
        """)
        sid = 'workbuddy|sample'
        db.execute('insert into session values (?,?,?,?,?,?,?,?,?)',
                   (sid,'workbuddy','WorkBuddy','任务验收与恢复','测试',now-360,now-100,0,''))
        def prompt(seq,body,ts):
            db.execute("insert into msg_fts values (?, 'user', ?, ?, ?)",(sid,seq,body,ts))
            db.commit()
        def live():
            return app.live_payload(force=True)['tasks']
        prompt(1,'请帮我核对导出记录中的任务数量', now-300)
        tid = live()[0]['id']
        def mark(op):
            assert app.apply_action({'op':op,'id':tid})['ok']
        mark('pin')
        mark('done')
        accepted = now
        now += 120
        db.execute('update session set title=?,ended=?',('修改后的会话标题',now))
        db.execute("insert into desktop_signal values (?,?,'running')",(sid,now))
        prompt(2,'请帮我整理之前的旧数据',accepted-1)
        prompt(3,'好的',now)
        assert not live()
        prompt(4,'请帮我修复任务卡片的行距问题',now+86400)
        assert not live()
        db.execute('delete from msg_fts where seq=4')
        db.commit()
        prompt(4,'请帮我修复任务卡片的行距问题',now)
        assert app.build_payload(0,force=True)['stats']['pending']==1
        items = live()
        assert len(items)==1 and items[0]['id']==tid and items[0]['pinned']
        assert '行距' in items[0]['text'] and len(items[0]['history'])>=2
        assert app.load_state()['overrides'][tid]['done_at']==accepted
        now += 60
        mark('done')
        assert not live()
        now += 60
        assert not live() and app.build_payload(0)['stats']['done']==1
        mark('undone')
        mark('ignore')
        now += 60
        prompt(5,'帮我新增一个项目搜索功能',now)
        assert not live()
        assert app.build_payload(0)['stats']['ignored']==1
        print("PASS new user request reopens same card, prior activity, future index dates and ignored conversations stay closed")
        mark('unignore')
        key = 'a'*24
        db.execute('insert into session values (?,?,?,?,?,?,?,?,?)',
                   ('trae-cn|a','trae-cn','TraeWork CN','卡片任务验收','测试',now-200,now-40,0,
                    'session_memory_'+key+'.jsonl'))
        db.execute("insert into msg_fts values ('trae-cn|a','user',1,'请帮我检查卡片的拉伸效果',?)",(now-180,))
        db.execute("update desktop_signal set kind='running',ts=?",(now,))
        db.commit()
        trae.return_value = {key:(3,now)}
        assert app.build_payload(0,force=True)['stats']['active']==2
        with patch.object(app,'_extract_agentfind',side_effect=AssertionError('unexpected full scan')):
            now += 4
            db.execute("update desktop_signal set kind='complete',ts=?",(now,))
            db.commit()
            trae.return_value = {key:(5,now-30)}
            wall = app.build_payload(0)
            assert wall['stats']['review']==2
            assert all(t['status']=='review' for t in app.live_payload()['tasks'])
            now += 4
            trae.return_value = {key:(8,now)}
            assert app.build_payload(0)['stats']['waiting']==1
            assert len(app.live_payload()['tasks'])==2
        print('PASS cached WorkBuddy and TraeCN updates, including a completion with an older timestamp')
