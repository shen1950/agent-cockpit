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

    def test_shared_codex_prefers_visible_then_z_order(self):
        user=Mock()
        user.IsWindowVisible.side_effect=lambda h:h.value!=3
        user.IsIconic.side_effect=lambda h:h.value==1
        found={i:(i,100+i,'app') for i in [3,1,2,4]}
        with patch.object(af,'codex_shared_profiles',return_value={101,102,103,104}) as shared:
            self.assertEqual(af.codex_window(user,found),found[2])
            shared.return_value={101,103}
            self.assertEqual(af.codex_window(user,found),found[1])
            shared.return_value=set()
            with self.assertRaises(ValueError):
                af.codex_window(user,found)

    def test_board_labels_and_all_locator_actions(self):
        for source,label in (('.catpaw','妙手'),('trae-cn','TraeCN'),('.qoder','Qoder'),('dsh','DeepSeek Harness')):
            self.assertEqual(af.display_label({'source':source,'label':'stale'}),label)
        for source in ('raccoon','astudio','opencode','.catpaw','doubao','trae-cn','zcode','dsh'):
            sid=self.add(source)
            data=af.with_trae_fields(dict(source=source,open_level=af.opener_for(source,sid)['level'],
                sid=sid,src_file='',title='Test'))
            self.assertEqual(data['open_level'],'focus' if source=='raccoon' else 'locate',source)

    def test_card_and_board_use_same_sidebar_policy(self):
        with patch.object(af,'open_sidebar',return_value={'ok':True,'verified':True}) as locate:
            self.client.return_value=Mock()
            for src in ['zcode','dsh','astudio','opencode','doubao','.catpaw','trae-cn']:
                sid=self.add(src)
                for level in (None,'locate'):
                    with self.subTest(source=src, level=level):
                        locate.reset_mock()
                        self.assertTrue(af.open_session(self.db,sid,level)['verified'])
                        locate.assert_called_once_with(self.db,src,sid,self.client.return_value)

    def test_raccoon_never_clicks_even_for_stale_board(self):
        sid=self.add('raccoon')
        self.client.return_value=Mock(return_value='已切回原窗口')
        with patch.object(af,'open_sidebar',side_effect=AssertionError('unsafe sidebar')), \
                patch.object(af,'run_window_helper',side_effect=AssertionError('no mouse or UIA')):
            for level in (None,'focus','locate'):
                result=af.open_session(self.db,sid,level)
                self.assertEqual(result['level'],'focus')
                self.assertTrue(result['unverified'])
                self.assertFalse(af.locate_sidebar(self.client.return_value,'raccoon',(UUID,'A',False)))

    def test_trae_status_event_title_does_not_depend_on_json_order(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(af.os.environ,APPDATA=tmp), \
                patch.object(af,'_TRAE_TITLES',(0,{},{})), patch.object(af,'trae_observed',return_value={}):
            folder=Path(tmp)/'Trae CN/logs/1/window1'
            folder.mkdir(parents=True)
            key='a'*24
            event=dict(status=3,title='两天的同一个项目',user_id='42',chat_session_id=key)
            (folder/'renderer.log').write_text('Handle event: session_updated '+af.json.dumps(event),encoding='utf8')
            self.assertEqual(af.trae_titles().get(key),event['title'])
            self.assertEqual(af._TRAE_TITLES[2][key],'42')

    def test_no_automatic_copy_or_misleading_selection(self):
        for src in ('.catpaw','doubao'):
            sid=self.add(src)
            self.assertEqual(af.sidebar_target(self.db,src,sid),(UUID,'Test history',False))
            self.add(src,'other')
            self.assertIsNone(af.sidebar_target(self.db,src,sid))
        self.client.return_value=Mock(side_effect=ValueError('窗口已关闭'))
        self.assertEqual(af.open_session(self.db,sid,'focus')['error'],'窗口已关闭')

    def test_astudio_projection_and_hidden_lifecycle(self):
        with tempfile.TemporaryDirectory() as tmp:
            base=Path(tmp)
            (base/'userdata').mkdir()
            path=base/'acode-home-overlay/sessions/2026/12/06/file.jsonl'
            d=sqlite3.connect(base/'userdata/state.sqlite')
            d.executescript("""
                create table provider_session_runtime(thread_id,resume_cursor_json);
                create table projection_threads(thread_id,title,deleted_at,archived_at);
                insert into provider_session_runtime values('native','{"threadId":"rollout"}');
                insert into projection_threads values('native','真实的桌面标题',null,null);
            """)
            d.close()
            sid=self.add('astudio','rollout',str(path))
            self.assertEqual(af.sidebar_target(self.db,'astudio',sid),('native','真实的桌面标题',False))
            self.assertIsNone(af.astudio_target(path,'wrong'))
            hidden=self.client.return_value=Mock(pid=6)
            hidden.ready.side_effect=[False,True,True,True]
            hidden.visible.side_effect=[False,True,True]
            with patch.object(af,'locate_sidebar',return_value=True),patch.object(af.time,'sleep'):
                self.assertTrue(af.open_session(self.db,sid,'locate')['verified'])
                hidden.assert_called_once_with()

    def test_astudio_without_window_uses_own_activation_once(self):
        sid=self.add('astudio')
        self.running.return_value=True
        with patch.object(af,'launch_desktop') as launch,patch.object(af.time,'sleep'):
            for _ in range(2):
                self.assertIn('error',af.open_session(self.db,sid,'locate'))
            launch.assert_called_once_with('astudio',None)

    def test_zcode_activation_uses_correct_pid_and_last_record(self):
        with tempfile.TemporaryDirectory() as tmp,patch.object(af,'HOME',Path(tmp)):
            folder=Path(tmp)/'.zcode/v2/logs'
            folder.mkdir(parents=True)
            log=folder/(af.datetime.now().strftime('%Y-%m-%d')+'.log')
            def line(pid,c):
                return f'[pid:{pid}] [renderer] v4 conversation subscription activated sess_{c*36}\\n'
            log.write_text(line(25,'a')+line(25,'b')+line(125,'c'),encoding='utf8')
            self.assertEqual(af.zcode_activation(25),'sess_'+'b'*36)
            self.assertIsNone(af.zcode_activation(12))

    def test_zcode_cached_return_uses_latest_completed_lease(self):
        import json
        with tempfile.TemporaryDirectory() as tmp,patch.object(af,'HOME',Path(tmp)):
            folder=Path(tmp)/'.zcode/v2/logs'
            folder.mkdir(parents=True)
            log=folder/(af.datetime.now().strftime('%Y-%m-%d')+'.log')
            def lease(pid,ch,topic):
                return f'[pid:{pid}] [renderer] v4 session data lease acquired '+json.dumps({
                    'event':'v4.session_data.acquire','status':'completed','refCount':1,
                    'openKind':'keep_warm','sessionId':'sess_'+ch*36,'topic':'conversation/sess_'+topic*36})+'\n'
            log.write_text('[pid:25] [renderer] v4 conversation subscription activated sess_'+'a'*36+'\n'
                           +lease(25,'b','b')+lease(25,'c','d')+lease(33,'d','d'))
            self.assertEqual(af.zcode_activation(25),'sess_'+'b'*36)

    def test_zcode_does_not_accept_foreign_id_after_matching_title(self):
        client=Mock(pid=25,hwnd=32)
        with patch.object(af,'window_ready'),patch.object(af.ctypes,'windll',create=True), \
                patch.object(af,'run_window_helper',return_value=True),patch.object(af.time,'sleep'), \
                patch.object(af,'zcode_activation',return_value='sess_wrong'):
            self.assertFalse(af.locate_sidebar(client,'zcode',('sess_right','唯一名称',False)))

    def test_zcode_delayed_subscription_after_focus_loss_never_clicks_twice(self):
        client=Mock(pid=25,hwnd=32)
        client.ready.side_effect=[True,False]
        with patch.object(af,'window_ready'),patch.object(af.ctypes,'windll',create=True), \
                patch.object(af,'run_window_helper',return_value=False) as helper,patch.object(af.time,'sleep'), \
                patch.object(af,'zcode_activation',side_effect=['old','old','old','new','new']):
            self.assertTrue(af.locate_sidebar(client,'zcode',('new','唯一名称',False)))
            helper.assert_called_once()

    def test_zcode_failed_action_does_not_reuse_old_subscription(self):
        for prior,current,owns in [('new','new',True),(None,'new',True),('old','new',False)]:
            client=Mock(pid=25,hwnd=32)
            client.still_owner.return_value=owns
            with patch.object(af,'window_ready'),patch.object(af.ctypes,'windll',create=True), \
                    patch.object(af,'run_window_helper',return_value=False),patch.object(af.time,'sleep'), \
                    patch.object(af,'zcode_activation',side_effect=[prior]+[current]*30):
                self.assertFalse(af.locate_sidebar(client,'zcode',('new','唯一名称',False)))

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
        client=self.client.return_value=Mock(return_value="已切回原窗口")
        sid=self.add('trae-cn','trae:message-id',path)
        with patch.object(af,'trae_titles',return_value={key:'Meeting history'}):
            result=af.open_session(self.db,sid,'focus')
            self.assertEqual(result['resume_id'],key)
            self.assertEqual(result['hint'],'Meeting history')
            client.assert_called_once_with()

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
            client=self.client.return_value=Mock(return_value="已切回原窗口")
            with patch.object(af.subprocess,'Popen') as launch:
                self.assertEqual(af.open_session(self.db,sid,'hint'),{'hint':'TieZ-Guling 项目'})
                self.client.assert_not_called()
                self.assertEqual(af.opener_for('zcode',sid)['level'],'focus')
                self.assertIn('上级会话',af.open_session(self.db,sid,'focus')['text'])
                self.assertEqual(af.open_session(self.db,sid,'focus')['hint'],'TieZ-Guling 项目')
                self.assertEqual(af.zcode_history(str(path),'sess_fork')[0],'sess_fork')
                self.assertEqual(af.sidebar_target(self.db,'zcode',sid),('sess_main','TieZ-Guling 项目',True))
                db.execute("insert into session values('sess_other','TieZ-Guling 项目','interactive',null,null,null)")
                db.commit()
                self.assertIsNone(af.sidebar_target(self.db,'zcode',sid))
                self.assertIn('hint',af.open_session(self.db,sid,'focus'))
                launch.assert_not_called()
            db.close()

    def test_focus_cold_start_and_no_file_fallback(self):
        for source in ['raccoon','antigravity','dsh','doubao','astudio','trae-cn','zcode','opencode']:
            with self.subTest(source=source), patch.object(af,'launch_desktop') as launch, \
                    patch.object(af.time,'sleep') as wait:
                client=Mock()
                self.client.side_effect=[None,client]
                sid=self.add(source)
                self.assertEqual(af.opener_for(source,sid)['level'],'focus')
                result=af.open_session(self.db,sid,'focus')
                self.assertIn('hint',result)
                launch.assert_called_once_with(source,None)
                client.assert_not_called()
                wait.assert_not_called()
                self.assertIn('已请求启动',result['text'])

    def test_dsh_legacy_label_and_new_title(self):
        self.assertEqual(af.display_label(dict(source='dsh',label='DeepSeek DSH')),'DeepSeek Harness')
        with tempfile.TemporaryDirectory() as folder, patch.object(af,'HOME',Path(folder)):
            cache=Path(folder)/'.dsh/storages/session_projcache/sessions'
            cache.mkdir(parents=True)
            (cache/(UUID+'.json')).write_text('{"record":{"rows":{"title":{"val":"新标题"}}}}',encoding='utf8')
            sid=self.add('dsh')
            client=self.client.return_value=Mock(return_value="已切回原窗口")
            client.return_value='已切回原窗口'
            with patch.object(af.subprocess,'run',side_effect=AssertionError('unexpected UI automation')):
                result=af.open_session(self.db,sid,'focus')
                self.assertEqual(result['hint'],'新标题')
                self.assertNotIn('已定位',result['text'])
                client.assert_called_once_with()

    def test_unsafe_window_is_never_forced_to_front(self):
        for reason in ('hidden','disabled','hung','timeout','stale'):
            with self.subTest(reason=reason):
                u=Mock()
                u.IsWindowVisible.return_value=reason!='hidden'
                u.IsWindowEnabled.return_value=reason!='disabled'
                u.IsHungAppWindow.return_value=reason=='hung'
                u.SendMessageTimeoutW.return_value=reason!='timeout'
                with self.assertRaises(ValueError):
                    af.foreground_client(u,42,lambda:reason!='stale')
                if reason=='timeout':
                    u.SendMessageTimeoutW.assert_called_once_with(42,0,0,0,0x23,220,None)
                u.ShowWindowAsync.assert_not_called()
                u.SetForegroundWindow.assert_not_called()
                u.PostMessageW.assert_not_called()

    def test_restore_only_minimized_window_and_recheck(self):
        for state in ('visible','minimized','stuck','gone','denied'):
            with self.subTest(state=state),patch.object(af.time,'sleep') as wait:
                u=Mock()
                u.IsHungAppWindow.return_value=False
                u.IsIconic.side_effect=[state not in ('visible','denied')]+[state=='stuck']*8
                u.SetForegroundWindow.return_value=state!='denied'
                owner=Mock(side_effect=[True,state!='gone',True])
                if state in ('visible','minimized'):
                    self.assertIn('已切回',af.foreground_client(u,42,owner))
                else:
                    with self.assertRaises(ValueError):
                        af.foreground_client(u,42,owner)
                if state in ('visible','denied'):
                    u.PostMessageW.assert_not_called()
                else:
                    u.PostMessageW.assert_called_once_with(42,0x0112,0xF120,0)
                if state in ('stuck','gone'):
                    u.SetForegroundWindow.assert_not_called()
                self.assertLessEqual(wait.call_count,8)
                u.ShowWindowAsync.assert_not_called()

    def test_unresponsive_window_does_not_launch_again(self):
        sid=self.add('trae-cn')
        self.client.return_value=Mock(side_effect=ValueError('暂无响应'))
        self.assertIn('暂无响应',af.open_session(self.db,sid,'focus')['error'])
        self.running.assert_not_called()

    def test_window_selection_rejects_other_profiles(self):
        u=Mock()
        u.IsWindowVisible.side_effect=lambda h:h.value==1
        found={1:(1,100,'app'),2:(2,101,'app')}
        with self.assertRaises(ValueError):
            af.client_window(u,found)
        found[2]=(2,100,'app')
        self.assertEqual(af.client_window(u,found),found[1])
        u.IsWindowVisible.side_effect=None
        with self.assertRaises(ValueError):
            af.client_window(u,found)

    def test_tray_cooldown_is_per_process(self):
        with patch.dict(af._LAST_WAKE,clear=True),patch.object(af.time,'monotonic',side_effect=[0,1,5,6]):
            af.reserve_tray_wake('dsh',10)
            with self.assertRaises(ValueError):
                af.reserve_tray_wake('dsh',10)
            af.reserve_tray_wake('dsh',10)
            af.reserve_tray_wake('dsh',11)

    def test_cold_locate_waits_for_one_visible_client(self):
        sid=self.add('dsh')
        client=Mock()
        hidden=Mock()
        hidden.visible.return_value=False
        self.client.side_effect=[None,None,hidden,client]
        with patch.object(af,'launch_desktop') as launch, patch.object(af.time,'sleep'), \
                patch.object(af,'dsh_title',return_value='目标会话'), \
                patch.object(af,'locate_sidebar',return_value=True) as locate:
            self.assertTrue(af.open_session(self.db,sid,'locate')['verified'])
            launch.assert_called_once_with('dsh',None)
            hidden.assert_not_called()
            locate.assert_called_once_with(client,'dsh',(UUID,'目标会话',False))

    def test_locate_cold_timeout_and_old_or_wrong_buttons(self):
        for src in ('trae-cn','zcode','dsh'):
            sid=self.add(src)
            with patch.object(af,'launch_desktop') as launch, patch.object(af.time,'sleep'), \
                    patch.object(af,'run_window_helper') as helper:
                self.assertIn('error',af.open_session(self.db,sid,'locate'))
                self.assertIn('error',af.open_session(self.db,sid,'locate'))
                launch.assert_called_once_with(src,None)
                helper.assert_not_called()
        self.assertIn('error',af.open_session(self.db,self.add('codex'),'locate'))

    def test_dsh_reject_duplicate_and_unready(self):
        sid=self.add('dsh')
        client=self.client.return_value=Mock()
        client.ready.return_value=False
        with patch.object(af.time,'sleep'), patch.object(af,'dsh_title',return_value='同名会话'), \
                patch.object(af,'run_window_helper') as helper:
            self.assertIn('error',af.open_session(self.db,sid,'locate'))
            client.ready.return_value=True
            self.add('dsh','session-'+UUID)
            self.assertTrue(af.open_session(self.db,sid,'locate')['unverified'])
            helper.assert_not_called()

    def test_trae_active_needs_unambiguous_owner_and_current_id(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(af.os.environ,APPDATA=folder):
            p=Path(folder)/'Trae CN/logs/date/window1/renderer.log'
            p.parent.mkdir(parents=True)
            key='def0'*6
            active='[MentionPortImpl] setRepoInfo called: {"currentSessionId":"'+key+'"}\n'
            owner='[SessionEnv] cache_update_attempt {"sessionId":"'+key+'","userId":"1234"}\n'
            for body,want in [(active,None),(active+owner,(key,'1234')),
                              (active+owner+owner.replace('1234','5678'),None),
                              (active+owner+active.replace(key,''),None)]:
                p.write_text(body,encoding='utf8')
                self.assertEqual(af.trae_active(),want)

            foreground='[BrowserUse][targetGroup] sessionId='+key+', currentSessionId='+key+', isForeground=true, part=true\n'
            background=active.replace(key,'ffff'*6)
            for event,expected in [(foreground,(key,'1234')), (foreground.replace('true','false'),None),
                                   (foreground.replace(key,'eeee'*6,1),None), (foreground+background,None),
                                   (owner.replace(key,'ffff'*6)+foreground+background,None)]:
                p.write_text(owner+background+event,encoding='utf8')
                self.assertEqual(af.trae_active(),expected)

    @unittest.skipUnless(sys.platform=='win32','Windows UI Automation')
    def test_sidebar_with_empty_sibling_and_exact_header(self):
        # Inert objects model the observed accessibility tree. Never connect to a real desktop here.
        fake=r"""
function Check-Client {}
function Node($kind,$cls,$name,$children=@()){
 $node=[pscustomobject]@{Current=[pscustomobject]@{ControlType=$kind;Name=$name;ClassName=$cls;IsEnabled=$true;IsOffscreen=$false;IsSelected=$false};Kids=$children}
 $node|Add-Member ScriptMethod FindAll {param($scope,$cond) $this.Kids}
 $node|Add-Member ScriptMethod GetCurrentPattern {param($p) return $this}
 $node|Add-Member ScriptMethod Select {$this.Current.IsSelected=$true;$top.Current.Name=$title+' — DeepSeek Harness'}
 $node|Add-Member ScriptMethod Invoke {$headText.Current.Name=$title}
 $node
}
function Child-ByType($root,$type){foreach($k in $root.Kids){if($k.Current.ControlType -eq $type){return $k}}}
$top=Node $ct::Window '' ''
if($req.source -eq 'dsh'){
 $row=Node $ct::TreeItem 'wnFoaW_sessionRow' ($title+' 1个月')
 $tree=Node $ct::Tree 'GAkraW_list' '' @($row)
 $base=Node $ct::Group '' '' @($tree)
}else{
 $headText=Node $ct::Text '' '未选择'
 $head=Node $ct::Group '@container/workspace-header' '' @($headText)
 $label=Node $ct::Text '' $title
 $row=Node $ct::ListItem 'group/task-item' ($title+' 5分钟前') @($label)
 $list=Node $ct::List '' '' @($row)
 $part=Node $ct::Group 'group/purpose-section' '' @($list)
 $side=Node $ct::Group 'h-full overflow-hidden select-none' '' @($part)
 $layout=Node $ct::Group 'h-full' '' @($side,$head)
 $base=Node $ct::Group '' '' @($layout)
}
$gap=Node $ct::Group '' ''
$root=Node $ct::Group 'zcode-startup-ready' '' @($gap,$base)
if($req.source -eq 'dsh'){$root.Kids=@($gap,$tree)}
function Read-Name($element){$element.Current.Name}

$side=$null
"""
        script=(af._SIDEBAR_CHECK.split('Add-Type')[0]+af._TASK_SIDEBAR.split('$top=')[0]+
                fake+'\n$found=@()'+af._TASK_SIDEBAR.split('$found=@()')[1])
        self.assertNotIn('FromHandle',script)
        for source in ('zcode','dsh'):
            args=dict(hwnd=0,pid=0,title='联调测试',source=source)
            self.assertTrue(af.run_window_helper(script,args,6))
        duplicate=script.replace('@($gap,$base)','@($base,$base)')
        self.assertFalse(af.run_window_helper(duplicate,dict(args,source='zcode'),6))

    def test_trae_tray_and_matching_title_do_not_prove_identity(self):
        key='abcd'*6
        sid=self.add('trae-cn','trae:message-id','session_memory_'+key+'.jsonl')
        client=self.client.return_value=Mock(hwnd=10,pid=12)
        client.visible.return_value=False
        title='目标会话'
        with patch.object(af,'window_ready'),patch.object(af.ctypes,'windll',create=True), \
                patch.object(af,'restore_trae',return_value=False) as restore, \
                patch.object(af.time,'sleep'),patch.object(af,'remember_trae'), \
                patch.object(af,'window_title',return_value=title), \
                patch.object(af,'_TRAE_TITLES',(af.time.monotonic(),{key:title},{key:'123'})), \
                patch.object(af,'trae_active',return_value=('bbbb'*6,'123')) as current, \
                patch.object(af,'run_window_helper',return_value=True) as helper:
            self.assertTrue(af.open_session(self.db,sid,'locate')['unverified'])
            restore.assert_called_once_with(client)
            restore.return_value=True
            current.return_value=(key,'456')
            self.assertTrue(af.open_session(self.db,sid,'locate')['unverified'])
            helper.assert_not_called()
            current.return_value=('bbbb'*6,'123')
            self.assertTrue(af.open_session(self.db,sid,'locate')['unverified'])
            helper.assert_called_once()
            current.return_value=(key,'123')
            self.assertTrue(af.open_session(self.db,sid,'locate')['verified'])
            helper.assert_called_once()

    def test_locate_helper_timeout(self):
        with patch.object(af.Path,'is_file',return_value=True),patch.object(af.Path,'is_absolute',return_value=True), \
                patch.object(af.subprocess,'run',side_effect=af.subprocess.TimeoutExpired('helper',6),create=True) as run, \
                patch.object(af.subprocess,'CREATE_NO_WINDOW',0,create=True):
            self.assertFalse(af.run_window_helper('test',dict(title='测试'),6))
            run.assert_called_once()
            self.assertEqual(run.call_args.kwargs['timeout'],6)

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
                client=self.client.return_value=Mock(return_value="已切回原窗口")
                result = af.open_session(self.db, self.add(source), 'chat')
                self.assertEqual(result['level'], 'chat')
                client.assert_called_once_with(link + UUID)
                start.assert_not_called()
        self.assertEqual(af.opener_for('.workbuddy-ai', '.workbuddy-ai|trae-pin-abc')['level'], 'file')

    def test_qwen_requires_live_parent_when_chats_table_exists(self):
        with tempfile.TemporaryDirectory() as d:
            folder = Path(d) / 'QwenWorkCN/data'
            folder.mkdir(parents=True)
            db = sqlite3.connect(folder / 'agents.db')
            try:
                db.executescript("""
                    create table sub_chats(session_id,chat_id,id);
                    create table chats(id,deleted_at);
                    insert into chats values('active',null),('gone',1790000000);
                    insert into sub_chats values('keep','active','a'),('removed','gone','b'),
                       ('orphan','unknown','c'),('keep','gone','d');
                """)
                targets = af.chat_targets(Path(d), '.qwenworkcn')
                self.assertEqual(targets, {'keep': ('active','a')})
                with patch.object(af,'route_data',return_value=targets), patch.object(af,'open_desktop') as send:
                    for raw in ('removed','orphan'):
                        sid = self.add('.qwenworkcn',raw)
                        self.assertIn('error',af.open_session(self.db,sid,'chat'))
                    send.assert_not_called()
            finally:
                db.close()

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
