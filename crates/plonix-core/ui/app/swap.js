/* =======================================================================
   Bench: move a request's parameters between the URL and the body
   One click turns GET /search?q=x&limit=20 into a POST with q=x&limit=20 as
   a form (or JSON) body and the Content-Type to match, and back again. The
   way back restores the request exactly as it was, types and all, unless it
   was edited in between; then the parameters are carried over as they are.
   ===================================================================== */

/** Methods that normally carry no body: their parameters live in the URL. */
const URL_METHODS = ['GET', 'HEAD', 'DELETE', 'OPTIONS', 'TRACE'];
const usesUrl = (method) => URL_METHODS.includes((method || 'GET').trim().toUpperCase() || 'GET');
const SWAP_FMT_KEY = 'plonix.bench.bodyFormat';
const FORM_TYPE = 'application/x-www-form-urlencoded';
const JSON_TYPE = 'application/json';

/** Percent-decodes one query or form part; a bad escape stays as typed. */
function qsDecode(s) {
  try {
    return decodeURIComponent(s.replace(/\+/g, ' '));
  } catch (_) {
    return s;
  }
}
/** Percent-encodes one part, keeping Run's • position marks as they are. */
const qsEncode = (s) => String(s).split(MARK).map(encodeURIComponent).join(MARK);

/** The query string's name=value pairs, still encoded as written. */
function qsPairs(qs) {
  return (qs || '')
    .split('&')
    .filter((p) => p !== '')
    .map((p) => {
      const i = p.indexOf('=');
      return i < 0 ? [p, null] : [p.slice(0, i), p.slice(i + 1)];
    });
}
const qsJoin = (pairs) => pairs.map(([k, v]) => (v == null ? k : k + '=' + v)).join('&');

/** A URL taken apart around its query: what comes before, the query, and the #fragment. */
function urlParts(url) {
  const u = url || '';
  const hashAt = u.indexOf('#');
  const hash = hashAt < 0 ? '' : u.slice(hashAt);
  const rest = hashAt < 0 ? u : u.slice(0, hashAt);
  const q = rest.indexOf('?');
  return q < 0 ? { base: rest, query: '', hash } : { base: rest.slice(0, q), query: rest.slice(q + 1), hash };
}

/** tab.raw taken apart: header lines and body. */
function rawParts(raw) {
  const t = (raw || '').replace(/\r\n/g, '\n');
  const cut = t.indexOf('\n\n');
  const head = cut < 0 ? t.replace(/\n+$/, '') : t.slice(0, cut);
  return { lines: head ? head.split('\n') : [], body: cut < 0 ? '' : t.slice(cut + 2) };
}
const rawJoin = (lines, body) => (lines.length ? lines.join('\n') + '\n' : '') + '\n' + body;
const isHeader = (line, name) => line.slice(0, line.indexOf(':')).trim().toLowerCase() === name;
const headerOf = (lines, name) => {
  const l = lines.find((x) => x.includes(':') && isHeader(x, name));
  return l ? l.slice(l.indexOf(':') + 1).trim() : '';
};
const dropHeader = (lines, name) => lines.filter((l) => !(l.includes(':') && isHeader(l, name)));
/** Sets a header in place, or adds it at the end of the headers. */
function setHeader(lines, name, value) {
  const i = lines.findIndex((l) => l.includes(':') && isHeader(l, name));
  const proper = name.replace(/(^|-)([a-z])/g, (_, d, c) => d + c.toUpperCase());
  const out = lines.slice();
  if (i < 0) out.push(proper + ': ' + value);
  else out[i] = lines[i].slice(0, lines[i].indexOf(':')) + ': ' + value;
  return out;
}

