import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch, Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'src-tauri/scripts'))
import agentfind as af

UUID = '12345678-1234-1234-1234-123456789abc'


class Board(unittest.TestCase):
    def setUp(self):
        clients = patch.object(af, 'desktop_client', return_value=None)
        self.client = clients.start()
        self.addCleanup(clients.stop)
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.row_factory = sqlite3.Row
        self.db.execute('create table session(sid primary key, source, project, src_file, title)')

    def add(self, source, raw=UUID, path=''):
        sid = source + '|' + raw
        self.db.execute('insert into session values(?,?,?,?,?)', (sid, source, '', path, 'Test history'))
        return sid

    def test_no_duplicate_codex_window(self):
        with patch.object(af.os,'startfile',create=True) as launch, patch.object(
                af,'route_data',return_value={'codex':'codex://threads/{sid}'}):
            sid=self.add('codex')
            self.assertIn('error',af.open_session(self.db,sid,'chat'))
            self.client.return_value=Mock(side_effect=ValueError('not delivered'))
            self.assertIn('error',af.open_session(self.db,sid,'chat'))
            launch.assert_not_called()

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
            select.assert_called_once_with(client,'Meeting history')

    def test_zcode_desktop_by_default_never_opens_terminal(self):
        sid=self.add('zcode','sess_'+UUID)
        self.client.return_value=Mock()
        with patch.object(af,'select_history',return_value=True) as select, patch.object(af.subprocess,'Popen') as launch:
            self.assertEqual(af.opener_for('zcode',sid)['level'],'focus')
            self.assertEqual(af.open_session(self.db,sid,'focus')['level'],'focus')
            select.assert_called_once()
            self.add('zcode','sess_other')
            self.assertIn('hint',af.open_session(self.db,sid,'focus'))
            select.assert_called_once()
            launch.assert_not_called()

    def test_trae_scopes_and_optional_ide(self):
        key='f'*24
        rows=[dict(source='trae-cn',project=proj,resume_id=key,n_msg=1,hits=1) for proj in ['A','B']]
        self.assertEqual(len(af.merge_trae(rows)),2)
        path='session_memory_'+key+'.jsonl'
        with patch.object(af,'trae_titles',return_value={key:None}):
            self.assertNotIn('resume_id',af.with_trae_fields(dict(source='trae-cn',src_file=path)))
        with patch.object(af,'trae_titles',return_value={key:'Sample title'}), \
                patch.object(af,'_TRAE_TITLES',(0,{},{key:'123'})), \
                patch.object(af.os,'startfile',create=True) as launch:
            sid=self.add('trae-cn','trae:item',path)
            self.assertIn('error',af.open_session(self.db,sid,'trae-ide'))
            launch.assert_not_called()
            self.assertTrue(af.trae_ide_url(key).endswith('session_id='+key))
            self.assertIsNone(af.trae_ide_url(key+'&extra=1'))

    def test_distinct_desktop_protocols(self):
        for source, link in [('.workbuddy', 'workbuddy://chat/'), ('.workbuddy-ai', 'workbuddy-ai://chat/'),
                             ('.qoder-cn', 'qoder-cn://chat/open?sessionId='),
                             ('.qoder', 'qoder://chat/open?sessionId='),
                             ('codex', 'codex://threads/'), ('raccoon', 'raccoon-work://local-agent?id=')]:
            with self.subTest(source=source), patch.object(af.os, 'startfile', create=True) as start, \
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
                    patch.object(af.os, 'startfile', create=True) as start:
                for raw in ('busy','missing'):
                    sid = self.add('.qwenworkcn', raw)
                    self.assertIn('error', af.open_session(self.db, sid, 'chat'))
                    self.assertEqual(af.opener_for('.qwenworkcn', sid)['level'], 'app')
                sid=self.add('.qwenworkcn','s')
                self.assertTrue(af.open_session(self.db,sid,'chat')['can_start'])
                start.assert_not_called()
                af.open_session(self.db,sid,'chat',allow_start=True)
                start.assert_called_once_with('qwenwork-cn://notification-click?chatId=a%26b&subChatId=c')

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
