// Plonix window: SAML: the sign-on messages seen in traffic, decoded and editable, and the signature checks.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   SAML
   Lists every SAML message the traffic carried (SAMLResponse or
   SAMLRequest, in a query string or a form), decoded to XML with its
   signatures checked. A message can be edited, stripped of its signatures
   or signed again with a fresh key, and opened on the Bench encoded the way
   it came. Checks sends the captured response again and then changed copies
   of it, and reads which ones the app took. Nothing sends on its own.
   ====================================================================== */

const SA = { data: null, sel: null, msg: null, xml: '', view: 'pretty', tab: 'message', user: '', report: null, running: false, err: null, live: null };

/** Whether a request carries a SAML message, as the Lens sees it. */
function isSaml(ex) {
  return /[?&]SAML(Response|Request)=/.test(ex.url || '') || /(^|&)SAML(Response|Request)=/.test(ex.req_text || '');
}

async function renderSaml(main) {
  const wrap = h('div', { class: 'mapwrap gqlwrap' });
  append(wrap, [h('div', { class: 'hostlist gqllist', id: 'samllist' }), widthGrip(wrap, 'plonix.samlw', '--mapw'), h('div', { class: 'hostdetail gqldetail', id: 'samldetail' })]);
  clear(
    main,
    h(
      'div',
      { class: 'view' },
      h(
        'div',
        { class: 'toolbar', id: 'samlbar' },
        backButton(),
        h('h2', { text: 'SAML' }),
        h('span', { class: 'hint', text: 'Sign-on messages in your traffic.' }),
        h('span', { class: 'grow' }),
        h('button', { class: 'iconbtn', text: '↻', title: 'Refresh: read the traffic again', 'aria-label': 'Refresh', onclick: () => loadSaml() }),
      ),
      h('div', { class: 'traffic' }, wrap, h('div', { id: 'inspslot' })),
    ),
  );
  await loadSaml();
}

async function loadSaml() {
  try {
    SA.data = await api('/api/saml');
  } catch (e) {
    return clear($('#samllist') || document.createElement('div'), h('div', { class: 'rerr', text: e.message }));
  }
  const ms = SA.data.messages;
  if (!ms.some((m) => m.id === SA.sel)) {
    SA.sel = (ms.find((m) => m.in_scope && m.param === 'SAMLResponse') || ms.find((m) => m.param === 'SAMLResponse') || ms[0] || {}).id || null;
    SA.msg = null;
  }
  drawSamlList();
  if (!SA.sel) return drawSamlEmpty();
  if (!SA.msg || SA.msg.id !== SA.sel) await samlOpen(SA.sel);
  else drawSamlDetail();
}

function drawSamlEmpty() {
  const d = $('#samldetail');
  if (!d) return;
  clear(
    d,
    h(
      'div',
      { class: 'empty gqlempty' },
      h('h3', { text: 'No SAML sign-ins yet' }),
      h('p', { text: 'Sign in to an app that uses single sign-on through Plonix. Each SAMLRequest and SAMLResponse shows up here, decoded.' }),
    ),
  );
}

function drawSamlList() {
  const box = $('#samllist');
  if (!box || !SA.data) return;
  const ms = SA.data.messages;
  if (!ms.length) return clear(box, h('div', { class: 'empty', text: 'Nothing yet.' }));
  clear(
    box,
    h(
      'div',
      { class: 'gqlrows' },
      ms.map((m) =>
        h(
          'div',
          { class: 'hostrow gqlrow samlrow' + (m.id === SA.sel ? ' on' : ''), onclick: () => samlOpen(m.id) },
          h(
            'div',
            { class: 'hn' },
            h('span', { class: 'gqk saml' + (m.param === 'SAMLResponse' ? ' resp' : ''), text: m.param === 'SAMLResponse' ? 'R' : 'Q', title: m.param }),
            h('span', { text: m.name_id || m.kind || m.param, title: m.name_id || '' }),
            m.signatures ? h('span', { class: 'gqcount', text: '✎' + m.signatures, title: `${m.signatures} signature${m.signatures === 1 ? '' : 's'}` }) : null,
          ),
          h('div', { class: 'hm' }, h('span', { class: 'mono', text: `${m.method} ${m.host}${m.path}` }), m.in_scope ? null : h('span', { class: 'techchip', text: 'out of scope' })),
        ),
      ),
    ),
  );
}