/** What a body holds: empty, form, json, multipart, or other. */
function bodyKind(ct, body) {
  const c = (ct || '').toLowerCase();
  const b = (body || '').trim();
  if (!b) return 'empty';
  if (c.includes('multipart/form-data')) return 'multipart';
  if (c.includes('x-www-form-urlencoded')) return 'form';
  if (c.includes('json') || (!c && /^[{[]/.test(b))) {
    try {
      JSON.parse(b);
      return 'json';
    } catch (_) {
      return c.includes('json') ? 'badjson' : 'other';
    }
  }
  if (!c && /^[^\s=&]+(=[^\s&]*)?(&[^\s=&]+(=[^\s&]*)?)*$/.test(b)) return 'form';
  return 'other';
}

/** A JSON value as flat decoded pairs: nested keys as a[b], arrays of plain values as repeated keys. */
function jsonPairs(v, prefix, out) {
  if (v === null || typeof v !== 'object') {
    out.push([prefix, v == null ? '' : String(v)]);
  } else if (Array.isArray(v)) {
    const plain = v.every((x) => x === null || typeof x !== 'object');
    v.forEach((x, i) => jsonPairs(x, plain ? prefix : `${prefix}[${i}]`, out));
  } else {
    for (const [k, x] of Object.entries(v)) jsonPairs(x, prefix ? `${prefix}[${k}]` : k, out);
  }
  return out;
}

/** Decoded pairs as a JSON object; a name given more than once becomes a list. */
function pairsJson(pairs) {
  const o = {};
  for (const [k, v] of pairs) {
    if (!(k in o)) o[k] = v;
    else if (Array.isArray(o[k])) o[k].push(v);
    else o[k] = [o[k], v];
  }
  return o;
}

/** The text fields of a multipart body, and how many files were left out. */
function multipartPairs(ct, body) {
  const m = (ct || '').match(/boundary="?([^";]+)"?/i);
  if (!m) return null;
  const pairs = [];
  let files = 0;
  for (const part of body.replace(/\r\n/g, '\n').split('--' + m[1])) {
    const cut = part.indexOf('\n\n');
    if (cut < 0) continue;
    const head = part.slice(0, cut);
    const name = (head.match(/name="([^"]*)"/i) || [])[1];
    if (name == null) continue;
    if (/filename=/i.test(head)) {
      files++;
      continue;
    }
    pairs.push([name, part.slice(cut + 2).replace(/\n$/, '')]);
  }
  return { pairs, files };
}

/** The body's parameters as decoded pairs, or an error saying why they cannot move. */
function bodyPairs(ct, body) {
  const kind = bodyKind(ct, body);
  if (kind === 'empty') return { kind, pairs: [] };
  if (kind === 'form') return { kind, pairs: qsPairs(body.trim()).map(([k, v]) => [qsDecode(k), v == null ? null : qsDecode(v)]) };
  if (kind === 'json') {
    const v = JSON.parse(body);
    if (!v || typeof v !== 'object' || Array.isArray(v)) return { error: 'The JSON body is not an object of named values, so there are no parameters to move.' };
    return { kind, pairs: jsonPairs(v, '', []) };
  }
  if (kind === 'multipart') {
    const r = multipartPairs(ct, body);
    if (!r) return { error: 'The multipart body has no boundary in its Content-Type, so its fields cannot be read.' };
    return { kind, pairs: r.pairs, files: r.files };
  }
  if (kind === 'badjson') return { error: 'The body is not valid JSON yet. Fix it first, then move its parameters.' };
  return { error: 'The body is not form fields or JSON, so it cannot move into the URL. Change the method in the box instead.' };
}

const plainReq = (r) => ({ method: (r.method || 'GET').trim().toUpperCase() || 'GET', url: r.url || '', raw: r.raw || '' });
const sameSwapReq = (a, b) => !!a && !!b && a.method === b.method && a.url === b.url && a.raw === b.raw;

/**
 * Moves the request's parameters. `to` is 'get' (body into the query string,
 * method GET), or 'form' / 'json' (query string into a body of that kind,
 * method POST unless it already has a body method). An existing body comes
 * along in the new format. Returns { req, note, swap } or { error }.
 */
function swapParams(tab, to) {
  const cur = plainReq(tab);
  // The way straight back restores the request exactly as it was.
  const s = tab.swap;
  if (s && sameSwapReq(cur, s.to) && s.back === to) return { req: { ...s.from }, note: 'Back as it was before.', swap: null };
  const { base, query, hash } = urlParts(cur.url);
  const { lines, body } = rawParts(cur.raw);
  const ct = headerOf(lines, 'content-type');
  const fromBody = bodyPairs(ct, body);
  if (fromBody.error) return { error: fromBody.error };
  const fromUrl = qsPairs(query);
  const moved = (n) => `${n} parameter${n === 1 ? '' : 's'}`;
  let req, note;

  if (to === 'get') {
    const enc = fromBody.kind === 'form' ? qsPairs(body.trim()) : fromBody.pairs.map(([k, v]) => [qsEncode(k), v == null ? null : qsEncode(v)]);
    const q = qsJoin([...fromUrl, ...enc]);
    req = { method: 'GET', url: base + (q ? '?' + q : '') + hash, raw: rawJoin(dropHeader(dropHeader(lines, 'content-type'), 'content-length'), '') };
    note = enc.length ? `Moved ${moved(enc.length)} into the URL.` : 'Switched to GET. The body was empty.';
    if (fromBody.files) note += ` ${fromBody.files} file${fromBody.files === 1 ? '' : 's'} could not go into a URL and ${fromBody.files === 1 ? 'was' : 'were'} left out.`;
  } else {
    const fmt = to === 'json' ? 'json' : 'form';
    const fromBack = fromBody.kind === 'empty' ? null : fromBody.kind;
    if (fromBody.kind === fmt && !fromUrl.length && !usesUrl(cur.method)) return { error: `The body is already ${fmt === 'json' ? 'JSON' : 'a form'}.` };
    let text;
    if (fmt === 'form') {
      // Form fields stay byte for byte as they were written in the URL.
      const old = fromBody.kind === 'form' ? qsPairs(body.trim()) : fromBody.pairs.map(([k, v]) => [qsEncode(k), v == null ? null : qsEncode(v)]);
      text = qsJoin([...old, ...fromUrl]);
    } else {
      const old = fromBody.kind === 'json' ? JSON.parse(body) : pairsJson(fromBody.pairs.map(([k, v]) => [k, v == null ? '' : v]));
      for (const [k, v] of fromUrl) {
        const dk = qsDecode(k), dv = v == null ? '' : qsDecode(v);
        if (!(dk in old)) old[dk] = dv;
        else if (Array.isArray(old[dk])) old[dk].push(dv);
        else old[dk] = [old[dk], dv];
      }
      text = Object.keys(old).length || fromBody.kind !== 'empty' ? JSON.stringify(old) : '';
    }
    let hdrs = lines;
    const keepCt = fmt === 'json' ? /json/i.test(ct) : /x-www-form-urlencoded/i.test(ct);
    if (!keepCt) hdrs = setHeader(hdrs, 'content-type', fmt === 'json' ? JSON_TYPE : FORM_TYPE);
    if (headerOf(hdrs, 'content-length')) hdrs = setHeader(hdrs, 'content-length', String(new TextEncoder().encode(withoutMarks(text)).length));
    req = { method: usesUrl(cur.method) ? 'POST' : cur.method, url: base + hash, raw: rawJoin(hdrs, text) };
    const label = fmt === 'json' ? 'a JSON body' : 'a form body';
    if (fromUrl.length) note = `Moved ${moved(fromUrl.length)} into ${label}.`;
    else if (fromBody.kind !== 'empty' && fromBody.kind !== fmt) note = `The body is now ${label}.`;
    else note = `Switched to ${req.method}. The URL had no parameters to move.`;
    return { req, note, swap: { from: cur, to: req, back: usesUrl(cur.method) ? 'get' : fromBack } };
  }
  return { req, note, swap: { from: cur, to: req, back: fromBody.kind === 'json' ? 'json' : 'form' } };
}

/** Which way the main button goes for this request, and in what body format. */
function swapTarget(tab) {
  if (!usesUrl(tab.method)) return 'get';
  const s = tab.swap;
  if (s && sameSwapReq(plainReq(tab), s.to) && (s.back === 'json' || s.back === 'form')) return s.back;
  return store(SWAP_FMT_KEY) === 'json' ? 'json' : 'form';
}

/** Applies a move to the open tab and redraws the Bench. */
function applySwap(tab, main, to) {
  if (!tab) return;
  if (tab.bodyB64 && !rawParts(tab.raw).body) return toast('This request has a binary body, which cannot move into the URL.', 'err');
  const r = swapParams(tab, to);
  if (r.error) return toast(r.error, 'err');
  Object.assign(tab, r.req, { error: null });
  tab.swap = r.swap;
  if (to !== 'get') store(SWAP_FMT_KEY, to);
  saveBench();
  proposalEdited(tab, main);
  renderBench(main);
  toast(r.note, 'ok');
}

/** ⇧⌘M on a Mac, Ctrl+Shift+M elsewhere. */
const SWAP_KEY_HINT = () => (ON_WINDOWS ? 'Ctrl+Shift+M' : '⇧⌘M');

/** The ⇄ control beside the method box: one click moves the parameters, ▾ picks the body format. */
function swapControl(tab, main) {
  const to = swapTarget(tab);
  const goGet = to === 'get';
  const main_ = h(
    'button',
    {
      id: 'swapbtn',
      title: goGet
        ? `Switch to GET: move the body's parameters into the URL  (${SWAP_KEY_HINT()})`
        : `Switch to POST: move the URL's parameters into ${to === 'json' ? 'a JSON' : 'a form'} body  (${SWAP_KEY_HINT()})`,
      'aria-label': goGet ? 'Move parameters into the URL' : 'Move parameters into the body',
      onclick: () => applySwap(tab, main, to),
    },
    h('span', { class: 'swapic', text: '⇄' }),
    goGet ? 'GET' : 'POST',
  );
  const more = h('button', { class: 'swapmore', text: '▾', title: 'Choose where the parameters go', 'aria-label': 'Choose where the parameters go', onclick: () => swapMenu(tab, main, more) });
  R.swap = () => applySwap(tab, main, swapTarget(tab));
  return h('span', { class: 'swapseg' }, main_, more);
}

function swapMenu(tab, main, anchor) {
  if ($('.swapmenu')) return closePopover();
  closePopover();
  const { lines, body } = rawParts(tab.raw);
  const kind = bodyKind(headerOf(lines, 'content-type'), body);
  const query = urlParts(tab.url).query;
  const onUrl = usesUrl(tab.method);
  const item = (to, title, sub, on) =>
    h('button', { role: 'menuitem', class: 'fbitem' + (on ? ' on' : ''), onclick: () => (closePopover(), applySwap(tab, main, to)) }, h('b', { text: title }), h('span', { class: 'mono', text: sub }));
  const sample = qsPairs(query).slice(0, 2);
  const fsample = sample.length ? qsJoin(sample) : 'name=value';
  const jsample = sample.length ? JSON.stringify(pairsJson(sample.map(([k, v]) => [qsDecode(k), v == null ? '' : qsDecode(v)]))) : '{"name":"value"}';
  const post = onUrl ? 'POST' : (tab.method || 'POST').toUpperCase();
  const menu = h(
    'div',
    { class: 'ctxmenu fbmenu swapmenu', role: 'menu', 'aria-label': 'Move parameters' },
    onUrl || query || kind !== 'form' ? item('form', `${post} with a form body`, fsample + '  ·  ' + FORM_TYPE, !onUrl && kind === 'form') : null,
    onUrl || query || kind !== 'json' ? item('json', `${post} with a JSON body`, jsample + '  ·  ' + JSON_TYPE, !onUrl && kind === 'json') : null,
    onUrl ? null : item('get', 'GET with a query string', '?' + (kind === 'empty' || kind === 'other' ? 'name=value' : 'the body’s fields'), false),
    h('div', { class: 'msep' }),
    h('div', { class: 'mnote', text: `Content-Type follows the body. Press ⇄ again to move them back exactly as they were. ${SWAP_KEY_HINT()} does the same from the keyboard.` }),
  );
  showPopover(menu, anchor.closest('.swapseg').getBoundingClientRect());
}
