const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const source = fs.readFileSync(path.join(__dirname, '../ui/app.js'), 'utf8');

/* 密钥页左菜单自己就是滚动容器（.setnav { overflow-y:auto }），站点一多就靠它滚。
   renderKeyNav 每次都 clear() 再整份重建：清空那一瞬间 scrollHeight 塌掉，浏览器把
   scrollTop 夹回 0 —— .setbody / .pagebody 早就为同一件事套了 keepScroll 护栏，
   唯独左菜单没有。表现：点左菜单任一站点，右侧跳到位了，左侧目录却弹回最上面；
   4 秒轮询每拍都会重建一次左菜单，所以不点也会弹。

   这里用假 DOM 复刻浏览器那一下夹紧（内容清空 → scrollTop 归 0），
   钉住「重建完必须把原来的位置放回去」。 */

function makeNode(tag) {
  const n = {
    tag, kids: [], attrs: {}, handlers: {}, scrollTop: 0, scroller: false,
    get firstChild() { return n.kids[0] || null; },
    appendChild(c) { n.kids.push(c); return c; },
    removeChild(c) {
      const i = n.kids.indexOf(c);
      if (i >= 0) n.kids.splice(i, 1);
      if (n.scroller && !n.kids.length) n.scrollTop = 0;   // 内容塌掉，浏览器夹回 0
      return c;
    },
    setAttribute(k, v) { n.attrs[k] = v; },
    addEventListener(t, fn) { n.handlers[t] = fn; },
  };
  return n;
}

function fixture() {
  const nav = makeNode('ul');
  nav.scroller = true;
  const frames = [];
  const context = {
    S: { keyNavSite: '', keysSoonOnly: false, keysOpen: {} },
    $: (id) => (id === 'key-nav' ? nav : null),
    document: { createElement: (t) => makeNode(t), createTextNode: (t) => ({ text: t }) },
    requestAnimationFrame: (fn) => { frames.push(fn); },
    scrollKeyTo() {}, setKeysSoonOnly() {}, renderKeys() {},
  };
  vm.createContext(context);
  const pick = (re, name) => {
    const m = source.match(re);
    assert.ok(m, `没找到 ${name}`);
    vm.runInContext(m[0], context);
  };
  pick(/function clear\(node\) \{[^\n]*\n/, 'clear');
  pick(/function el\(tag, attrs = \{\}, \.\.\.kids\) \{[\s\S]*?\n\}/, 'el');
  pick(/function restoreScroll\(box, top\) \{[\s\S]*?\n\}/, 'restoreScroll');
  pick(/function keepScroll\(box, fn\) \{[\s\S]*?\n\}/, 'keepScroll');
  pick(/function renderKeyNav\(d\) \{[\s\S]*?\n\}/, 'renderKeyNav');

  const data = {
    keys: [
      { id: 'a', name: '站点甲', keys: [{}, {}] },
      { id: 'b', name: '站点乙', keys: [{}] },
      { id: 'c', name: '站点丙', keys: [{}, {}, {}] },
    ],
  };
  const render = () => vm.runInContext('renderKeyNav', context)(data);
  return { nav, frames, render, data };
}

test('左菜单重建后要保住原来的滚动位置', () => {
  const { nav, render } = fixture();
  render();                       // 先画出来，才谈得上「滚到下面」
  nav.scrollTop = 240;            // 她滚到中间去挑站点
  render();                       // 点站点 → 只刷高亮；轮询那一拍也走这条
  assert.equal(nav.scrollTop, 240, '重建完必须把原来的 scrollTop 放回去');
});

test('下一帧被再夹一次也要补回来（旧版 WebView2 会这么干）', () => {
  const { nav, frames, render } = fixture();
  render();
  nav.scrollTop = 240;
  render();
  nav.scrollTop = 0;              // 本任务结束后浏览器又夹了一次
  frames.forEach((fn) => fn());
  assert.equal(nav.scrollTop, 240, '下一帧复核要把位置补回去');
});

test('没滚过就别乱动', () => {
  const { nav, render } = fixture();
  render();
  nav.scrollTop = 0;
  render();
  assert.equal(nav.scrollTop, 0);
});