async function samlOpen(id) {
  SA.sel = id;
  SA.report = null;
  SA.err = null;
  drawSamlList();
  try {
    SA.msg = await api('/api/saml/message?id=' + id);
  } catch (e) {
    SA.msg = null;
    return clear($('#samldetail'), h('div', { class: 'rerr', text: e.message }));
  }
  SA.xml = SA.msg.message.xml;
  SA.live = { summary: SA.msg.summary, pretty: SA.msg.pretty, problem: SA.msg.problem };
  if (SA.msg.message.param !== 'SAMLResponse') SA.tab = 'message';
  try {
    const last = await api('/api/saml/test?id=' + id);
    if (last.rows && last.rows.length) SA.report = last;
  } catch (_) {}
  drawSamlDetail();
}

const samlEdited = () => SA.msg && SA.xml !== SA.msg.message.xml;

function drawSamlDetail() {
  const d = $('#samldetail');
  if (!d || !SA.msg) return;
  const m = SA.msg;
  const resp = m.message.param === 'SAMLResponse';
  const tabs = h(
    'div',
    { class: 'seg samlseg' },
    [
      ['message', 'Message'],
      ['checks', 'Checks'],
    ].map(([k, lbl]) => h('button', { id: 'samltab-' + k, class: SA.tab === k ? 'on' : '', text: lbl, disabled: k === 'checks' && !resp, title: k === 'checks' && !resp ? 'Checks run on a SAML response' : null, onclick: () => ((SA.tab = k), drawSamlDetail()) })),
  );
  const head = h('div', { class: 'gqlhead' }, h('h3', { text: (SA.live && SA.live.summary && SA.live.summary.kind) || m.message.param }), h('span', { class: 'count mono', text: m.url.split('?')[0] }), h('span', { class: 'grow' }), tabs);
  clear(d, h('div', { class: 'gqlpad samlpad' }, head, samlFacts(), SA.tab === 'checks' && resp ? samlChecks() : samlMessage()));
}

/** Who it signs in, for what, until when, and its signatures, as chips. */
function samlFacts() {
  const live = SA.live || {};
  if (live.problem) return h('div', { class: 'rerr', text: live.problem });
  const s = live.summary;
  if (!s) return null;
  const fact = (k, v, cls) => (v ? h('span', { class: 'samlfact' + (cls ? ' ' + cls : '') }, h('span', { class: 'k', text: k }), h('span', { class: 'v mono', text: v, title: v })) : null);
  const sigs = s.signatures.map((g) => {
    const ok = g.digest_ok && g.signature_ok;
    const why = g.problem || (ok ? 'Matches the certificate the message carries' : !g.digest_ok ? 'The content changed after it was signed' : 'The signature value does not match');
    const cert = g.certificate ? `\n${g.certificate.subject}\nSHA-256 ${g.certificate.sha256}${g.certificate.expired ? '\nExpired' : ''}` : '';
    return h('span', { class: 'samlsig ' + (ok ? 'ok' : 'bad'), title: `${why}${cert}\n${g.signature_method}, ${g.canonicalization}` }, `${ok ? '✓' : '✗'} ${g.covers || 'signature'}`, g.weak ? h('span', { class: 'weak', text: 'SHA-1' }) : null, g.id_count > 1 ? h('span', { class: 'weak', text: `id ×${g.id_count}` }) : null);
  });
  return h(
    'div',
    { class: 'samlfacts' },
    fact('User', s.name_id),
    fact('From', s.issuer),
    fact('For', s.audience || s.destination),
    fact('Until', s.not_on_or_after, s.expired ? 'expired' : ''),
    s.encrypted ? h('span', { class: 'samlsig bad', text: 'Encrypted assertion', title: 'Plonix cannot open an encrypted assertion; the checks change only the response around it.' }) : null,
    sigs.length ? sigs : h('span', { class: 'samlsig bad', text: 'Not signed', title: 'No signature in the XML' + (SA.msg.message.query_signed ? '; the query string carries one' : '') }),
    SA.msg.message.query_signed ? h('span', { class: 'samlsig', text: 'Query signed', title: 'The URL carries its own Signature and SigAlg' }) : null,
  );
}

