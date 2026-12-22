import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch, Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'src-tauri/scripts'))
import agentfind as af

real_launch=af.launch_desktop
UUID = '12345678-1234-1234-1234-123456789abc'


class Board(unittest.TestCase):
    def setUp(self):
        clients = patch.object(af, 'desktop_client', return_value=None)
        self.client = clients.start()
        self.addCleanup(clients.stop)
        launches=patch.object(af,'launch_desktop',side_effect=AssertionError('unexpected desktop launch'))
        launches.start()
        self.addCleanup(launches.stop)
        running=patch.object(af,'client_running',return_value=False)
        self.running=running.start()
        self.addCleanup(running.stop)
        cooldown=patch.dict(af._LAST_START,clear=True)
        cooldown.start()
        self.addCleanup(cooldown.stop)
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.row_factory = sqlite3.Row
        self.db.execute('create table session(sid primary key, source, project, src_file, title)')

    def add(self, source, raw=UUID, path=''):
        sid = source + '|' + raw
        self.db.execute('insert into session values(?,?,?,?,?)', (sid, source, '', path, 'Test history'))
        return sid

    def test_no_duplicate_codex_window(self):
        with patch.object(af,'launch_desktop') as launch, patch.object(
                af,'route_data',return_value={'codex':'codex://threads/{sid}'}):
            sid=self.add('codex')
            self.assertTrue(af.open_session(self.db,sid,'chat')['ok'])
            launch.assert_called_once_with('codex','codex://threads/'+UUID)
            self.assertIn('error',af.open_session(self.db,sid,'chat'))
            launch.reset_mock()
            self.client.return_value=Mock(side_effect=ValueError('not delivered'))
            self.assertIn('error',af.open_session(self.db,sid,'chat'))
            launch.assert_not_called()

    def test_running_without_hwnd_and_timeout_do_not_duplicate(self):
        sid=self.add('codex')
        self.running.return_value=True
        with patch.object(af.time,'sleep'):
            self.assertIn('error',af.open_session(self.db,sid,'chat'))
        self.running.return_value=False
        with patch.object(af,'launch_desktop',side_effect=ValueError('timeout')) as launch:
            for _ in range(2):
                self.assertIn('error',af.open_session(self.db,sid,'chat'))
            launch.assert_called_once()

    def test_trae_summary_ids_and_dates(self):
        key='abcd'*6
        path='session_memory_'+key+'.jsonl'
        self.assertEqual(af.trae_id('D:/memory/'+path),key)
        self.assertFalse(af.trae_id('topics.md'))
        rows=[dict(source='trae-cn',resume_id=key,n_msg=1,hits=1,sid=str(i),started=i,ended=i) for i in (4,1,5)]
        self.assertEqual(af.merge_trae(rows),[dict(source='trae-cn',resume_id=key,n_msg=3,hits=3,sid='4',started=1,ended=5)])
        client=self.client.return_value=Mock()
        sid=self.add('trae-cn','trae:message-id',path)
        with patch.object(af,'trae_titles',return_value={key:'Meeting history'}), patch.object(af,'select_history',return_value=False) as select:
            result=af.open_session(self.db,sid,'focus')
            self.assertEqual(result['resume_id'],key)
            select.assert_called_once_with(client,'Meeting history','trae-cn',key)

    def test_zcode_desktop_by_default_never_opens_terminal(self):
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/'db.sqlite'
            db=sqlite3.connect(path)
            db.executescript("""
                create table session(id,title,task_type,parent_id,time_deleted,time_archived);
                insert into session values('sess_main','TieZ-Guling 项目','interactive',null,null,null);
                insert into session values('sess_sub','sub','subagent_child','sess_main',null,null);
                insert into session values('sess_side','side','selection_side_chat','sess_sub',null,null);
                insert into session values('sess_fork','fork task','fork','sess_main',null,null);
            """)
            sid=self.add('zcode','sess_side',str(path))
            client=self.client.return_value=Mock()
            with patch.object(af,'select_history',return_value=True) as select, patch.object(af.subprocess,'Popen') as launch:
                self.assertEqual(af.opener_for('zcode',sid)['level'],'focus')
                self.assertIn('上级会话',af.open_session(self.db,sid,'focus')['text'])
                select.assert_called_once_with(client,'TieZ-Guling 项目','zcode','sess_main')
                self.assertEqual(af.zcode_history(str(path),'sess_fork')[0],'sess_fork')
                db.execute("insert into session values('sess_other','TieZ-Guling 项目','interactive',null,null,null)")
                db.commit()
                self.assertIn('hint',af.open_session(self.db,sid,'focus'))
                select.assert_called_once()
                launch.assert_not_called()
            db.close()

    def test_focus_cold_start_and_no_file_fallback(self):
        for source in ['raccoon','antigravity','dsh','doubao','astudio','trae-cn','zcode','opencode']:
            with self.subTest(source=source), patch.object(af,'launch_desktop') as launch, \
                    patch.object(af,'select_history',return_value=False),patch.object(af.time,'sleep'):
                client=Mock()
                self.client.side_effect=[None,client]
                sid=self.add(source)
                self.assertEqual(af.opener_for(source,sid)['level'],'focus')
                result=af.open_session(self.db,sid,'focus')
                self.assertIn('hint',result)
                launch.assert_called_once_with(source,None)
                client.assert_called_once_with()

    def test_dsh_legacy_label_and_new_title(self):
        self.assertEqual(af.display_label(dict(source='dsh',label='DeepSeek DSH')),'DeepSeek Harness')
        with tempfile.TemporaryDirectory() as folder, patch.object(af,'HOME',Path(folder)):
            cache=Path(folder)/'.dsh/storages/session_projcache/sessions'
            cache.mkdir(parents=True)
            (cache/(UUID+'.json')).write_text('{"record":{"rows":{"title":{"val":"新标题"}}}}',encoding='utf8')
            sid=self.add('dsh')
            client=self.client.return_value=Mock()
            with patch.object(af,'select_history',return_value=True) as select:
                self.assertTrue(af.open_session(self.db,sid,'focus')['ok'])
                select.assert_called_once_with(client,'新标题','dsh',UUID)

    def test_invalid_protocol_is_never_launched(self):
        for url in ['file:///C:/x','codex://threads/x" --flag','cmd://bad']:
            with self.assertRaises(ValueError):
                real_launch('codex',url)

    def test_trae_scopes_and_optional_ide(self):
        key='f'*24
        rows=[dict(source='trae-cn',project=proj,resume_id=key,n_msg=1,hits=1) for proj in ['A','B']]
        self.assertEqual(len(af.merge_trae(rows)),2)
        path='session_memory_'+key+'.jsonl'
        with patch.object(af,'trae_titles',return_value={key:None}):
            self.assertNotIn('resume_id',af.with_trae_fields(dict(source='trae-cn',src_file=path)))
        with patch.object(af,'trae_titles',return_value={key:'Sample title'}), \
                patch.object(af,'_TRAE_TITLES',(0,{},{key:'123'})), \
                patch.object(af,'launch_desktop') as launch:
            sid=self.add('trae-cn','trae:item',path)
            self.assertIn('error',af.open_session(self.db,sid,'trae-ide'))
            launch.assert_not_called()
            self.assertTrue(af.trae_ide_url(key).endswith('session_id='+key))
            self.assertIsNone(af.trae_ide_url(key+'&extra=1'))

    def test_distinct_desktop_protocols(self):
        for source, link in [('.workbuddy', 'workbuddy://chat/'), ('.workbuddy-ai', 'workbuddy-ai://chat/'),
                             ('.qoder-cn', 'qoder-cn://chat/open?sessionId='),
                             ('.qoder', 'qoder://chat/open?sessionId='),
                             ('codex', 'codex://threads/')]:
            with self.subTest(source=source), patch.object(af,'launch_desktop') as start, \
                    patch.object(af, 'route_data', return_value={UUID: (), 'codex': 'codex://threads/{sid}'}):
                client=self.client.return_value=Mock()
                result = af.open_session(self.db, self.add(source), 'chat')
                self.assertEqual(result['level'], 'chat')
                client.assert_called_once_with(link + UUID)
                start.assert_not_called()
        self.assertEqual(af.opener_for('.workbuddy-ai', '.workbuddy-ai|trae-pin-abc')['level'], 'file')

    def test_ambiguous_and_missing(self):
        with tempfile.TemporaryDirectory() as d:
            folder = Path(d) / 'QwenWorkCN/data'
            folder.mkdir(parents=True)
            db = sqlite3.connect(folder / 'agents.db')
            db.execute('create table sub_chats(session_id,chat_id,id)')
            db.executemany('insert into sub_chats values(?,?,?)',
                           [('s','a&b','c'), ('busy','a','x'), ('busy','a','y')])
            db.commit()
            db.close()
            targets = af.chat_targets(Path(d), '.qwenworkcn')
            with patch.object(af, 'route_data', return_value=targets), \
                    patch.object(af,'launch_desktop') as start:
                for raw in ('busy','missing'):
                    sid = self.add('.qwenworkcn', raw)
                    self.assertIn('error', af.open_session(self.db, sid, 'chat'))
                    self.assertEqual(af.opener_for('.qwenworkcn', sid)['level'], 'app')
                sid=self.add('.qwenworkcn','s')
                self.assertTrue(af.open_session(self.db,sid,'chat')['ok'])
                start.assert_called_once_with('.qwenworkcn','qwenwork-cn://notification-click?chatId=a%26b&subChatId=c')

    def test_terminal_argv_and_stale_session(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'test.db'
            db = sqlite3.connect(path)
            db.execute('create table session(id)')
            db.execute("insert into session values('ses_test')")
            db.commit()
            db.close()
            with patch.object(af,'route_data',return_value={'opencode':('cli.exe','--session','{sid}')}), \
                    patch.object(af.subprocess,'Popen') as popen:
                for raw in ['ses_none', 'ses_test&who', '--help']:
                    self.assertIn('error', af.open_session(self.db, self.add('opencode',raw,str(path)), 'terminal'))
                self.assertIn('error', af.open_session(self.db, 'opencode|missing'))
                sid = self.add('opencode','ses_test',str(path))
                self.assertEqual(af.open_session(self.db, sid, 'terminal')['level'], 'terminal')
                popen.assert_called_once()
                self.assertEqual(popen.call_args.args[0], ['cli.exe','--session','ses_test'])

    def test_wal_updates_and_failure_do_not_look_like_empty_history(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'db.sqlite'
            db = sqlite3.connect(path)
            try:
                db.executescript("""
                    pragma journal_mode=wal;
                    create table session(id,title,directory,time_created,time_updated);
                    create table message(id,session_id,time_created,data);
                    create table part(message_id,data);
                """)
                before = af.file_sig(path)
                db.executescript("""
                    insert into session values('s','demo','',1,2);
                    insert into message values('m','s',1,'{"role":"user"}');
                    insert into part values('m','{"type":"text","text":"hello"}');
                """)
                self.assertNotEqual(af.file_sig(path), before)
                self.assertEqual([r.sid for r in af.parse_opencode_db(path)], ['s'])
                db.execute('drop table part')
                with self.assertRaises(sqlite3.Error):
                    af.parse_opencode_db(path)
            finally:
                db.close()

    def test_snippets_point_to_real_turn_and_escape_markup(self):
        self.db.execute("create virtual table msg_fts using fts5(body,sid unindexed,role unindexed,ts unindexed,day unindexed,seq unindexed,tokenize='trigram')")
        for seq in range(1,11):
            self.db.execute("insert into msg_fts values(?,?,?,?,?,?)",
                            ('<img> 编辑侧导菜单 设置', 's', 'user' if seq==1 else 'tool', seq,'',seq))
        for term in ['设置','编辑侧导菜单']:
            best = af.fetch_snippets(self.db,[term],['s'])['s'][0]
            self.assertEqual(best['seq'], 1)
            self.assertNotIn('<img>',best['html'])
            self.assertIn('<b>',best['html'])


if __name__ == '__main__':
    unittest.main()
