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

// Closing Bench tabs keeps the open one open, and Undo puts them back where they were.
{
  const B = load('app/bench.js')(['R', 'closeBenchTabs', 'reopenClosedTabs', 'unsentTabs']);
  const mk = (name, sends) => ({ name, url: 'https://a.example/' + name, history: Array.from({ length: sends }, () => ({})) });
  B.R.tabs = [mk('a', 1), mk('b', 0), mk('c', 2), mk('d', 0), mk('e', 1)];
  B.R.active = 2;
  same(B.unsentTabs(), [1, 3]);
  B.closeBenchTabs([3, 1, 1]);
  same(B.R.tabs.map((t) => t.name), ['a', 'c', 'e']);
  assert.equal(B.R.tabs[B.R.active].name, 'c');
  B.reopenClosedTabs();
  same(B.R.tabs.map((t) => t.name), ['a', 'b', 'c', 'd', 'e']);
  assert.equal(B.R.tabs[B.R.active].name, 'c');
  assert.equal(B.R.closed, null);
  // Closing the open tab opens the one that takes its place; at the end, the last.
  B.closeBenchTabs([2, 3]);
  same(B.R.tabs.map((t) => t.name), ['a', 'b', 'e']);
  assert.equal(B.R.tabs[B.R.active].name, 'e');
  B.reopenClosedTabs();
  B.R.active = 4;
  B.closeBenchTabs([4]);
  assert.equal(B.R.tabs[B.R.active].name, 'd');
  B.reopenClosedTabs();
  B.closeBenchTabs([2, 3]);
  // Closing every tab leaves none, and Undo brings them all back.
  B.closeBenchTabs([0, 1, 2]);
  assert.equal(B.R.tabs.length, 0);
  B.reopenClosedTabs();
  same(B.R.tabs.map((t) => t.name), ['a', 'b', 'e']);
  assert.equal(B.R.tabs[B.R.active].name, 'e');
}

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