let samlTimer = null;
function samlRecheck() {
  clearTimeout(samlTimer);
  samlTimer = setTimeout(async () => {
    try {
      const r = await api('/api/saml/edit', { method: 'POST', body: { xml: SA.xml, action: 'check' } });
      SA.live = r;
      const f = $('#samldetail .samlfacts, #samldetail .samlpad > .rerr');
      const n = samlFacts();
      if (f && n) f.replaceWith(n);
      const reset = $('#samlreset');
      if (reset) reset.disabled = !samlEdited();
    } catch (_) {}
  }, 350);
}

async function samlEdit(action) {
  try {
    const r = await api('/api/saml/edit', { method: 'POST', body: { xml: SA.xml, action } });
    SA.xml = r.xml;
    SA.live = r;
    SA.view = 'raw';
    drawSamlDetail();
    toast(action === 'strip' ? 'Signatures taken out. Open it on the Bench to send it.' : 'Signed again with a new key. Open it on the Bench to send it.', 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}

function samlMessage() {
  const m = SA.msg;
  const live = SA.live || {};
  const seg = h(
    'div',
    { class: 'seg samlview' },
    [
      ['pretty', 'Pretty'],
      ['raw', 'Raw'],
    ].map(([k, lbl]) => h('button', { class: SA.view === k ? 'on' : '', text: lbl, title: k === 'raw' ? 'The exact XML, editable' : 'Laid out for reading', onclick: () => ((SA.view = k), drawSamlDetail()) })),
  );
  const signed = live.summary && live.summary.signatures.length;
  const bar = h(
    'div',
    { class: 'samlbar' },
    seg,
    h('span', { class: 'grow' }),
    signed ? h('button', { class: 'btn sm', text: 'Remove signatures', title: 'Take every signature out of the message', onclick: () => samlEdit('strip') }) : null,
    signed ? h('button', { class: 'btn sm', text: 'Sign with a new key', title: 'Sign each signed part again with a fresh key; the certificate copies the original’s names', onclick: () => samlEdit('resign') }) : null,
    h('button', { id: 'samlreset', class: 'btn sm', text: 'Reset', disabled: !samlEdited(), title: 'Back to the message as captured', onclick: () => ((SA.xml = m.message.xml), (SA.live = { summary: m.summary, pretty: m.pretty, problem: m.problem }), drawSamlDetail()) }),
    h('button', { id: 'samlbench', class: 'btn sm primary', text: 'Open in Bench', title: 'The captured request with this message in place, encoded the way it came', onclick: () => samlToBench() }),
  );
  const body =
    SA.view === 'raw'
      ? h('textarea', { id: 'samlxml', class: 'samlxml mono', spellcheck: 'false', value: SA.xml, oninput: (e) => ((SA.xml = e.target.value), samlRecheck()) })
      : h('pre', { class: 'samlxml mono', text: live.pretty || SA.xml });
  return [bar, body];
}

/** Opens the captured request on the Bench with the current message in place. */
async function samlToBench(xml, drop) {
  const m = SA.msg;
  if (!m) return;
  let r;
  try {
    r = await api('/api/saml/request', { method: 'POST', body: { id: m.id, xml: xml || SA.xml, drop_query_signature: !!drop } });
  } catch (e) {
    return toast(e.message, 'err');
  }
  const before = R.tabs.length;
  await sendToBench(m.id);
  const tab = R.tabs.length > before ? R.tabs[R.tabs.length - 1] : null;
  if (!tab) return;
  tab.url = r.url;
  if (r.body != null) {
    const head = (tab.raw || '').split('\n\n')[0].split('\n').filter((l) => l.trim() && !/^content-length\s*:/i.test(l));
    tab.raw = head.join('\n') + '\n\n' + r.body;
  }
  tab.name = `SAML ${m.message.param === 'SAMLResponse' ? 'response' : 'request'}`;
  saveBench();
  if (S.view === 'bench') renderBench($('#main'));
}

/* ---- checks ---- */

const SAML_VERDICT = {
  accepted: { text: 'Taken', cls: 'bad', why: 'Answered like the original: the app let it in.' },
  refused: { text: 'Refused', cls: 'ok', why: 'Answered like the broken signature.' },
  different: { text: 'Look', cls: 'warn', why: 'Answered like neither the original nor a refusal.' },
  unclear: { text: 'Unclear', cls: '', why: 'The original and a refusal looked the same, so this cannot be told apart.' },
};

function samlChecks() {
  const s = (SA.live && SA.live.summary) || {};
  const user = h('input', { id: 'samluser', class: 'samluser mono', type: 'text', spellcheck: 'false', value: SA.user, placeholder: s.name_id ? `instead of ${s.name_id}` : 'someone else', oninput: (e) => (SA.user = e.target.value) });
  const run = h('button', { id: 'samlrun', class: 'btn sm primary', text: SA.running ? 'Running…' : 'Run checks', disabled: SA.running || !SA.msg.in_scope, title: SA.msg.in_scope ? 'Send the captured response again, then each changed copy' : 'Accept this host in Scope first', onclick: () => samlRun() });
  const setup = h('div', { class: 'samlbar' }, h('label', { class: 'samllbl', for: 'samluser', text: 'Sign in as' }), user, run, samlEdited() ? h('span', { class: 'muted', text: 'Starts from your edited message.' }) : null);
  const r = SA.report;
  if (SA.err) return [setup, h('div', { class: 'rerr', text: SA.err })];
  if (!r) return [setup, h('p', { class: 'muted', text: 'Sends the response again, then 13 changed copies, and shows which ones the app took.' })];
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
        h('td', null, h('span', { class: 'samlv ' + (hit && row.still_valid ? 'warn' : v.cls), text: hit && row.still_valid ? 'Taken · who?' : v.text, title: v.why }), hit ? h('button', { class: 'link', text: 'Bench', title: 'Open this copy on the Bench', onclick: () => samlRowToBench(row) }) : null, hit && !row.still_valid ? h('button', { class: 'link', text: 'Finding', title: 'Add to Findings with these requests attached', onclick: (e) => samlFinding(row, e.currentTarget) }) : null),
      );
    }),
  ];
  return [setup, r.note ? h('div', { class: 'samlnote', text: r.note }) : null, h('table', { class: 'actable samltable' }, h('thead', null, h('tr', null, h('th', { text: 'Check' }), h('th', { text: 'Answer' }), h('th', { text: '' }))), h('tbody', null, rows))];
}

