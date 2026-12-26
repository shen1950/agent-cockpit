// 用实际的弹窗渲染函数检查 DOM 结构和切换页签，无需启动浏览器。
const assert = require('node:assert/strict');
const vm = require('node:vm');
const src = require('node:fs').readFileSync(require('node:path').join(__dirname, '../ui/app.js'), 'utf8');
function extract(name) {
  const start = src.indexOf('function ' + name + '(');
  assert.ok(start >= 0);
  return src.slice(start, src.indexOf('\n}', start) + 2);
}
function el(tag, attrs, ...children) {
  return { tag, ...attrs, children: children.filter(x => x != null),
    appendChild(x) { this.children.push(x); }, append(x) { this.children.push(x); },
    addEventListener(event, f) { this[event] = f; } };
}
const nodes = {};
const $ = id => nodes[id] ||= el('div', {});
const item = { unit: '积分', total: 100, left: 0, used: 100, detail: '已用完', expired: false };
const group = { name: '积分', unit: '积分', items: [item,
  {...item, expired:true, detail:'', used:2.5258, voided:97.4742},
  {...item, expired:true, detail:'', used:null}] };
const inst = { app:'qwenwork', name:'test', quota: {groups:[group]} };
const ctx = { el, $, clear: x => x.children = [], utxt:String, dtxt:String, EXP_NONE:'未给出',
  S:{data:{instances:[inst]}}, qdetail:{app:inst.app, name:inst.name, group:group.name, tab:'live'},
  detailStamp:()=>'', expiryLine:()=>'', iconBtn:()=>null };
vm.runInNewContext(['numv','nfmt','quotaGroups','usedPct','expKey','renderQuotaDetail'].map(extract).join('\n'), ctx);
ctx.renderQuotaDetail();
const bars = () => $('qm-list').children.flatMap(row => row.children.filter(c => c.role === 'progressbar'));
assert.equal(bars()[0].children[0].style, 'width:100%');
assert.match(JSON.stringify($('qm-list')), /已用完/);
$('qm-tabs').children[1].click();
assert.equal(bars().length, 1);
assert.equal(bars()[0].aria.valuenow, 2.5258);
assert.equal(bars()[0].aria.valuemax, 100);
assert.match(bars()[0].children[0].style, /^width:2\.5258/);
assert.match(JSON.stringify($('qm-list')), /过期作废 97.47/);
assert.match(JSON.stringify($('qm-list')), /用量待核/);
console.log('QwenWork progress and tabs OK');
