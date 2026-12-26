"""ZCode 账号身份按活跃 provider 读取的回归测试。

2026-12-21 的真实故障：zcode_credit 写死 oauth:bigmodel:user_info，z.ai 登录
（资料在 oauth:zai:user_info）全都读空，账号名兜底成字面量 "ZCode"，台账把
不同 z.ai 账号的资源包全记到这一个假账号名下，过期补回时互相串账——用户看到
「Synthetic Alpha 的额度出现在 Synthetic Beta 的明细里」。

这组测试钉住三件事：
  1. zai / bigmodel 各自读自己 provider 的 user_info，名字不再兜底成 "ZCode"；
  2. 读不到 user_info 时名字留空（绝不像个真账号名），userId 也不再是空串；
  3. 名字链与 zcode-auth.py 的 identity() 逐字一致——台账键必须和账号卡的
     quota_account 对得上，补回/收养才认得出是同一笔；who 不带 email 字段
     （cmd_quota 见到 email 会追加「〈email〉」后缀，键就对不上了）。

全合成数据，绝不读本机真实登录。
"""
import base64
import importlib.util
import json
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "src-tauri" / "vendor" / "agenthub.py"
AUTH = ROOT / "src-tauri" / "scripts" / "zcode-auth.py"
SOURCE = compile(SCRIPT.read_text(encoding="utf-8"), str(SCRIPT), "exec")


def load_auth():
    spec = importlib.util.spec_from_file_location("zcode_auth_fixture", AUTH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def jwt(sub):
    head = base64.urlsafe_b64encode(b'{}').decode().rstrip('=')
    body = base64.urlsafe_b64encode(
        json.dumps({'sub': sub}).encode()).decode().rstrip('=')
    return '%s.%s.t' % (head, body)


def plain_store(provider, info):
    """已解密形态的凭据 store——zcode_credit 解密后拿到的就是这种明文 dict。"""
    store = {'oauth:active_provider': provider,
             'zcodejwttoken': jwt('synthetic-uid-1')}
    if info is not None:
        store['oauth:%s:user_info' % provider] = json.dumps(info)
    return store


class ZcodeAccountIdentityTest(unittest.TestCase):
    def setUp(self):
        # 每条用例重新装载模块：exec 出独立命名空间，摸不到本机真登录态
        self.mod = types.ModuleType("zcode_account_fixture")
        self.mod.__file__ = str(SCRIPT)
        sys.modules["zcode_account_fixture"] = self.mod
        exec(SOURCE, self.mod.__dict__)

    def identity(self, store):
        return self.mod._zcode_account_identity(store)

    def test_zai_account_reads_its_own_user_info(self):
        who, uid = self.identity(plain_store(
            'zai', {'id': 'synthetic-uid-1', 'displayName': 'Synthetic Alpha'}))
        self.assertEqual(who['name'], 'Synthetic Alpha')
        self.assertNotEqual(who['name'], 'ZCode')
        self.assertEqual(uid, 'synthetic-uid-1')
        self.assertEqual(who['accountId'], 'synthetic-uid-1')

    def test_bigmodel_account_reads_bigmodel_key(self):
        who, uid = self.identity(plain_store(
            'bigmodel', {'id': '35581725114700135', 'username': 'shen1950'}))
        self.assertEqual(who['name'], 'shen1950')
        self.assertEqual(uid, '35581725114700135')

    def test_legacy_store_without_active_provider_falls_back_to_bigmodel(self):
        store = plain_store('bigmodel', {'id': 'u-1', 'username': 'legacy-user'})
        store.pop('oauth:active_provider')
        who, _ = self.identity(store)
        self.assertEqual(who['name'], 'legacy-user')

    def test_unknown_provider_value_falls_back_to_bigmodel_key(self):
        store = plain_store('future-provider', {'id': 'u-1', 'username': 'ignored'})
        store['oauth:bigmodel:user_info'] = json.dumps(
            {'id': 'u-2', 'username': 'real-name'})
        who, _ = self.identity(store)
        self.assertEqual(who['name'], 'real-name')

    def test_missing_user_info_never_falls_back_to_a_name_like_string(self):
        who, uid = self.identity(plain_store('zai', None))
        self.assertEqual(who['name'], '')
        self.assertEqual(uid, '')

    def test_broken_user_info_json_leaves_name_empty(self):
        store = {'oauth:active_provider': 'zai',
                 'oauth:zai:user_info': 'not-json{',
                 'zcodejwttoken': jwt('u')}
        who, uid = self.identity(store)
        self.assertEqual(who['name'], '')
        self.assertEqual(uid, '')

    def test_name_chain_matches_zcode_auth_identity(self):
        """台账名必须逐字等于账号卡上的 quota_account（zcode-auth identity 的 account）。"""
        auth = load_auth()
        for provider in ('zai', 'bigmodel'):
            for info in ({'id': 'synthetic-uid-1', 'displayName': 'Synthetic Beta'},
                         {'id': 'synthetic-uid-1', 'username': 'plain-username'},
                         {'id': 'synthetic-uid-1', 'email': 'user@example.com'},
                         {'id': 'synthetic-uid-1'},
                         {'user_id': 'synthetic-uid-1', 'name': 'Claim Name'}):
                store = plain_store(provider, info)
                record = dict(store)
                record['oauth:%s:access_token' % provider] = 'synthetic-oauth'
                record['oauth:%s:user_info' % provider] = store['oauth:%s:user_info' % provider]
                who_auth = auth.identity(record)
                who_hub, _ = self.identity(store)
                self.assertEqual(who_hub['name'], who_auth['account'],
                                 'provider=%s info=%s' % (provider, info))

    def test_who_has_no_email_field(self):
        """cmd_quota 见到 email 会追加「〈email〉」后缀，台账键就对不上卡名了。"""
        who, _ = self.identity(plain_store(
            'zai', {'id': 'u-1', 'displayName': 'Synthetic Alpha',
                    'email': 'x@example.com'}))
        self.assertNotIn('email', who)


if __name__ == '__main__':
    unittest.main()
