// Plonix window: Tokens: JSON web tokens seen in traffic, decoded, signed again, and checks for how the app verifies them.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   Tokens
   Lists every JSON web token the captured requests carried, once each,
   with whose it is and when it runs out. A token can be edited and signed
   again (no signature, alg none, a secret, a fresh key in its header), its
   secret guessed offline, and opened on the Bench in its request. Checks
   sends the request again with changed copies of the token and reads which
   ones the app took. Nothing sends on its own.
   ====================================================================== */

const TK = { data: null, sel: null, one: null, header: '', payload: '', sign: 'keep', secret: '', built: null, tab: 'token', user: '', guessed: undefined, report: null, running: false, err: null };

/** Whether a request carries something shaped like a JSON web token. */
function hasToken(ex) {
  return /eyJ[A-Za-z0-9_-]{6,}\.eyJ[A-Za-z0-9_-]*\./.test((ex.req_headers || []).map(([, v]) => v).join('\n') + (ex.url || '') + (ex.req_text || ''));
}

const tkKey = (t) => (t ? t.id + ':' + t.token : '');

async function renderTokens(main) {
  const wrap = h('div', { class: 'mapwrap gqlwrap' });
  append(wrap, [h('div', { class: 'hostlist gqllist', id: 'tklist' }), widthGrip(wrap, 'plonix.tokensw', '--mapw'), h('div', { class: 'hostdetail gqldetail', id: 'tkdetail' })]);
  clear(
    main,
    h(
      'div',
      { class: 'view' },
      h(
        'div',
        { class: 'toolbar', id: 'tkbar' },
        backButton(),
        h('h2', { text: 'Tokens' }),
        h('span', { class: 'hint', text: 'JSON web tokens in your traffic.' }),
        h('span', { class: 'grow' }),
        h('button', { class: 'iconbtn', text: '↻', title: 'Refresh: read the traffic again', 'aria-label': 'Refresh', onclick: () => loadTokens() }),
      ),
      h('div', { class: 'traffic' }, wrap, h('div', { id: 'inspslot' })),
    ),
  );
  await loadTokens();
}

async function loadTokens() {
  try {
    TK.data = await api('/api/tokens');
  } catch (e) {
    return clear($('#tklist') || document.createElement('div'), h('div', { class: 'rerr', text: e.message }));
  }
  const ts = TK.data.tokens;
  if (!ts.some((t) => tkKey(t) === TK.sel)) {
    const first = ts.find((t) => t.in_scope && !t.summary.unsigned) || ts.find((t) => t.in_scope) || ts[0];
    TK.sel = tkKey(first);
    TK.one = null;
  }
  drawTokenList();
  if (!TK.sel) return drawTokensEmpty();
  if (!TK.one || tkKey(TK.one) !== TK.sel) await tokenOpen(TK.sel);
  else drawTokenDetail();
}

function drawTokensEmpty() {
  const d = $('#tkdetail');
  if (!d) return;
  clear(d, h('div', { class: 'empty gqlempty' }, h('h3', { text: 'No tokens yet' }), h('p', { text: 'Sign in to an app that uses JSON web tokens through Plonix. Each token its requests carry shows up here, decoded.' })));
}

/** “in 12 min”, “3 h ago”: when a token runs out, from now. */
function tkWhen(exp) {
  if (exp == null) return '';
  const d = exp - Date.now() / 1000;
  const a = Math.abs(d);
  const t = a < 90 ? `${Math.round(a)} s` : a < 5400 ? `${Math.round(a / 60)} min` : a < 172800 ? `${Math.round(a / 3600)} h` : `${Math.round(a / 86400)} days`;
  return d >= 0 ? `in ${t}` : `${t} ago`;
}

