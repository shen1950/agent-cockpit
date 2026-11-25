const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const ui = path.join(__dirname, '../ui');
const css = readFileSync(path.join(ui, 'styles.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const app = readFileSync(path.join(ui, 'app.js'), 'utf8');

test('底部菜单在展开和折叠时都使用列表的整行点击区', () => {
  assert.match(css, /\.applist button\s*\{[^}]*\bwidth:\s*100%/);
  for (const rule of css.matchAll(/#viewlist button\s*\{([^}]*)\}/g)) {
    assert.doesNotMatch(rule[1], /(?:^|;)\s*(?:max-)?width\s*:/);
  }
});

test('拉宽侧栏时菜单留在旧位置，窄侧栏、图标条及缩放下也可见', () => {
  const position = app.match(/function positionSidePopup\(\) \{[\s\S]*?\n\}/)[0];
  function place(width, { rail = false, zoom = 1, top = 550, innerWidth = 940, innerHeight = 620 } = {}) {
    const sidePop = { offsetWidth: 168, offsetHeight: 260, style: {} };
    const document = {
      body: { style: { zoom: String(zoom) } },
      documentElement: { classList: { contains: name => name === 'rail' && rail } },
      querySelector(selector) {
        assert.equal(selector, '#viewlist [aria-expanded="true"]');
        return { getBoundingClientRect: () => ({ left: 24 * zoom, width: width * zoom, top: top * zoom }) };
      },
    };
    vm.runInNewContext(position + '\npositionSidePopup()', { sidePop, document, window: { innerWidth, innerHeight } });
    return sidePop.style;
  }
  for (const width of [178, 248, 460]) {
    assert.deepEqual(place(width), { left: '208px', top: '352px' });
  }
  assert.deepEqual(place(170), { left: '200px', top: '352px' });
  assert.deepEqual(place(68, { rail: true, top: 80 }), { left: '84px', top: '76px' });
  assert.deepEqual(place(460, { zoom: 1.25, innerWidth: 400, innerHeight: 500 }), { left: '144px', top: '132px' });
  assert.match(app, /anchor\.setAttribute\('aria-expanded', 'true'\);\s*positionSidePopup\(\)/);
  assert.match(app, /addEventListener\('resize', positionSidePopup\)/);
});

test('侧栏始终先显示账号名，余下的能力标签可换行', () => {
  const nav = app.slice(app.indexOf('function renderNav('), app.indexOf('function bindNavSort('));
  assert.match(nav, /class: .nav-badges.[\s\S]*?class: .badge swap[\s\S]*?(?:capabilityBadges\(a, .cap.\)|class: .cap \$\{)/);
  assert.match(css, /\.applist \.nav-badges\s*\{[^}]*flex-wrap:\s*wrap\b/);
  for (const [, selector, declarations] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (selector.includes('.nav-badges')) assert.doesNotMatch(declarations, /\border\s*:/);
  }
});
