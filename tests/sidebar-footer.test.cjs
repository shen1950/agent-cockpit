const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');

const ui = path.join(__dirname, '../ui');
const css = readFileSync(path.join(ui, 'styles.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const app = readFileSync(path.join(ui, 'app.js'), 'utf8');

test('底部菜单在展开和折叠时都使用列表的整行点击区', () => {
  assert.match(css, /\.applist button\s*\{[^}]*\bwidth:\s*100%/);
  for (const rule of css.matchAll(/#viewlist button\s*\{([^}]*)\}/g)) {
    assert.doesNotMatch(rule[1], /(?:^|;)\s*(?:max-)?width\s*:/);
  }
});

test('更多和设置以当前展开项为定位锚点，关闭时释放锚点', () => {
  assert.match(app, /popRow\('btn-more-menu'/);
  assert.match(app, /popRow\('btn-gear-menu'/);
  assert.match(app, /anchor\.setAttribute\('aria-expanded', 'true'\)/);
  assert.match(app, /\$\(id\)\?\.setAttribute\('aria-expanded', 'false'\)/);
  const anchor = css.match(/#viewlist \[aria-expanded="true"\]\s*\{\s*anchor-name:\s*(--[\w-]+)/);
  assert.ok(anchor);
  const popup = [...css.matchAll(/\.sidepop\s*\{([^}]*)\}/g)]
    .map(rule => rule[1]).find(body => body.includes('position-anchor:'));
  assert.ok(popup?.includes('position-anchor: ' + anchor[1]));
  assert.match(popup, /left:\s*clamp\([^;]*anchor\(right\)[^;]*!important/);
  assert.match(popup, /bottom:\s*max\([^;]*anchor\(bottom\)/);
  assert.match(popup, /overflow-y:\s*auto/);
});