function drawTokenList() {
  const box = $('#tklist');
  if (!box || !TK.data) return;
  const ts = TK.data.tokens;
  if (!ts.length) return clear(box, h('div', { class: 'empty', text: 'Nothing yet.' }));
  clear(
    box,
    h(
      'div',
      { class: 'gqlrows' },
      ts.map((t) =>
        h(
          'div',
          { class: 'hostrow gqlrow tkrow' + (tkKey(t) === TK.sel ? ' on' : ''), onclick: () => tokenOpen(tkKey(t)) },
          h(
            'div',
            { class: 'hn' },
            h('span', { class: 'gqk tk' + (t.summary.unsigned ? ' bad' : ''), text: (t.summary.alg || '?').slice(0, 2), title: t.summary.alg || 'no alg' }),
            h('span', { text: t.summary.who || `${t.place} ${t.name}`.trim(), title: t.summary.who || '' }),
            t.count > 1 ? h('span', { class: 'gqcount', text: '×' + t.count, title: `Carried by ${t.count} requests` }) : null,
          ),
          h(
            'div',
            { class: 'hm' },
            h('span', { class: 'mono', text: `${t.place === 'header' ? t.name : t.place + ' ' + t.name} · ${t.host}` }),
            t.summary.expired ? h('span', { class: 'techchip', text: 'expired' }) : null,
            t.in_scope ? null : h('span', { class: 'techchip', text: 'out of scope' }),
          ),
        ),
      ),
    ),
  );
}

async function tokenOpen(key) {
  TK.sel = key;
  TK.report = null;
  TK.err = null;
  TK.built = null;
  TK.guessed = undefined;
  drawTokenList();
  const t = TK.data && TK.data.tokens.find((x) => tkKey(x) === key);
  if (!t) return;
  try {
    TK.one = await api(`/api/tokens/one?id=${t.id}&token=${encodeURIComponent(t.token)}`);
  } catch (e) {
    TK.one = null;
    return clear($('#tkdetail'), h('div', { class: 'rerr', text: e.message }));
  }
  TK.header = tkPretty(TK.one.parts.header);
  TK.payload = tkPretty(TK.one.parts.payload);
  TK.sign = 'keep';
  try {
    const last = await api(`/api/tokens/test?id=${t.id}&token=${encodeURIComponent(t.token)}`);
    if (last.rows && last.rows.length) TK.report = last;
  } catch (_) {}
  drawTokenDetail();
}

/** JSON laid out for editing; text that is not JSON stays as it is. */
function tkPretty(text) {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch (_) {
    return text;
  }
}
/** The editor's JSON compacted again, or the original text when nothing changed. */
function tkCompact(edited, original) {
  try {
    const a = JSON.parse(edited);
    return JSON.stringify(a) === JSON.stringify(JSON.parse(original)) ? original : JSON.stringify(a);
  } catch (_) {
    return edited;
  }
}

function drawTokenDetail() {
  const d = $('#tkdetail');
  if (!d || !TK.one) return;
  const tabs = h(
    'div',
    { class: 'seg samlseg' },
    [
      ['token', 'Token'],
      ['checks', 'Checks'],
    ].map(([k, lbl]) => h('button', { id: 'tktab-' + k, class: TK.tab === k ? 'on' : '', text: lbl, onclick: () => ((TK.tab = k), drawTokenDetail()) })),
  );
  const head = h('div', { class: 'gqlhead' }, h('h3', { text: TK.one.summary.who || 'Token' }), h('span', { class: 'count mono', text: `${TK.one.method} ${TK.one.url.split('?')[0]}` }), h('span', { class: 'grow' }), tabs);
  clear(d, h('div', { class: 'gqlpad samlpad' }, head, tokenFacts(TK.built ? TK.built.summary : TK.one.summary), TK.tab === 'checks' ? tokenChecks() : tokenEditor()));
}