// The editor is colored like a response: the request line, header names, the body as it is.
{
  const B = load('app/bench.js')(['requestRuns']);
  const join = (t) => B.requestRuns(t).map((r) => r[1]).join('');
  for (const t of ['', 'GET / HTTP/1.1', 'GET / HTTP/1.1\n', 'POST /a HTTP/1.1\nHost: a\nX-Y: 1\n\n{"a":"b: c"}\n', 'Host: a\n\nbody\n\nmore', 'GE\nnot a header\n\n', 'GET / HTTP/1.1\nHost: a']) assert.equal(join(t), t);
  same(B.requestRuns('POST /a HTTP/1.1\nHost: a\n\nk: v'), [['hl-h', 'POST /a HTTP/1.1'], ['', '\n'], ['hl-k', 'Host'], ['', ': a\n'], ['', '\nk: v']]);
  same(B.requestRuns('Host: a'), [['hl-k', 'Host'], ['', ': a']]);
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

// Bench ⇄ moves parameters between the URL and the body, and straight back exactly.
{
  const W = load('app/bench.js', 'app/swap.js')(['swapParams', 'bodyKind', 'MARK']);
  const swap = (tab, to) => {
    const r = W.swapParams(tab, to);
    if (r.error) return r;
    return { ...tab, ...r.req, swap: r.swap, note: r.note };
  };
  const get = { method: 'GET', url: 'https://shop.example/search?q=trail%20shoes&limit=20#top', raw: 'Host: shop.example\nContent-Length: 0\n\n' };

  // GET to a form body: the fields move byte for byte, Content-Type follows, Content-Length is kept true.
  const form = swap(get, 'form');
  assert.equal(form.method, 'POST');
  assert.equal(form.url, 'https://shop.example/search#top');
  assert.equal(form.raw, 'Host: shop.example\nContent-Length: 24\nContent-Type: application/x-www-form-urlencoded\n\nq=trail%20shoes&limit=20');
  assert.match(form.note, /2 parameters/);
  // Straight back restores it exactly.
  const back = swap(form, 'get');
  same([back.method, back.url, back.raw], [get.method, get.url, get.raw]);
  assert.equal(back.swap, null);

  // GET to JSON: decoded values, repeated names as a list.
  const json = swap({ method: 'get', url: 'https://a.example/x?a=1&b=x+y&b=z', raw: 'Accept: */*\n\n' }, 'json');
  assert.equal(json.raw, 'Accept: */*\nContent-Type: application/json\n\n{"a":"1","b":["x y","z"]}');

  // A JSON body that was edited goes to the URL flattened: nested keys a[b], lists repeated.
  const edited = { method: 'POST', url: 'https://a.example/x', raw: 'Content-Type: application/json; charset=utf-8\n\n{"id":1042,"tags":["a","b c"],"who":{"name":"Maya"},"on":true,"n":null}' };
  const toUrl = swap(edited, 'get');
  assert.equal(toUrl.method, 'GET');
  assert.equal(toUrl.url, 'https://a.example/x?id=1042&tags=a&tags=b%20c&who%5Bname%5D=Maya&on=true&n=');
  assert.equal(toUrl.raw, '\n');
  // ...and back again restores the original JSON, numbers and all.
  assert.equal(swap(toUrl, 'json').raw, edited.raw);

  // POST keeps its body method; an existing query joins the body.
  const put = swap({ method: 'PUT', url: 'https://a.example/x?b=2', raw: 'Content-Type: application/x-www-form-urlencoded\n\na=1' }, 'form');
  same([put.method, put.url, put.raw], ['PUT', 'https://a.example/x', 'Content-Type: application/x-www-form-urlencoded\n\na=1&b=2']);
  // Form body to JSON in place.
  assert.equal(swap({ method: 'POST', url: 'https://a.example/x', raw: 'Content-Type: application/x-www-form-urlencoded\n\na=1&b=%C3%A9' }, 'json').raw, 'Content-Type: application/json\n\n{"a":"1","b":"é"}');

  // Multipart text fields move; files are left out and said so.
  const mp = swap({ method: 'POST', url: 'https://a.example/up', raw: 'Content-Type: multipart/form-data; boundary=XX\n\n--XX\nContent-Disposition: form-data; name="title"\n\nHello\n--XX\nContent-Disposition: form-data; name="f"; filename="a.png"\n\nPNG\n--XX--\n' }, 'get');
  assert.equal(mp.url, 'https://a.example/up?title=Hello');
  assert.match(mp.note, /1 file/);

  // Run's position marks survive the move both ways.
  const run = swap({ method: 'GET', url: `https://a.example/o?id=${W.MARK}7${W.MARK}`, raw: '' }, 'json');
  assert.equal(run.raw, `Content-Type: application/json\n\n{"id":"${W.MARK}7${W.MARK}"}`);
  run.swap = null;
  assert.equal(swap(run, 'get').url, `https://a.example/o?id=${W.MARK}7${W.MARK}`);

  // XML both ways: nesting kept, values escaped, the root's name carried back.
  const toXml = swap({ method: 'GET', url: 'https://a.example/x?id=7&who%5Bname%5D=Maya&q=a%3Cb', raw: '' }, 'xml');
  assert.equal(toXml.raw, 'Content-Type: application/xml\n\n<?xml version="1.0" encoding="UTF-8"?>\n<root><id>7</id><who><name>Maya</name></who><q>a&lt;b</q></root>');
  assert.match(toXml.note, /an XML body/);
  same([swap(toXml, 'get').url], ['https://a.example/x?id=7&who%5Bname%5D=Maya&q=a%3Cb']);
  const fromXml = { method: 'POST', url: 'https://a.example/x', raw: 'Content-Type: text/xml\n\n<?xml version="1.0"?>\n<!-- c --><order id="1"><item>Shoe &amp; sock</item><qty>2</qty><note><![CDATA[<b>]]></note></order>' };
  assert.equal(swap(fromXml, 'json').raw, 'Content-Type: application/json\n\n{"item":"Shoe & sock","qty":"2","note":"<b>"}');
  assert.equal(swap(fromXml, 'get').url, 'https://a.example/x?item=Shoe%20%26%20sock&qty=2&note=%3Cb%3E');
  const jsonToXml = swap(edited, 'xml');
  assert.equal(jsonToXml.raw, 'Content-Type: application/xml\n\n<?xml version="1.0" encoding="UTF-8"?>\n<root><id>1042</id><tags>a</tags><tags>b c</tags><who><name>Maya</name></who><on>true</on><n></n></root>');
  assert.equal(swap(jsonToXml, 'json').raw, edited.raw);
  assert.equal(W.bodyKind('application/xml', '<a><b>1</a>'), 'badxml');
  assert.equal(W.bodyKind('', '<!DOCTYPE a [<!ENTITY x "y">]><a>&x;</a>'), 'other');
  assert.equal(W.bodyKind('', '<a/>'), 'xml');

  // Bodies that are not parameters stay put.
  assert.match(W.swapParams({ method: 'POST', url: 'https://a.example/', raw: 'Content-Type: text/plain\n\nhello' }, 'get').error, /not form fields, JSON or XML/);
  assert.equal(W.bodyKind('', 'a=1&b=2'), 'form');
  assert.equal(W.bodyKind('', '{"a":1}'), 'json');
  assert.equal(W.bodyKind('application/json', '{"a":'), 'badjson');
}

// Live encodings: the editor colors only the marks the engine knows.
{
  const B = load('app/bench.js')(['encMarkRuns', 'LIVE_ENCODINGS']);
  same(B.encMarkRuns([['', 'id=«base64:«url:a»»&x=«nope:1»']]), [['', 'id='], ['hl-enc', '«base64:'], ['hl-enc', '«url:'], ['', 'a'], ['hl-enc', '»'], ['hl-enc', '»'], ['', '&x=«nope:1'], ['hl-enc', '»']]);
  // The names match the engine's list (crate::encodings::ENCODINGS).
  const rust = readFileSync(new URL('../crates/plonix-core/src/encodings.rs', import.meta.url), 'utf8');
  same(B.LIVE_ENCODINGS.map(([n]) => n), [...rust.matchAll(/Encoding \{ name: "([^"]+)"/g)].map((m) => m[1]));
}

console.log('UI checks passed');
// The scripts may leave timers running in their context.
process.exit(0);