async function samlRun() {
  SA.running = true;
  SA.err = null;
  drawSamlDetail();
  try {
    SA.report = await api('/api/saml/test', { method: 'POST', body: { id: SA.msg.id, user: SA.user || null, xml: samlEdited() ? SA.xml : null } });
  } catch (e) {
    SA.err = e.message;
  }
  SA.running = false;
  if (S.view === 'saml') drawSamlDetail();
}

async function samlRowToBench(row) {
  try {
    const ex = await getExchange(row.cell.exchange_id);
    if (ex) return sendToBench(ex.id);
  } catch (e) {
    toast(e.message, 'err');
  }
}

async function samlFinding(row, btn) {
  const r = SA.report;
  const who = r.user ? ` as ${r.user}` : '';
  const body = {
    title: `SAML: the sign-in takes a response with ${row.label.toLowerCase()}`,
    severity: 'high',
    description: [`${row.what}`, '', `Sent to ${r.url}${who}. The original answered ${r.original ? r.original.status : '—'}${r.original && r.original.location ? ' → ' + r.original.location : ''}; this copy answered ${row.cell.status ?? '—'}${row.cell.location ? ' → ' + row.cell.location : ''}, the same way.`].join('\n'),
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

/** From the Lens: open the SAML screen on this request's message. */
async function openInSaml(ex) {
  if (!(await useTool('saml', 'Open in SAML'))) return;
  SA.sel = ex.id;
  SA.msg = null;
  SA.tab = 'message';
  leaveTo('saml');
}
