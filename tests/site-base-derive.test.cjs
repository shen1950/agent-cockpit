const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const app = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');

function load() {
  // vm 的新 context 不带 Node 的 URL 全局；推导函数要用它取 origin
  const ctx = vm.createContext({ URL });
  const start = app.indexOf('const ACTION_SUFFIXES');
  const end = app.indexOf('function spostSig(');
  assert.notEqual(start, -1, '找不到推导函数起点');
  assert.notEqual(end, -1, '找不到推导函数结尾');
  vm.runInContext(app.slice(start, end), ctx, { filename: 'app.js' });
  return ctx;
}

// 导出把手：函数声明会挂到 ctx，const 不会——这几个必须是 function 声明。
// 跨 vm 上下文产生的数组原型不同，断言前统一 JSON 来回一次。
const plain = (value) => JSON.parse(JSON.stringify(value));
const t = load();

test('推导函数存在且是函数', () => {
  assert.equal(typeof t.baseRootOfPost, 'function');
  assert.equal(typeof t.derivePostsFromBase, 'function');
});

test('裸域名推出三条 POST：OpenAI Chat / Responses / Anthropic', () => {
  const posts = plain(t.derivePostsFromBase('https://maas-api.unisound.com'));
  assert.deepEqual(posts, [
    { format: 'openai', url: 'https://maas-api.unisound.com/v1/chat/completions' },
    { format: 'openai-resp', url: 'https://maas-api.unisound.com/v1/responses' },
    { format: 'anthropic', url: 'https://maas-api.unisound.com/anthropic' },
  ]);
});

test('带 /v1 的 Base URL 推出同一组，且保留版本段', () => {
  const posts = plain(t.derivePostsFromBase('https://maas-api.unisound.com/v1'));
  assert.deepEqual(posts, [
    { format: 'openai', url: 'https://maas-api.unisound.com/v1/chat/completions' },
    { format: 'openai-resp', url: 'https://maas-api.unisound.com/v1/responses' },
    { format: 'anthropic', url: 'https://maas-api.unisound.com/anthropic' },
  ]);
});

test('已经填到动作路径的 Base URL 先剥回 API 根再推', () => {
  for (const input of [
    'https://maas-api.unisound.com/v1/chat/completions',
    'https://maas-api.unisound.com/v1/responses/',
    'https://maas-api.unisound.com/v1/messages',
  ]) {
    const posts = plain(t.derivePostsFromBase(input));
    assert.deepEqual(posts, [
      { format: 'openai', url: 'https://maas-api.unisound.com/v1/chat/completions' },
      { format: 'openai-resp', url: 'https://maas-api.unisound.com/v1/responses' },
      { format: 'anthropic', url: 'https://maas-api.unisound.com/anthropic' },
    ], `输入 ${input}`);
  }
});

test('直接填 anthropic 口：Anthropic 那条落回域名根 + /anthropic，其余三条照推', () => {
  const posts = plain(t.derivePostsFromBase('https://maas-api.unisound.com/anthropic'));
  assert.deepEqual(posts, [
    { format: 'openai', url: 'https://maas-api.unisound.com/v1/chat/completions' },
    { format: 'openai-resp', url: 'https://maas-api.unisound.com/v1/responses' },
    { format: 'anthropic', url: 'https://maas-api.unisound.com/anthropic' },
  ]);
  // 带 /v1 的 anthropic 口（LongCat 那种 /anthropic/v1/messages）也归回 /anthropic
  const longcat = plain(t.derivePostsFromBase('https://api.longcat.chat/anthropic/v1/messages'));
  assert.ok(longcat.some((p) => p.format === 'anthropic' && p.url === 'https://api.longcat.chat/anthropic'));
});

test('自定义前缀（/compatible-mode/v1、/api/paas/v4）原样保留，不硬回到域名根', () => {
  const dashscope = plain(t.derivePostsFromBase('https://dashscope.aliyuncs.com/compatible-mode/v1'));
  assert.equal(dashscope.find((p) => p.format === 'openai').url,
    'https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions');
  const bigmodel = plain(t.derivePostsFromBase('https://open.bigmodel.cn/api/paas/v4'));
  assert.equal(bigmodel.find((p) => p.format === 'openai').url,
    'https://open.bigmodel.cn/api/paas/v4/chat/completions');
});

test('非 http(s) 或空串不推出任何东西（不在本地拼瞎地址）', () => {
  for (const input of ['', '   ', 'ftp://x.example.com/v1', 'maas-api.unisound.com', 'http://localhost:8080']) {
    const posts = plain(t.derivePostsFromBase(input));
    if (input === 'http://localhost:8080') {
      assert.equal(posts.length, 3, '本机 http 口允许（本地服务）');
    } else {
      assert.deepEqual(posts, [], `输入 ${JSON.stringify(input)}`);
    }
  }
});

test('回推：从一条完整 POST 地址得到它的 Base URL 行', () => {
  assert.equal(t.baseRootOfPost({ format: 'openai', url: 'https://x.example.com/v1/chat/completions' }),
    'https://x.example.com/v1');
  assert.equal(t.baseRootOfPost({ format: 'openai-resp', url: 'https://x.example.com/v1/responses' }),
    'https://x.example.com/v1');
  assert.equal(t.baseRootOfPost({ format: 'anthropic', url: 'https://x.example.com/anthropic' }),
    'https://x.example.com/anthropic');
  assert.equal(t.baseRootOfPost({ format: 'openai', url: 'https://x.example.com/v2/chat/completions' }),
    'https://x.example.com/v2');
});

test('同一条 Base URL 的推导结果可去重合并：已有条目不被重复添加', () => {
  const existing = [{ format: 'openai', url: 'https://x.example.com/v1/chat/completions' }];
  const merged = plain(t.mergeDerivedPosts(existing, t.derivePostsFromBase('https://x.example.com/v1')));
  assert.deepEqual(merged, [
    { format: 'openai', url: 'https://x.example.com/v1/chat/completions' },
    { format: 'openai-resp', url: 'https://x.example.com/v1/responses' },
    { format: 'anthropic', url: 'https://x.example.com/anthropic' },
  ]);
});