function tokenFacts(s) {
  if (!s) return null;
  const fact = (k, v, cls) => (v ? h('span', { class: 'samlfact' + (cls ? ' ' + cls : '') }, h('span', { class: 'k', text: k }), h('span', { class: 'v mono', text: v, title: v })) : null);
  const keys = TK.one.keys || [];
  return h(
    'div',
    { class: 'samlfacts' },
    fact('User', s.who),
    fact('Alg', s.alg || 'none'),
    fact('Key id', s.kid),
    fact('From', s.issuer),
    s.exp != null ? fact(s.expired ? 'Expired' : 'Expires', tkWhen(s.exp), s.expired ? 'expired' : '') : fact('Expires', 'never', 'expired'),
    s.unsigned ? h('span', { class: 'samlsig bad', text: 'Not signed' }) : null,
    keys.length ? h('span', { class: 'samlsig', text: `${keys.length} public key${keys.length === 1 ? '' : 's'} seen`, title: keys.map((k) => `${k.kid || 'key'} from ${k.from}`).join('\n') }) : null,
    TK.guessed ? h('span', { class: 'samlsig bad', text: `Secret: ${TK.guessed === '' ? '(empty)' : TK.guessed}`, title: 'This secret signs the token: anyone who knows it can make their own.' }) : null,
  );
}

const TK_SIGNS = [
  ['keep', 'Keep its signature'],
  ['empty', 'No signature'],
  ['none', 'alg none'],
  ['hmac', 'Sign with a secret'],
  ['newkey', 'New key, in the header'],
];

function tokenEditor() {
  const one = TK.one;
  const area = (id, key, label) =>
    h(
      'div',
      { class: 'tkpart' },
      h('div', { class: 'lbl', text: label }),
      h('textarea', { id, class: 'samlxml tkjson mono', spellcheck: 'false', value: TK[key], oninput: (e) => ((TK[key] = e.target.value), (TK.built = null), tkRefreshOut()) }),
    );
  const sign = h(
    'select',
    { id: 'tksign', class: 'tksign', onchange: (e) => ((TK.sign = e.target.value), (TK.built = null), drawTokenDetail()) },
    TK_SIGNS.map(([k, lbl]) => h('option', { value: k, text: lbl, selected: TK.sign === k })),
  );
  const secret = TK.sign === 'hmac' ? h('input', { id: 'tksecret', class: 'samluser mono', type: 'text', spellcheck: 'false', placeholder: 'secret', value: TK.secret, oninput: (e) => ((TK.secret = e.target.value), (TK.built = null), tkRefreshOut()) }) : null;
  const hs = (one.summary.alg || '').startsWith('HS');
  const bar = h(
    'div',
    { class: 'samlbar' },
    h('label', { class: 'samllbl', for: 'tksign', text: 'Sign' }),
    sign,
    secret,
    h('button', { id: 'tkmake', class: 'btn sm', text: 'Make token', onclick: () => tkBuild() }),
    h('span', { class: 'grow' }),
    hs ? h('button', { id: 'tkguess', class: 'btn sm', text: TK.guessed === null ? 'No common secret' : 'Guess the secret', disabled: TK.guessed === null, title: 'Try common secrets against it, here on your computer. Nothing is sent.', onclick: () => tkGuess() }) : null,
    h('button', { class: 'btn sm', text: 'Reset', onclick: () => ((TK.header = tkPretty(one.parts.header)), (TK.payload = tkPretty(one.parts.payload)), (TK.sign = 'keep'), (TK.built = null), drawTokenDetail()) }),
  );
  return [bar, h('div', { class: 'tkparts' }, area('tkheader', 'header', 'Header'), area('tkpayload', 'payload', 'Claims')), h('div', { id: 'tkout' }, tkOut())];
}

function tkOut() {
  if (!TK.built) return h('div', { class: 'muted tkhint', text: 'Edit the claims, pick how to sign, then Make token.' });
  return h(
    'div',
    { class: 'tkbuilt' },
    h('div', { class: 'mono tktoken', id: 'tktoken', text: TK.built.token }),
    h(
      'div',
      { class: 'samlbar' },
      h('button', { class: 'btn sm', text: 'Copy', onclick: () => (navigator.clipboard.writeText(TK.built.token), toast('Copied', 'ok')) }),
      h('button', { id: 'tkbench', class: 'btn sm primary', text: 'Open in Bench', title: 'The request that carried it, with this token in its place', onclick: () => tkToBench(TK.built.token) }),
    ),
  );
}

function tkRefreshOut() {
  const o = $('#tkout');
  if (o) clear(o, tkOut());
}

