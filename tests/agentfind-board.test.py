import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'src-tauri/scripts'))
import agentfind as af

UUID = '12345678-1234-1234-1234-123456789abc'


class Board(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.row_factory = sqlite3.Row
        self.db.execute('create table session(sid primary key, source, project, src_file)')

    def add(self, source, raw=UUID, path=''):
        sid = source + '|' + raw
        self.db.execute('insert into session values(?,?,?,?)', (sid, source, '', path))
        return sid

    def test_distinct_desktop_protocols(self):
        for source, link in [('.workbuddy', 'workbuddy://chat/'), ('.workbuddy-ai', 'workbuddy-ai://chat/'),
                             ('.qoder-cn', 'qoder-cn://chat/open?sessionId='),
                             ('.qoder', 'qoder://chat/open?sessionId='),
                             ('codex', 'codex://threads/'), ('raccoon', 'raccoon-work://local-agent?id=')]:
            with self.subTest(source=source), patch.object(af.os, 'startfile', create=True) as start, \
                    patch.object(af, 'route_data', return_value={UUID: (), 'codex': 'codex://threads/{sid}'}):
                result = af.open_session(self.db, self.add(source), 'chat')
                self.assertEqual(result['level'], 'chat')
                start.assert_called_once_with(link + UUID)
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
                af.open_session(self.db, self.add('.qwenworkcn','s'), 'chat')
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
