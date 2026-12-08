// Tests for pure parts of the window's scripts (crates/plonix-core/ui), which have no build step.
// Each script is a plain browser script, so this runs it in a bare context
// where anything else it reaches for is a no-op, and checks its helpers:
//   node scripts/check-ui.mjs
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import assert from 'node:assert/strict';

const noop = new Proxy(function () {}, { get: (_, k) => (k === Symbol.toPrimitive ? () => '' : noop), apply: () => noop });
const load = (...files) => {
  const ctx = vm.createContext(new Proxy({ console }, { has: () => true, get: (t, k) => (k in t ? t[k] : k in globalThis ? globalThis[k] : noop) }));
  // Top-level const/function names land in the script scope; hand them back.
  const src = files.map((f) => readFileSync(new URL(`../crates/plonix-core/ui/${f}`, import.meta.url), 'utf8')).join('\n;\n');
  return (names) => vm.runInContext(`${src}\n;({ ${names.join(', ')} })`, ctx);
};

// Values from the context are another realm's arrays; compare them as plain data.
const same = (a, b) => assert.deepEqual(JSON.parse(JSON.stringify(a)), b);

// The Bench editor always opens with the request line, and keeps it.
{
  const B = load('app/bench.js')(['editorText', 'editorToTab', 'splitRequestLine', 'parseRaw', 'requestTarget', 'MARK']);
  const tab = { method: 'get', url: 'https://shop.example/orders?id=7#top', raw: 'Host: shop.example\nAccept: */*\n\n' };
  assert.equal(B.editorText(tab), 'GET /orders?id=7 HTTP/1.1\nHost: shop.example\nAccept: */*\n\n');
  assert.equal(B.requestTarget('https://shop.example'), '/');
  assert.equal(B.requestTarget('https://shop.example?x=1'), '/?x=1');
  // Run's position marks stay in the URL bar, not doubled into the line.
  assert.equal(B.editorText({ method: 'GET', url: `https://a.example/o/${B.MARK}7${B.MARK}`, raw: '' }), 'GET /o/7 HTTP/1.1\n');

  // Headers and body come back without the line; nothing changes when it is as shown.
  const t1 = { ...tab };
  assert.equal(B.editorToTab(t1, B.editorText(t1)), false);
  assert.equal(t1.raw, tab.raw);
  same(B.parseRaw(B.editorText(t1)).headers, [['Host', 'shop.example'], ['Accept', '*/*']]);
  same(B.parseRaw(B.editorText(t1)).bad, []);

  // Editing the line edits the method and URL that Send uses.
  const t2 = { ...tab };
  assert.equal(B.editorToTab(t2, 'POST /orders/8?x=1 HTTP/1.1\nHost: shop.example\n\n{"a":1}'), true);
  assert.equal(t2.method, 'POST');
  assert.equal(t2.url, 'https://shop.example/orders/8?x=1');
  assert.equal(t2.raw, 'Host: shop.example\n\n{"a":1}');
  assert.equal(B.parseRaw(B.editorText(t2)).body, '{"a":1}');
  const t3 = { ...tab };
  B.editorToTab(t3, 'GET https://other.example/x HTTP/1.1\n\n');
  assert.equal(t3.url, 'https://other.example/x');

  // A line being typed over stays out of the headers; a header first means no line.
  assert.equal(B.splitRequestLine('GE\nHost: a\n\n').line, 'GE');
  assert.equal(B.splitRequestLine('GE\nHost: a\n\n').method, null);
  same(B.parseRaw('GE\nHost: a\n\n').bad, []);
  assert.equal(B.splitRequestLine('Host: a\n\n').line, null);
  assert.equal(B.splitRequestLine('GET /a:b HTTP/1.1\nX: y\n\n').target, '/a:b');
  const t4 = { ...tab };
  assert.equal(B.editorToTab(t4, 'Host: a\n\n'), false);
  assert.equal(t4.raw, 'Host: a\n\n');
  assert.equal(t4.url, tab.url);
}

// Tidy shows the request line too, first, and never folds it away.
{
  const T = load('app/bench.js', 'app/tidy.js')(['tidyModel']);
  const raw = 'GET /a HTTP/1.1\nHost: a.example\nUser-Agent: x\nAccept-Language: en\n\n';
  const rows = T.tidyModel(raw, new Set(), null);
  assert.equal(rows[0].reqline, true);
  same(rows[0].segs.map((s) => s.s), ['GET', ' /a HTTP/1.1']);
  assert.equal(rows[1].fold, 'browser');
}

console.log('UI checks passed');
// The scripts may leave timers running in their context.
process.exit(0);