async function tkBuild() {
  const p = TK.one.parts;
  try {
    TK.built = await api('/api/tokens/build', {
      method: 'POST',
      body: { header: tkCompact(TK.header, p.header), payload: tkCompact(TK.payload, p.payload), sign: TK.sign, signature: p.signature, secret: TK.secret, alg: TK.sign === 'hmac' && (TK.one.summary.alg || '').startsWith('HS') ? TK.one.summary.alg : '' },
    });
  } catch (e) {
    return toast(e.message, 'err');
  }
  drawTokenDetail();
}

async function tkGuess() {
  const btn = $('#tkguess');
  if (btn) (btn.disabled = true), (btn.textContent = 'Trying…');
  try {
    const r = await api('/api/tokens/guess', { method: 'POST', body: { id: TK.one.id, token: TK.one.token } });
    TK.guessed = r.secret;
    if (r.secret != null) {
      TK.secret = r.secret;
      toast(`The secret is “${r.secret}”. Sign with a secret now makes tokens the app trusts.`, 'ok');
    } else toast('None of the common secrets sign it.', 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
  drawTokenDetail();
}

/** Opens the request that carried the token on the Bench, with `token` in its place. */
async function tkToBench(token, name) {
  const one = TK.one;
  if (!one) return;
  const before = R.tabs.length;
  await sendToBench(one.id);
  const tab = R.tabs.length > before ? R.tabs[R.tabs.length - 1] : null;
  if (!tab) return;
  tab.url = tab.url.split(one.token).join(token);
  tab.raw = (tab.raw || '').split(one.token).join(token);
  tab.name = name || 'Token test';
  saveBench();
  if (S.view === 'bench') renderBench($('#main'));
}

/* ---- checks ---- */

function tokenChecks() {
  const s = TK.one.summary;
  const user = h('input', { id: 'tkuser', class: 'samluser mono', type: 'text', spellcheck: 'false', value: TK.user, placeholder: s.who ? `instead of ${s.who}` : 'someone else', oninput: (e) => (TK.user = e.target.value) });
  const run = h('button', { id: 'tkrun', class: 'btn sm primary', text: TK.running ? 'Running…' : 'Run checks', disabled: TK.running || !TK.one.in_scope, title: TK.one.in_scope ? 'Send the request again, then once with each changed token' : 'Accept this host in Scope first', onclick: () => tkRun() });
  const t = TK.data && TK.data.tokens.find((x) => tkKey(x) === TK.sel);
  const reqs = (t && t.requests) || [];
  const pick =
    reqs.length > 1
      ? h(
          'select',
          { id: 'tkreq', class: 'tksign tkreq', title: 'The request to send the changed tokens in. Pick one that fails without a valid token.', onchange: (e) => tkUseRequest(Number(e.target.value)) },
          reqs.map((q) => h('option', { value: q.id, text: `${q.method} ${q.host}${q.path}${q.in_scope ? '' : ' (out of scope)'}`, selected: q.id === TK.one.id })),
        )
      : null;
  const setup = h(
    'div',
    { class: 'samlbar' },
    pick ? h('label', { class: 'samllbl', for: 'tkreq', text: 'In' }) : null,
    pick,
    h('label', { class: 'samllbl', for: 'tkuser', text: 'Claim to be' }),
    user,
    run,
    TK.guessed ? h('span', { class: 'muted', text: 'Includes copies signed with the guessed secret.' }) : null,
  );
  const r = TK.report;
  if (TK.err) return [setup, h('div', { class: 'rerr', text: TK.err })];
  if (!r) return [setup, h('p', { class: 'muted', text: 'Sends this request again, then once with each changed token, and shows which ones the app took.' })];
  const cell = (c) => (c.error ? h('span', { class: 'gqerr', text: c.error }) : [h('b', { text: c.status ?? '—' }), c.location ? h('span', { class: 'mono', text: ' → ' + c.location }) : null, h('span', { class: 'muted', text: ` · ${c.len} B` })]);
  const rows = [
    h('tr', { class: 'samlorig', onclick: () => r.original && showExchange(r.original.exchange_id), title: 'Open the answer' }, h('td', { text: 'Original' }), h('td', null, r.original ? cell(r.original) : '—'), h('td')),
    ...r.rows.map((row) => {
      const v = row.control ? { text: 'Refusal', cls: '', why: 'What a refusal looks like' } : SAML_VERDICT[row.verdict] || SAML_VERDICT.unclear;
      const hit = !row.control && row.verdict === 'accepted';
      return h(
        'tr',
        { class: hit ? 'samlhit' : '', onclick: (e) => !e.target.closest('button') && showExchange(row.cell.exchange_id), title: row.what },
        h('td', null, h('span', { text: row.label })),
        h('td', null, cell(row.cell)),
        h(
          'td',
          null,
          h('span', { class: 'samlv ' + v.cls, text: v.text, title: v.why }),
          hit ? h('button', { class: 'link', text: 'Bench', title: 'Open this token in its request on the Bench', onclick: () => tkToBench(row.token, row.label) }) : null,
          hit ? h('button', { class: 'link', text: 'Finding', title: 'Add to Findings with these requests attached', onclick: (e) => tkFinding(row, e.currentTarget) }) : null,
        ),
      );
    }),
  ];
  return [setup, r.note ? h('div', { class: 'samlnote', text: r.note }) : null, h('table', { class: 'actable samltable' }, h('thead', null, h('tr', null, h('th', { text: 'Check' }), h('th', { text: 'Answer' }), h('th', { text: '' }))), h('tbody', null, rows))];
}

/** Runs the checks in another request that carried the same token. */
async function tkUseRequest(id) {
  const t = TK.data && TK.data.tokens.find((x) => tkKey(x) === TK.sel);
  if (!t) return;
  try {
    const one = await api(`/api/tokens/one?id=${id}&token=${encodeURIComponent(t.token)}`);
    TK.one = one;
    TK.report = null;
    const last = await api(`/api/tokens/test?id=${id}&token=${encodeURIComponent(t.token)}`).catch(() => null);
    if (last && last.rows && last.rows.length) TK.report = last;
  } catch (e) {
    toast(e.message, 'err');
  }
  drawTokenDetail();
}

async function tkRun() {
  TK.running = true;
  TK.err = null;
  drawTokenDetail();
  try {
    TK.report = await api('/api/tokens/test', { method: 'POST', body: { id: TK.one.id, token: TK.one.token, user: TK.user || null, secret: TK.guessed || null } });
  } catch (e) {
    TK.err = e.message;
  }
  TK.running = false;
  if (S.view === 'tokens') drawTokenDetail();
}

async function tkFinding(row, btn) {
  const r = TK.report;
  const who = r.user ? ` claiming to be ${r.user}` : '';
  const body = {
    title: `Token: the app takes a token with ${row.label.toLowerCase()}`,
    severity: 'high',
    description: [row.what, '', `Sent to ${r.url}${who}. The original answered ${r.original ? r.original.status : '—'}; this copy answered ${row.cell.status ?? '—'}, the same way.`].join('\n'),
    exchange_ids: [r.id, r.original && r.original.exchange_id, row.cell.exchange_id].filter((v, i, a) => v && a.indexOf(v) === i),
  };
  try {
    await api('/api/findings', { method: 'POST', body });
    if (btn) (btn.textContent = 'Added'), (btn.disabled = true);
    toast('Added to Findings. Check the severity there.', 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}

/** From the Lens: open the Tokens screen on this request's token. */
async function openInTokens(ex) {
  if (!(await useTool('tokens', 'Open in Tokens'))) return;
  TK.sel = null;
  TK.one = null;
  TK.tab = 'token';
  leaveTo('tokens');
  // Pick this request's token once the list is in.
  const want = ex.id;
  const wait = setInterval(() => {
    if (!TK.data) return;
    clearInterval(wait);
    const t = TK.data.tokens.find((x) => x.id === want);
    if (t && tkKey(t) !== TK.sel) tokenOpen(tkKey(t));
  }, 100);
  setTimeout(() => clearInterval(wait), 5000);
}
