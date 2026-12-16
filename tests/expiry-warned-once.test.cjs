// 「今天已经弹过临期提醒」这条判据不能只认 localStorage：
// 2026-12-03 她反馈"每次打开驾驶舱都弹临期提醒"。查下来是 WebView2 的 Local Storage
// （LevelDB）每次启动恢复都在丢尾部（LOG 里 "dropping N bytes; Corruption: checksum
// mismatch"），而 ac.expiringWarnedOn 正好写在尾部——标记写进去，下次启动读不回来。
// 现在后端设置里那份是准的，localStorage 只当缓存，任一处说"今天提醒过"就不弹。
// 这个用例只测判据本身，不需要浏览器。
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const code = fs.readFileSync(path.resolve(__dirname, '../ui/expiry-alerts.js'), 'utf8');
const sandbox = vm.createContext({});
vm.runInContext(code, sandbox);
const { warnedOn, WARN_KEY } = vm.runInContext('globalThis.ExpiryAlerts', sandbox);

const today = '2026-12-03';
const memStore = (value) => ({ getItem: (k) => (k === WARN_KEY ? value : null) });
const brokenStore = () => ({ getItem: () => { throw new Error('storage blocked'); } });

// 1. 后端说今天提醒过：即使浏览器缓存被 LevelDB 丢干净了，也不再弹
assert.equal(warnedOn({ general: { expiry_warned_on: today } }, memStore(null), today), true);

// 2. 只有浏览器缓存（旧数据、还没写过后端）：照样认，升级当天不会多弹一次
assert.equal(warnedOn({ general: {} }, memStore(today), today), true);

// 3. 两处都是旧日期 / 都没有：该弹
assert.equal(warnedOn({ general: { expiry_warned_on: '2026-12-02' } }, memStore('2026-12-02'), today), false);
assert.equal(warnedOn({ general: {} }, memStore(null), today), false);

// 4. 设置还没加载（启动瞬间 S.data 为空）也不许抛
assert.equal(warnedOn(undefined, memStore(null), today), false);
assert.equal(warnedOn(null, memStore(today), today), true);

// 5. 浏览器存储被禁（getItem 抛错）：以后端为准，不能把启动流程炸掉
assert.equal(warnedOn({ general: { expiry_warned_on: today } }, brokenStore(), today), true);
assert.equal(warnedOn({ general: { expiry_warned_on: '' } }, brokenStore(), today), false);

// 6. 后端存的不是日期串（脏数据）：当没写过，别让它顶掉当天的提醒
assert.equal(warnedOn({ general: { expiry_warned_on: 20261203 } }, memStore(null), today), false);

console.log('expiry-warned-once: 8 项判据通过');
