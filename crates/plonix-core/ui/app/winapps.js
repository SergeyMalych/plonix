// Plonix window: Windows apps: events, LDAP, SMB, certificates and certificate services for a desktop app on this PC.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   Windows apps
   Pick a desktop app; each tab shows what it does where a browser never
   looks. Everything is read from Windows on request. Only Record (LDAP)
   asks Windows for admin rights, and only Request (certificate services)
   reaches another machine on the user's behalf.
   ====================================================================== */

const WA = { hkind: 'all', hq: '', hopen: null, htimer: null, hookGroups: null, tab: 'process', pid: null, kind: 'all', allMods: false, app: '', apps: null, minutes: 60, logs: null, q: '', certScope: 'mine', open: null, seen: new Map(), timer: null, busy: false };

const WA_TABS = [
  ['process', 'Process'],
  ['secrets', 'Secrets'],
  ['timeline', 'Timeline'],
  ['events', 'Events'],
  ['ldap', 'LDAP'],
  ['smb', 'SMB'],
  ['certs', 'Certificates'],
  ['adcs', 'Certificate services'],
];

async function renderWinapps(main) {
  WA.app = pstore('plonix.winapp') || '';
  clear(
    main,
    h(
      'div',
      { class: 'view waview' },
      h('div', { class: 'toolbar', id: 'wabar' }, backButton(), h('h2', { text: 'Windows apps' })),
      h('div', { class: 'watabs' }, h('div', { class: 'seg wseg', id: 'waseg' })),
      h('div', { class: 'wabody', id: 'wabody' }),
    ),
  );
  drawWaBar();
  drawWaTabs();
  waLoadApps();
  waShow();
}

const waApp = () => (WA.apps || []).find((a) => a.name.toLowerCase() === WA.app.toLowerCase()) || null;
const waExe = () => (waApp() ? waApp().exe : WA.app ? WA.app + '.exe' : '');

function drawWaBar() {
  const bar = $('#wabar');
  if (!bar) return;
  const apps = WA.apps || [];
  const known = !WA.app || apps.some((a) => a.name.toLowerCase() === WA.app.toLowerCase());
  const pick = h(
    'select',
    { class: 'wapick', id: 'wapick', title: 'The app to look at', onchange: (e) => waPick(e.target.value) },
    h('option', { value: '', text: 'All apps', selected: !WA.app }),
    !known ? h('option', { value: WA.app, text: WA.app + ' (not running)', selected: true }) : null,
    apps.map((a) => h('option', { value: a.name, selected: a.name.toLowerCase() === WA.app.toLowerCase(), text: a.title ? `${a.title} · ${a.exe}` : a.exe })),
  );
  clear(
    bar,
    backButton(),
    h('h2', { text: 'Windows apps' }),
    pick,
    h('span', { class: 'hint' }),
    h('button', { class: 'iconbtn', text: '↻', title: 'Read again', 'aria-label': 'Refresh', onclick: () => (waLoadApps(), waShow()) }),
  );
}

async function waLoadApps() {
  try {
    WA.apps = (await api('/api/winapps/apps')).apps;
  } catch (_) {
    WA.apps = WA.apps || [];
  }
  drawWaBar();
}

function waPick(name) {
  WA.app = name;
  WA.seen.clear();
  WA.open = null;
  pstore('plonix.winapp', name);
  waShow();
}

function drawWaTabs() {
  const seg = $('#waseg');
  if (!seg) return;
  clear(seg, WA_TABS.map(([k, label]) => h('button', { id: 'watab-' + k, class: WA.tab === k ? 'on' : '', text: label, onclick: () => ((WA.tab = k), (WA.q = ''), (WA.open = null), drawWaTabs(), waShow()) })));
}

/** Draws the open tab. Each tab reads Windows when it opens. */
function waShow() {
  clearTimeout(WA.timer);
  const body = $('#wabody');
  if (!body) return;
  clear(body, h('div', { class: 'muted waload', text: 'Reading Windows…' }));
  ({ process: waProcess, secrets: waSecrets, timeline: waTimeline, events: waEvents, ldap: waLdap, smb: waSmb, certs: waCerts, adcs: waAdcs })[WA.tab](body);
}

/** Keeps a tab fresh while it is on show. */
function waAgain(body, ms, fn) {
  clearTimeout(WA.timer);
  // Never redrawn under someone typing in a find box.
  WA.timer = setTimeout(() => body.isConnected && (isTyping() ? waAgain(body, ms, fn) : fn()), ms);
}

const waFail = (body, e) => clear(body, h('div', { class: 'rerr', text: e.message }));
const waTime = (iso) => (iso ? new Date(iso).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false }) : '');
const waDate = (s) => new Date(s * 1000).toLocaleDateString([], { year: 'numeric', month: 'short', day: 'numeric' });
const waCn = (dn) => ((dn || '').match(/CN=([^,]+)/) || [])[1] || dn || '';

/** A table with a head row; rows are [cells] or a ready <tr>. */
function waTable(cols, rows, cls) {
  return h('table', { class: 'watbl ' + (cls || '') }, h('thead', {}, h('tr', {}, cols.map((c) => h('th', { text: c })))), h('tbody', {}, rows.map((r) => (Array.isArray(r) ? h('tr', {}, r.map((c) => (c instanceof Node ? h('td', {}, c) : h('td', { text: c == null ? '' : String(c) })))) : r))));
}

function waSection(title, count, ...kids) {
  return h('section', { class: 'wasec' }, h('h3', {}, title, count != null ? h('span', { class: 'wact', text: String(count) }) : null), ...kids);
}

const waNone = (text) => h('div', { class: 'muted wanone', text });

function waFind(placeholder, onq) {
  return h('input', { class: 'wafind', type: 'search', placeholder, value: WA.q, oninput: (e) => ((WA.q = e.target.value), onq()) });
}

const waHas = (q, ...parts) => !q || parts.join(' ').toLowerCase().includes(q.toLowerCase());

/* ---- Process ---- */

const WA_KINDS = { all: 'All', file: 'Files', registry: 'Registry', network: 'Network', process: 'Processes', module: 'Modules' };

async function waProcess(body) {
  if (!WA.app) return clear(body, h('div', { class: 'empty' }, h('h3', { text: 'Pick an app' }), h('p', { text: 'Choose a running app at the top to see what it is made of and watch what it does.' })));
  let d, w;
  try {
    [d, w] = await Promise.all([api('/api/winapps/process?app=' + encodeURIComponent(WA.app)), api('/api/winapps/watch')]);
  } catch (e) {
    return waFail(body, e);
  }
  if (!d.processes.length) return clear(body, waNone(`${waExe()} is not running. Start it, then press ↻.`));
  const procs = d.processes;
  if (!procs.some((p) => p.pid === WA.pid)) WA.pid = procs[0].pid;
  const p = procs.find((x) => x.pid === WA.pid);
  const signed = p.signature === 'Valid';
  const facts = [
    ['File', p.path],
    ['Publisher', [p.company, p.product, p.version].filter(Boolean).join(' · ')],
    ['Signed', signed ? waCn(p.signer) || 'Yes' : p.signature ? p.signature.replace(/([a-z])([A-Z])/g, '$1 $2') : ''],
    ['Runs as', p.user],
    ['Started', waTime(p.started)],
    ['Parent', p.parent ? `${p.parent} ${p.parent_pid}` : ''],
    ['Command line', p.command_line],
  ].filter(([, v]) => v);
  const outside = p.modules.filter((m) => m.outside);
  const mods = WA.allMods ? p.modules : outside;
  clear(
    body,
    h(
      'div',
      { class: 'wactl' },
      procs.length > 1 ? h('select', { onchange: (e) => ((WA.pid = +e.target.value), waShow()) }, procs.map((x) => h('option', { value: x.pid, selected: x.pid === WA.pid, text: `Process ${x.pid}` }))) : null,
      h('span', { class: 'watags' }, !signed ? h('span', { class: 'tag bad', text: 'Not signed' }) : h('span', { class: 'tag in', text: 'Signed' }), p.folder_writable ? h('span', { class: 'tag bad', text: 'Its folder is writable by you', title: 'A DLL you drop next to the app could be loaded by it' }) : null),
    ),
    waChecks(p),
    h('div', { class: 'wakv wafacts' }, facts.flatMap(([k, v]) => [h('span', { class: 'muted', text: k }), h('span', { class: 'mono', text: v })])),
    waTraffic(),
    waWatch(body, w),
    waHooks(p),
    waSection(
      'Modules',
      p.modules.length || null,
      p.modules_error ? waNone(`Windows would not list them: ${p.modules_error}`) : null,
      p.modules.length ? h('label', { class: 'muted fine wachk' }, h('input', { type: 'checkbox', checked: !WA.allMods, onchange: (e) => ((WA.allMods = !e.target.checked), waShow()) }), ` Only from outside Windows (${outside.length})`) : null,
      mods.length ? waTable(['Module', 'Path'], mods.map((m) => [m.name, h('span', { class: 'mono', text: m.path })]), 'wamods') : null,
    ),
    p.children.length ? waSection('Child processes', p.children.length, waTable(['Process', 'Command line'], p.children.map((c) => [h('span', {}, c.name, h('span', { class: 'muted', text: ' ' + c.pid })), h('span', { class: 'mono', text: c.command_line })]))) : null,
    p.listening.length ? waSection('Listening', p.listening.length, waTable(['Protocol', 'Address', 'Port'], p.listening.map((l) => [l.proto, h('span', { class: 'mono', text: l.address }), l.port]))) : null,
  );
  const live = ['asking', 'watching', 'reading'].includes((w.status || {}).state);
  if (live) waAgain(body, 2000, () => waProcess(body));
}

function waWatch(body, w) {
  const st = w.status || {};
  const mine = st.exe && st.exe.toLowerCase() === waExe().toLowerCase();
  const head = h(
    'div',
    { class: 'warec' },
    st.state === 'watching'
      ? [h('span', { class: 'cbpill listening' }, h('span', { class: 'cbdot' }), `Watching ${st.exe}`), h('button', { class: 'btn sm primary', text: 'Stop', onclick: () => waWatchStop(body) })]
      : st.state === 'asking'
        ? h('span', { class: 'muted', text: 'Waiting for Windows’ admin prompt…' })
        : st.state === 'reading'
          ? h('span', { class: 'muted', text: 'Reading the last few seconds…' })
          : [
              h('button', { class: 'btn sm primary', id: 'wawatch', text: 'Watch', disabled: WA.busy, title: `See every file, registry key, connection and process ${waExe()} touches. Windows asks for admin rights once.`, onclick: () => waWatchStart(body) }),
              h('span', { class: 'muted fine', text: 'Windows asks for admin rights once.' }),
              st.state === 'failed' ? h('span', { class: 'rerr inline', text: st.message }) : null,
            ],
  );
  const rows = mine ? w.activity : [];
  const list = h('div', { class: 'walist' });
  const draw = () => {
    const shown = rows.filter((r) => (WA.kind === 'all' || r.kind === WA.kind) && waHas(WA.q, r.target, r.what));
    clear(
      list,
      shown.length
        ? waTable(
            ['Kind', 'What', 'Target', 'Times', 'Last'],
            shown.slice(-800).reverse().map((r) => [WA_KINDS[r.kind] || r.kind, r.what, h('span', { class: 'mono', text: r.target, title: r.target }), r.count, h('span', { class: 'mono nowrap', text: waTime(r.last) })]),
            'waact',
          )
        : waNone(rows.length ? 'Nothing matches.' : st.state === 'watching' ? `Use ${st.exe}; what it does shows up here.` : ''),
    );
  };
  const counts = {};
  rows.forEach((r) => (counts[r.kind] = (counts[r.kind] || 0) + 1));
  WA.kind = WA.kind || 'all';
  const ctl = rows.length
    ? h(
        'div',
        { class: 'wactl' },
        h('div', { class: 'seg wseg sm' }, Object.entries(WA_KINDS).filter(([k]) => k === 'all' || counts[k]).map(([k, label]) => h('button', { class: WA.kind === k ? 'on' : '', text: `${label} ${k === 'all' ? rows.length : counts[k]}`, onclick: () => ((WA.kind = k), waShow()) }))),
        waFind('Find in what it did', draw),
      )
    : null;
  const sec = waSection('Activity', rows.length || null, head, ctl, list);
  draw();
  return sec;
}

async function waWatchStart(body) {
  WA.busy = true;
  waShow();
  try {
    await api('/api/winapps/watch/start', { method: 'POST', body: { app: waExe() } });
  } catch (e) {
    toast(e.message, 'err');
  }
  WA.busy = false;
  if (body.isConnected) waShow();
}

async function waWatchStop(body) {
  try {
    await api('/api/winapps/watch/stop', { method: 'POST' });
  } catch (e) {
    toast(e.message, 'err');
  }
  if (body.isConnected) waShow();
}

/* ---- Checks ---- */

const WA_FINDING = {
  signed: 'is not signed',
  folder: 'has a folder a normal user can write to',
  modules: 'loads DLLs from folders a normal user can write to',
  services: 'runs a service from files a normal user can change',
  tasks: 'runs a scheduled task from files a normal user can change',
  account: 'runs under another account',
  listening: 'listens on ports other machines can reach',
  secrets: 'keeps secrets in clear text',
};

const WA_STATE = { look: ['Look', 'bad'], ok: ['OK', 'in'], unknown: ['Unknown', 'out'] };

/** Saves a row as a finding, with what Plonix saw as its description. */
async function waFinding(title, lines, severity) {
  try {
    const f = await api('/api/findings', { method: 'POST', body: { title, severity: severity || 'medium', description: [`App: ${waExe()}`, ...lines].filter(Boolean).join('\n') } });
    toast(`Saved as finding #${f.id}`, 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}

const waSaveBtn = (onclick) => h('button', { class: 'btn sm ghost wasave', text: 'Save as finding', onclick: (e) => (e.stopPropagation(), onclick()) });

/** The checks for one process, read apart from the tab so it opens fast. */
function waChecks(p) {
  const sec = h('section', { class: 'wasec wachecks' }, h('h3', { text: 'Checks' }), h('div', { class: 'muted waload', text: 'Checking…' }));
  (async () => {
    let d;
    try {
      d = await api(`/api/winapps/checks?app=${encodeURIComponent(WA.app)}&pid=${p.pid}`);
    } catch (e) {
      return clear(sec, h('h3', { text: 'Checks' }), h('div', { class: 'rerr', text: e.message }));
    }
    const looks = d.checks.filter((c) => c.state === 'look').length;
    clear(
      sec,
      h('h3', {}, 'Checks', looks ? h('span', { class: 'wact bad', text: `${looks} to look at` }) : null),
      h(
        'div',
        { class: 'walist' },
        d.checks
          .slice()
          .sort((a, b) => (a.state === 'look' ? 0 : 1) - (b.state === 'look' ? 0 : 1))
          .map((c) => {
            const [label, cls] = WA_STATE[c.state] || WA_STATE.unknown;
            return h(
              'div',
              { class: 'wacheck ' + c.state },
              h('span', { class: 'tag ' + cls, text: label }),
              h('div', { class: 'wacbody' }, h('div', { class: 'wactitle', text: c.title }), c.detail ? h('div', { class: 'muted fine', text: c.detail }) : null, c.items && c.items.length ? h('div', { class: 'mono fine waitems' }, c.items.slice(0, 12).map((i) => h('div', { text: i }))) : null),
              c.state === 'look' ? waSaveBtn(() => waFinding(`${waExe()} ${WA_FINDING[c.id] || c.title}`, [c.detail, ...(c.items || [])])) : null,
            );
          }),
      ),
    );
  })();
  return sec;
}

/* ---- App traffic through Plonix ---- */

function waTraffic() {
  const row = h('div', { class: 'warec watraffic' });
  const draw = (d, busy) => {
    const st = (d && d.state) || {};
    clear(
      row,
      h('span', { class: 'muted', text: 'App traffic' }),
      st.on
        ? [h('span', { class: 'cbpill listening' }, h('span', { class: 'cbdot' }), `Going through Plonix (${d.proxy})`), h('button', { class: 'btn sm', text: 'Stop', disabled: busy, onclick: () => go({ on: false }) })]
        : h('button', { class: 'btn sm', id: 'waproxy', text: 'Send to Plonix', disabled: busy || !d || !d.proxy, title: 'Points this Windows user’s proxy at Plonix, so apps that use the Windows proxy show up in Traffic. Stop puts the old setting back.', onclick: () => go({ on: true }) }),
      st.trusted ? h('span', { class: 'tag in', text: 'Plonix certificate trusted' }) : h('button', { class: 'btn sm ghost', text: 'Trust Plonix certificate', disabled: busy || !d, title: 'Lets apps read HTTPS through Plonix. Windows asks you to confirm.', onclick: () => go(null, true) }),
      busy ? h('span', { class: 'muted fine', text: 'One moment…' }) : null,
    );
  };
  const go = async (body, trust) => {
    draw(row._d, true);
    try {
      row._d = await api(trust ? '/api/winapps/proxy/trust' : '/api/winapps/proxy', { method: 'POST', body: body || undefined });
    } catch (e) {
      toast(e.message, 'err');
    }
    draw(row._d, false);
  };
  draw(null, true);
  api('/api/winapps/proxy')
    .then((d) => ((row._d = d), draw(d, false)))
    .catch((e) => clear(row, h('span', { class: 'muted', text: 'App traffic' }), h('span', { class: 'rerr inline', text: e.message })));
  return row;
}

/* ---- Secrets at rest ---- */

async function waSecrets(body, fresh) {
  if (!WA.app) return clear(body, h('div', { class: 'empty' }, h('h3', { text: 'Pick an app' }), h('p', { text: 'Choose a running app at the top to look for secrets it keeps.' })));
  clear(body, h('div', { class: 'muted waload', text: 'Reading its files and registry…' }));
  let d;
  try {
    d = await api(`/api/winapps/secrets?app=${encodeURIComponent(WA.app)}${fresh ? '&fresh=true' : ''}`);
  } catch (e) {
    return waFail(body, e);
  }
  const list = h('div', { class: 'walist' });
  const draw = () => {
    const rows = d.secrets.filter((x) => waHas(WA.q, x.place, x.label, x.value, x.text));
    clear(
      list,
      rows.length
        ? waTable(
            ['Where', 'What', 'Value', ''],
            rows.map((x) => [
              h('span', { class: 'mono', text: x.place + (x.line ? ':' + x.line : ''), title: x.text }),
              x.label,
              h('span', { class: 'mono', text: x.value }),
              waSaveBtn(() => waFinding(`${waExe()} keeps a ${x.label.toLowerCase()} in clear text`, [`Where: ${x.place}${x.line ? ' line ' + x.line : ''}`, `Text: ${x.text}`], 'medium')),
            ]),
            'wasecrets',
          )
        : waNone(d.secrets.length ? 'Nothing matches.' : 'Nothing secret-looking in its config files, registry keys or saved credentials.'),
    );
  };
  clear(
    body,
    h('div', { class: 'wactl' }, waFind('Find in secrets', draw), h('button', { class: 'btn sm', text: 'Read again', onclick: () => waSecrets(body, true) })),
    list,
  );
  draw();
}

/* ---- Timeline ---- */

const WA_SOURCES = { all: 'All', hook: 'Hooks', watch: 'Watch', event: 'Events' };

/** Hooks, Watch and the event logs on one time line, newest first, so a click lines up with what it caused. */
async function waTimeline(body) {
  if (!WA.app) return clear(body, h('div', { class: 'empty' }, h('h3', { text: 'Pick an app' }), h('p', { text: 'Choose a running app at the top.' })));
  let k, w, ev;
  try {
    [k, w, ev] = await Promise.all([api('/api/winapps/hooks'), api('/api/winapps/watch'), api('/api/winapps/events?' + new URLSearchParams({ app: WA.app, minutes: 60, logs: (WA.logs || []).join(',') })).catch(() => ({ events: [] }))]);
  } catch (e) {
    return waFail(body, e);
  }
  const exe = waExe().toLowerCase();
  const rows = [];
  if ((k.status || {}).exe && k.status.exe.toLowerCase() === exe) for (const c of k.calls || []) rows.push({ at: c.at, src: 'hook', kind: WA_HOOK_KINDS[c.kind] || c.kind, what: c.api, target: c.detail + (c.data && c.data.text ? '  ' + c.data.text.slice(0, 120) : '') });
  if ((w.status || {}).exe && w.status.exe.toLowerCase() === exe) for (const a of w.activity || []) rows.push({ at: Date.parse(a.last), src: 'watch', kind: WA_KINDS[a.kind] || a.kind, what: a.what, target: a.target + (a.count > 1 ? `  ×${a.count}` : '') });
  for (const e of ev.events || []) rows.push({ at: Date.parse(e.time), src: 'event', kind: e.provider, what: 'Event ' + e.id, target: (e.message || '').split('\n')[0] });
  rows.sort((a, b) => b.at - a.at);
  WA.src = WA.src || 'all';
  const list = h('div', { class: 'walist' });
  const draw = () => {
    const shown = rows.filter((r) => (WA.src === 'all' || r.src === WA.src) && waHas(WA.q, r.kind, r.what, r.target));
    clear(list, shown.length ? waTable(['Time', 'From', 'Kind', 'What', 'Detail'], shown.slice(0, 1000).map((r) => [h('span', { class: 'mono nowrap', text: waTime(new Date(r.at).toISOString()) }), WA_SOURCES[r.src], r.kind, h('span', { class: 'mono', text: r.what }), h('span', { class: 'mono', text: r.target, title: r.target })]), 'watl') : waNone(rows.length ? 'Nothing matches.' : 'Hook or Watch the app on the Process tab, use it, and its calls, activity and events line up here.'));
  };
  const counts = {};
  rows.forEach((r) => (counts[r.src] = (counts[r.src] || 0) + 1));
  clear(
    body,
    h(
      'div',
      { class: 'wactl' },
      h('div', { class: 'seg wseg sm' }, Object.entries(WA_SOURCES).filter(([s2]) => s2 === 'all' || counts[s2]).map(([s2, label]) => h('button', { class: WA.src === s2 ? 'on' : '', text: `${label} ${s2 === 'all' ? rows.length : counts[s2]}`, onclick: () => ((WA.src = s2), waTimeline(body)) }))),
      waFind('Find in the timeline', draw),
    ),
    list,
  );
  draw();
  if (['starting', 'hooked'].includes((k.status || {}).state) || ['watching', 'reading'].includes((w.status || {}).state)) waAgain(body, 3000, () => waTimeline(body));
}

/* ---- Named pipe sender ---- */

/** Sends one message to a pipe on this PC, as you, and shows what it answers. */
function waPipe(name) {
  const box = h('textarea', { class: 'mono wapipein', rows: 5, placeholder: 'Text to send, or hex such as 01 00 00 00', value: WA.pipeData || '' });
  const hex = h('input', { type: 'checkbox', checked: !!WA.pipeHex });
  const out = h('div', { class: 'wapipeout' });
  const send = h('button', {
    class: 'btn primary',
    text: 'Send',
    onclick: async () => {
      WA.pipeData = box.value;
      WA.pipeHex = hex.checked;
      send.disabled = true;
      clear(out, h('div', { class: 'muted', text: 'Sending…' }));
      try {
        const r = await api('/api/winapps/pipe', { method: 'POST', body: { name, data: box.value, hex: hex.checked } });
        const bytes = Uint8Array.from(atob(r.reply || ''), (c) => c.charCodeAt(0));
        const text = Array.from(bytes, (b) => (b === 9 || b === 10 || b === 13 || (b >= 32 && b < 127) ? String.fromCharCode(b) : '.')).join('');
        const hx = Array.from(bytes.slice(0, 1024), (b) => b.toString(16).padStart(2, '0')).join(' ');
        clear(
          out,
          h('div', { class: 'muted fine', text: r.connected ? `Connected, sent ${r.sent} bytes, ${bytes.length} back in ${r.ms} ms` : 'Could not connect' }),
          r.error ? h('div', { class: 'rerr', text: r.error }) : null,
          bytes.length ? h('pre', { class: 'wapre', text }) : null,
          bytes.length ? h('pre', { class: 'wapre wahex', text: hx }) : null,
          bytes.length || r.connected ? waSaveBtn(() => waFinding(`Named pipe ${name} answers a normal user`, [`Pipe: \\\\.\\pipe\\${name}`, `Sent: ${box.value.slice(0, 500)}`, `Answer: ${text.slice(0, 1000)}`], 'low')) : null,
        );
      } catch (e) {
        clear(out, h('div', { class: 'rerr', text: e.message }));
      }
      send.disabled = false;
    },
  });
  modal(`\\\\.\\pipe\\${name}`, [h('div', { class: 'muted fine', text: 'Sent as you. Empty sends nothing and only reads.' }), box, h('label', { class: 'muted fine wachk' }, hex, ' Hex'), out], [h('button', { class: 'btn', text: 'Close', onclick: closeModal }), send]);
}

/* ---- Hooks inside the app (Frida) ---- */

const WA_HOOK_KINDS = { all: 'All', tls: 'TLS', http: 'HTTP', network: 'Network', dpapi: 'DPAPI', crypto: 'Crypto', process: 'Processes', files: 'Files', registry: 'Registry', library: 'Libraries' };

/** The Hooks section of the Process tab. It keeps itself fresh, apart from the tab. */
function waHooks(p) {
  const sec = h('section', { class: 'wasec', id: 'wahooks' });
  waHooksLoad(sec, p);
  return sec;
}

async function waHooksLoad(sec, p) {
  clearTimeout(WA.htimer);
  let k;
  try {
    k = await api('/api/winapps/hooks');
  } catch (e) {
    return clear(sec, h('h3', { text: 'Inside the app' }), h('div', { class: 'rerr', text: e.message }));
  }
  waHooksDraw(sec, p, k);
  const st = k.status || {};
  const busy = ['starting', 'hooked'].includes(st.state) || ['looking', 'downloading', 'unpacking', 'verifying'].includes((k.download || {}).stage);
  if (busy) WA.htimer = setTimeout(() => sec.isConnected && waHooksLoad(sec, p), 1500);
}

function waHookGroups(k) {
  if (!WA.hookGroups) {
    try {
      WA.hookGroups = JSON.parse(pstore('plonix.hookGroups') || 'null');
    } catch (_) {}
    if (!Array.isArray(WA.hookGroups)) WA.hookGroups = k.defaults.slice();
  }
  return WA.hookGroups;
}

function waHooksDraw(sec, p, k) {
  const st = k.status || {};
  const dl = k.download || {};
  const mine = st.pid === p.pid;
  const on = mine && ['starting', 'hooked'].includes(st.state);
  const calls = mine ? k.calls || [] : [];
  let head;
  if (!k.available) {
    head = waNone('Hooks need Windows on an x64 PC.');
  } else if (!k.frida) {
    const busy = ['looking', 'downloading', 'unpacking', 'verifying'].includes(dl.stage);
    const pct = dl.total ? Math.round((100 * dl.received) / dl.total) + '%' : '';
    head = h(
      'div',
      { class: 'warec' },
      busy
        ? h('span', { class: 'muted', text: `Getting Frida… ${pct}` })
        : [
            h('button', { class: 'btn sm primary', id: 'wafrida', text: 'Get Frida', title: `Frida ${k.version} hooks calls inside the app. ${k.size}, downloaded once from Frida's GitHub release.`, onclick: () => waFridaGet(sec, p) }),
            h('span', { class: 'muted fine', text: `${k.size}, once.` }),
            dl.stage === 'failed' ? h('span', { class: 'rerr inline', text: dl.error }) : null,
          ],
    );
  } else if (on) {
    head = h(
      'div',
      { class: 'warec' },
      st.state === 'hooked' ? h('span', { class: 'cbpill listening' }, h('span', { class: 'cbdot' }), `Hooked into ${st.pid}`) : h('span', { class: 'muted', text: 'Hooking in…' }),
      h('button', { class: 'btn sm primary', text: 'Stop', onclick: () => waHooksStop(sec, p) }),
    );
  } else {
    const groups = waHookGroups(k);
    head = h(
      'div',
      { class: 'warec' },
      h('div', { class: 'wachips' }, k.groups.map((g) => h('button', { class: 'chip' + (groups.includes(g.key) ? ' on' : ''), text: g.label, onclick: () => waHookToggle(g.key, sec, p, k) }))),
      h('button', { class: 'btn sm primary', id: 'wahook', text: 'Hook', disabled: !groups.length || WA.busy, title: `Hook these calls inside process ${p.pid}`, onclick: () => waHooksStart(sec, p) }),
      mine && st.state === 'failed' ? h('span', { class: 'rerr inline', text: st.message }) : null,
      mine && st.state === 'stopped' && st.message ? h('span', { class: 'muted fine', text: st.message }) : null,
    );
  }
  const list = h('div', { class: 'walist' });
  const counts = {};
  calls.forEach((c) => (counts[c.kind] = (counts[c.kind] || 0) + 1));
  if (WA.hkind !== 'all' && !counts[WA.hkind]) WA.hkind = 'all';
  const draw = () => {
    const shown = calls.filter((c) => (WA.hkind === 'all' || c.kind === WA.hkind) && waHas(WA.hq, c.api, c.detail, c.data && c.data.text));
    clear(
      list,
      shown.length
        ? waTable(
            ['Time', 'Kind', 'Call', 'Detail', 'Times'],
            shown.slice(-800).reverse().flatMap((c) => {
              const open = WA.hopen === c.n;
              const peek = c.data && (c.data.text || c.data.hex) ? (c.data.text || c.data.hex).slice(0, 140) : '';
              const tr = h(
                'tr',
                { class: 'waev' + (open ? ' open' : '') + (c.data ? ' hasdata' : ''), onclick: () => c.data && ((WA.hopen = open ? null : c.n), draw()) },
                h('td', {}, h('span', { class: 'mono nowrap', text: waTime(new Date(c.at).toISOString()) })),
                h('td', { text: WA_HOOK_KINDS[c.kind] || c.kind }),
                h('td', {}, h('span', { class: 'mono', text: c.api }), c.dir ? h('span', { class: 'muted', text: ' ' + ({ out: '↑', in: '↓', write: '✎', read: '' }[c.dir] || '') }) : null),
                h('td', {}, h('span', { class: 'mono', text: c.detail, title: c.detail }), peek ? h('div', { class: 'mono muted wapeek', text: peek }) : null),
                h('td', { text: c.count > 1 ? String(c.count) : '' }),
              );
              if (!open) return [tr];
              const d = c.data;
              return [tr, h('tr', { class: 'wadetail' }, h('td', { colspan: 5 }, h('div', { class: 'muted fine', text: `${d.size} bytes${d.size > 2048 ? ', first 2,048 shown' : ''}` }), d.text ? h('pre', { class: 'wapre', text: d.text }) : null, d.hex ? h('pre', { class: 'wapre wahex', text: d.hex.replace(/(..)/g, '$1 ').replace(/((?:.. ){16})/g, '$1\n') }) : null))];
            }),
            'wahk',
          )
        : waNone(on ? 'Use the app; calls show up here.' : ''),
    );
  };
  const ctl = calls.length
    ? h(
        'div',
        { class: 'wactl' },
        h('div', { class: 'seg wseg sm' }, Object.entries(WA_HOOK_KINDS).filter(([kk]) => kk === 'all' || counts[kk]).map(([kk, label]) => h('button', { class: WA.hkind === kk ? 'on' : '', text: `${label} ${kk === 'all' ? calls.length : counts[kk]}`, onclick: () => ((WA.hkind = kk), draw(), waHooksDraw(sec, p, k)) }))),
        h('input', { class: 'wafind', type: 'search', placeholder: 'Find in calls', value: WA.hq, oninput: (e) => ((WA.hq = e.target.value), draw()) }),
      )
    : null;
  clear(sec, h('h3', {}, 'Inside the app', calls.length ? h('span', { class: 'wact', text: String(calls.length) }) : null), head, ctl, list);
  draw();
}

function waHookToggle(key, sec, p, k) {
  const g = waHookGroups(k);
  WA.hookGroups = g.includes(key) ? g.filter((x) => x !== key) : g.concat(key);
  pstore('plonix.hookGroups', JSON.stringify(WA.hookGroups));
  waHooksDraw(sec, p, k);
}

async function waFridaGet(sec, p) {
  try {
    await api('/api/winapps/hooks/download', { method: 'POST' });
  } catch (e) {
    toast(e.message, 'err');
  }
  waHooksLoad(sec, p);
}

async function waHooksStart(sec, p) {
  WA.busy = true;
  try {
    await api('/api/winapps/hooks/start', { method: 'POST', body: { app: waExe(), pid: p.pid, groups: WA.hookGroups } });
  } catch (e) {
    toast(e.message, 'err');
  }
  WA.busy = false;
  WA.hopen = null;
  waHooksLoad(sec, p);
}

async function waHooksStop(sec, p) {
  try {
    await api('/api/winapps/hooks/stop', { method: 'POST' });
  } catch (e) {
    toast(e.message, 'err');
  }
  waHooksLoad(sec, p);
}

/* ---- Events ---- */

const WA_LEVEL = { 1: ['Critical', 'bad'], 2: ['Error', 'bad'], 3: ['Warning', 'upd'], 4: ['Info', 'out'], 0: ['Info', 'out'], 5: ['Verbose', 'out'] };

async function waEvents(body) {
  const qs = new URLSearchParams({ app: WA.app, minutes: WA.minutes, logs: (WA.logs || []).join(',') });
  let d;
  try {
    d = await api('/api/winapps/events?' + qs);
  } catch (e) {
    return waFail(body, e);
  }
  const list = h('div', { class: 'walist' });
  const draw = () => {
    const rows = d.events.filter((e) => waHas(WA.q, e.provider, e.message, e.id, e.log));
    clear(
      list,
      rows.length
        ? waTable(
            ['Time', 'Level', 'Source', 'ID', 'Message'],
            rows.slice(0, 500).flatMap((e, i) => {
              const [lvl, cls] = WA_LEVEL[e.level] || WA_LEVEL[4];
              const open = WA.open === i;
              const tr = h(
                'tr',
                { class: 'waev' + (open ? ' open' : ''), title: e.log, onclick: () => ((WA.open = open ? null : i), draw()) },
                h('td', { class: 'mono nowrap', text: waTime(e.time) }),
                h('td', {}, h('span', { class: 'tag ' + cls, text: lvl })),
                h('td', { class: 'nowrap ell', text: e.provider }),
                h('td', { class: 'mono', text: e.id }),
                h('td', { class: 'ell', text: (e.message || '').split('\n')[0] }),
              );
              return open ? [tr, h('tr', { class: 'wamore' }, h('td', { colspan: 5 }, h('div', { class: 'muted fine', text: `${e.log}${e.pid ? ' · process ' + e.pid : ''}` }), h('pre', { class: 'wamsg', text: e.message || '(no message)' })))] : [tr];
            }),
            'waevtbl',
          )
        : waNone(WA.app ? `Nothing from ${waExe()} in these logs.` : 'No events in this time.'),
    );
  };
  const mins = h(
    'select',
    { onchange: (e) => ((WA.minutes = +e.target.value), waShow()) },
    [
      [15, 'Last 15 minutes'],
      [60, 'Last hour'],
      [1440, 'Last 24 hours'],
      [10080, 'Last 7 days'],
    ].map(([v, t]) => h('option', { value: v, text: t, selected: WA.minutes === v })),
  );
  clear(
    body,
    h(
      'div',
      { class: 'wactl' },
      mins,
      h('button', { class: 'btn sm', text: `Logs: ${d.logs.length <= 2 ? d.logs.join(', ') : d.logs.slice(0, 2).join(', ') + ' +' + (d.logs.length - 2)}`, title: d.logs.join('\n'), onclick: () => waPickLogs(d.logs) }),
      waFind('Find in events', draw),
      d.denied.length ? h('span', { class: 'muted fine', text: `${d.denied.join(', ')}: only an administrator can read ${d.denied.length > 1 ? 'these' : 'this'}.` }) : null,
    ),
    list,
  );
  draw();
}

async function waPickLogs(current) {
  const pick = new Set(current);
  const box = h('div', { class: 'walogs' }, h('div', { class: 'muted', text: 'Reading the logs on this PC…' }));
  const find = h('input', { type: 'search', placeholder: 'Find a log', oninput: () => draw() });
  let all = [];
  const draw = () => {
    const q = find.value.toLowerCase();
    const rows = all.filter((l) => pick.has(l.name) || !q || l.name.toLowerCase().includes(q)).slice(0, 300);
    clear(box, rows.map((l) => h('label', { class: 'walog' }, h('input', { type: 'checkbox', checked: pick.has(l.name), onchange: (e) => (e.target.checked ? pick.add(l.name) : pick.delete(l.name)) }), h('span', { class: 'ell', text: l.name }), h('span', { class: 'muted fine', text: l.count.toLocaleString() }))));
  };
  modal('Logs to read', [find, box], [
    h('button', { class: 'btn', text: 'Usual ones', title: 'Application, System and any log named after the app', onclick: () => ((WA.logs = null), closeModal(), waShow()) }),
    h('button', { class: 'btn primary', text: 'Read these', onclick: () => ((WA.logs = [...pick]), closeModal(), waShow()) }),
  ]);
  try {
    all = (await api('/api/winapps/logs')).logs;
    draw();
  } catch (e) {
    clear(box, h('div', { class: 'rerr', text: e.message }));
  }
}

/* ---- connections, shared by LDAP and SMB ---- */

/** Connections seen while the tab is open, so short ones stay listed. */
function waRemember(kind, conns) {
  const now = Date.now();
  for (const c of conns) {
    const key = `${kind} ${c.pid} ${c.remote} ${c.remote_port}`;
    const was = WA.seen.get(key);
    WA.seen.set(key, { ...c, kind, first: was ? was.first : now, last: now });
  }
  return [...WA.seen.values()].filter((c) => c.kind === kind).sort((a, b) => b.last - a.last);
}

function waConnTable(rows, ports) {
  return rows.length
    ? waTable(
        ['Process', 'Server', 'Port', 'State', 'Last seen'],
        rows.map((c) => [h('span', {}, c.process || '?', h('span', { class: 'muted', text: ' ' + c.pid })), h('span', { class: 'mono', text: c.remote }), ports[c.remote_port] || c.remote_port, c.state, fmtTime(c.last)]),
      )
    : waNone(WA.app ? `${waExe()} has no connection open. Use it and they show up here.` : 'No connection open right now.');
}

/* ---- LDAP ---- */

const LDAP_PORT_NAMES = { 389: '389 LDAP', 636: '636 LDAPS', 3268: '3268 Global catalog', 3269: '3269 Global catalog TLS' };

async function waLdap(body) {
  let d;
  try {
    d = await api('/api/winapps/ldap?app=' + encodeURIComponent(WA.app));
  } catch (e) {
    return waFail(body, e);
  }
  const conns = waRemember('ldap', d.connections);
  const r = d.recording || {};
  const live = ['asking', 'recording', 'reading'].includes(r.state);
  const dom = d.domain;
  const rec = h(
    'div',
    { class: 'warec' },
    r.state === 'recording'
      ? [h('span', { class: 'cbpill listening' }, h('span', { class: 'cbdot' }), `Recording ${r.exe}`), h('span', { class: 'muted fine', text: `Restart ${r.exe}, then use it. Stops by itself after 30 minutes.` }), h('button', { class: 'btn sm primary', text: 'Stop and show searches', onclick: () => waLdapStop(body) })]
      : r.state === 'asking'
        ? h('span', { class: 'muted', text: 'Waiting for Windows’ admin prompt…' })
        : r.state === 'reading'
          ? h('span', { class: 'muted', text: 'Reading what was recorded…' })
          : [
              h('button', { class: 'btn sm primary', id: 'waldaprec', text: 'Record searches', disabled: !WA.app || WA.busy, title: WA.app ? `Record the LDAP searches ${waExe()} makes. Windows asks for admin rights once.` : 'Pick an app first', onclick: () => waLdapRecord(body) }),
              h('span', { class: 'muted fine', text: WA.app ? 'Windows asks for admin rights once.' : 'Pick an app to record its searches.' }),
              r.state === 'failed' ? h('span', { class: 'rerr inline', text: r.message }) : null,
            ],
  );
  clear(
    body,
    dom ? h('div', { class: 'wadom muted' }, dom.joined ? `Domain ${dom.domain} · signed in as ${dom.user}${dom.dc ? ' · domain controller ' + dom.dc : ''}` : `Not in a domain · signed in as ${dom.user}`) : null,
    waSection(
      'Searches',
      d.searches.length || null,
      rec,
      d.searches.length
        ? waTable(
            ['Time', 'Base', 'Filter', 'Scope', 'Attributes', ''],
            d.searches.map((s) => [h('span', { class: 'mono nowrap', text: waTime(s.time) }), h('span', { class: 'mono', text: s.base }), h('span', { class: 'mono wafilter', text: s.filter }), s.scope, h('span', { class: 'mono', text: s.attributes }), h('button', { class: 'iconbtn', text: '⧉', title: 'Copy the filter', onclick: () => copyText(s.filter) })]),
            'ldaps',
          )
        : r.state === 'done'
          ? waNone(`No searches from ${r.exe} were recorded. Restart it after pressing Record, so Windows traces it.`)
          : null,
    ),
    waSection('Directory connections', conns.length || null, waConnTable(conns, LDAP_PORT_NAMES)),
  );
  waAgain(body, live ? 1500 : 3000, () => waLdap(body));
}

async function waLdapRecord(body) {
  WA.busy = true;
  waShow();
  try {
    await api('/api/winapps/ldap/record', { method: 'POST', body: { app: waExe() } });
  } catch (e) {
    toast(e.message, 'err');
  }
  WA.busy = false;
  if (body.isConnected) waShow();
}

async function waLdapStop(body) {
  try {
    await api('/api/winapps/ldap/stop', { method: 'POST' });
  } catch (e) {
    toast(e.message, 'err');
  }
  if (body.isConnected) waShow();
}

/* ---- SMB ---- */

const SMB_PORT_NAMES = { 445: '445 SMB', 139: '139 NetBIOS' };

async function waSmb(body) {
  let d;
  try {
    d = await api('/api/winapps/smb?app=' + encodeURIComponent(WA.app));
  } catch (e) {
    return waFail(body, e);
  }
  const conns = waRemember('smb', d.connections);
  const yesNo = (v) => (v == null ? '' : v ? 'Yes' : 'No');
  const pipes = h('div', { class: 'wapipes' });
  const drawPipes = () => {
    const rows = d.pipes.filter((p) => waHas(WA.q, p));
    clear(pipes, rows.length ? rows.slice(0, 400).map((p) => h('span', { class: 'mono wapipe', text: '\\\\.\\pipe\\' + p, title: 'Send a message to it', onclick: () => waPipe(p) })) : waNone('No pipe matches.'));
  };
  clear(
    body,
    waSection(
      'Sessions',
      d.sessions.length || null,
      d.sessions_denied
        ? waNone('Windows shows open sessions to administrators only. Connections and shares below still show where the app goes.')
        : d.sessions.length
          ? waTable(['Server', 'Share', 'User', 'Dialect', 'Signed', 'Encrypted', 'Open files'], d.sessions.map((s) => [h('span', { class: 'mono', text: s.server }), h('span', { class: 'mono', text: s.share }), s.user, s.dialect, yesNo(s.signed), yesNo(s.encrypted), s.opens]))
          : waNone('No open sessions.'),
    ),
    waSection('Mapped shares', d.mappings.length || null, d.mappings.length ? waTable(['Drive', 'Share', 'Status'], d.mappings.map((m) => [m.local, h('span', { class: 'mono', text: m.remote }), m.status])) : waNone('No mapped shares.')),
    waSection('File server connections', conns.length || null, waConnTable(conns, SMB_PORT_NAMES)),
    waSection('Named pipes', d.pipes.length, h('div', { class: 'wactl' }, waFind('Find a pipe', drawPipes)), pipes),
    waSection(
      'SMB client events',
      d.events.length || null,
      d.events.length
        ? waTable(['Time', 'Level', 'ID', 'Message'], d.events.slice(0, 100).map((e) => [h('span', { class: 'mono nowrap', text: waTime(e.time) }), h('span', { class: 'tag ' + (WA_LEVEL[e.level] || WA_LEVEL[4])[1], text: (WA_LEVEL[e.level] || WA_LEVEL[4])[0] }), e.id, h('span', { class: 'ell', text: (e.message || '').split('\n')[0], title: e.message })]))
        : waNone(d.events_denied.length ? 'Only an administrator can read the SMB client logs here.' : 'Nothing in the last 24 hours.'),
    ),
  );
  drawPipes();
  waAgain(body, 4000, () => waSmb(body));
}

/* ---- Certificates ---- */

const WA_STORES = { My: 'Personal', Root: 'Trusted roots', CA: 'Intermediate', AuthRoot: 'Third-party roots', TrustedPeople: 'Trusted people', TrustedPublisher: 'Trusted publishers', Disallowed: 'Untrusted' };
const waStore = (c) => `${c.location === 'CurrentUser' ? 'You' : 'This PC'} · ${WA_STORES[c.store] || c.store}`;

async function waCerts(body) {
  let d;
  try {
    d = await api('/api/winapps/certs');
  } catch (e) {
    return waFail(body, e);
  }
  const now = Date.now() / 1000;
  const list = h('div', { class: 'walist' });
  const scopes = {
    mine: ['With a private key', (c) => c.has_key],
    roots: ['Trusted roots', (c) => c.store === 'Root' || c.store === 'AuthRoot'],
    all: ['All', () => true],
  };
  const draw = () => {
    const rows = d.certs.filter(scopes[WA.certScope][1]).filter((c) => waHas(WA.q, c.subject, c.issuer, c.thumbprint, c.names.join(' '), c.uses.join(' '), c.friendly));
    clear(
      list,
      rows.length
        ? waTable(
            ['Issued to', 'Issued by', 'Expires', 'Use', 'Store', ''],
            rows.flatMap((c) => {
              const key = c.location + c.store + c.thumbprint;
              const open = WA.open === key;
              const expired = c.not_after < now;
              const tr = h(
                'tr',
                { class: 'waev' + (open ? ' open' : ''), onclick: () => ((WA.open = open ? null : key), draw()) },
                h('td', { class: 'ell', title: c.subject }, waCn(c.subject) || c.friendly, c.has_key ? h('span', { class: 'tag in wakey', text: 'Key', title: 'Windows holds the private key' }) : null),
                h('td', { class: 'ell', text: waCn(c.issuer), title: c.issuer }),
                h('td', { class: 'nowrap' + (expired ? ' waexp' : ''), text: waDate(c.not_after) + (expired ? ' · expired' : '') }),
                h('td', { class: 'ell', text: c.uses.join(', ') || (c.is_ca ? 'Certificate authority' : 'Any') }),
                h('td', { class: 'nowrap muted', text: waStore(c) }),
                h('td', {}, h('button', { class: 'iconbtn', text: '⤓', title: 'Save as .pem', onclick: (e) => (e.stopPropagation(), waSaveCert(c)) })),
              );
              if (!open) return [tr];
              const kv = [
                ['Subject', c.subject],
                ['Issuer', c.issuer],
                ['Names', c.names.join(', ')],
                ['Valid', `${waDate(c.not_before)} to ${waDate(c.not_after)}`],
                ['Key', c.key + (c.has_key ? ' · private key on this PC' : '')],
                ['Thumbprint', c.thumbprint],
                ['Friendly name', c.friendly],
              ].filter(([, v]) => v);
              return [tr, h('tr', { class: 'wamore' }, h('td', { colspan: 6 }, h('div', { class: 'wakv' }, kv.flatMap(([k, v]) => [h('span', { class: 'muted', text: k }), h('span', { class: 'mono', text: v })])), h('div', { class: 'wactl' }, h('button', { class: 'btn sm', text: 'Copy PEM', onclick: () => copyText(waPem(c.der)) }), h('button', { class: 'btn sm', text: 'Save .pem', onclick: () => waSaveCert(c) }))))];
            }),
            'wacerts',
          )
        : waNone('No certificate matches.'),
    );
  };
  clear(
    body,
    h(
      'div',
      { class: 'wactl' },
      h('div', { class: 'seg wseg sm' }, Object.entries(scopes).map(([k, [label, f]]) => h('button', { class: WA.certScope === k ? 'on' : '', text: `${label} ${d.certs.filter(f).length}`, onclick: () => ((WA.certScope = k), (WA.open = null), waCerts(body)) }))),
      waFind('Find a certificate', draw),
    ),
    list,
  );
  draw();
}

const waPem = (der) => '-----BEGIN CERTIFICATE-----\n' + der.match(/.{1,64}/g).join('\n') + '\n-----END CERTIFICATE-----\n';

function waSaveCert(c) {
  const name = (waCn(c.subject) || c.thumbprint).replace(/[\\/:*?"<>|]+/g, '-') + '.pem';
  const a = h('a', { href: URL.createObjectURL(new Blob([waPem(c.der)], { type: 'application/x-pem-file' })), download: name, hidden: true });
  document.body.append(a);
  a.click();
  setTimeout(() => (URL.revokeObjectURL(a.href), a.remove()), 1000);
}

/* ---- Certificate services (AD CS) ---- */

async function waAdcs(body, base) {
  base = base || '/api/winapps';
  let d;
  try {
    d = await api(base + '/adcs');
  } catch (e) {
    return waFail(body, e);
  }
  if (!d.domain.joined) return clear(body, h('div', { class: 'empty' }, h('h3', { text: 'This PC is not in a domain' }), h('p', { text: 'Certificate services come from an Active Directory domain. Join one, or run Plonix on a PC that is in one.' })));
  if (!d.authorities.length) return clear(body, h('div', { class: 'empty' }, h('h3', { text: 'No certificate authority' }), h('p', { text: `${d.domain.domain} has no certificate authority in its directory.` })));
  const ready = (t) => t.can_enroll && t.authorities.length;
  const list = h('div', { class: 'walist' });
  const draw = () => {
    const rows = d.templates.filter((t) => waHas(WA.q, t.display, t.name, t.uses.join(' ')));
    clear(
      list,
      waTable(
        ['Template', 'Use', '', ''],
        rows.map((t) => [
          h('span', { title: t.name }, t.display, t.display !== t.name ? h('span', { class: 'muted', text: ' ' + t.name }) : null),
          h('span', { class: 'ell', text: t.uses.join(', ') }),
          h(
            'span',
            { class: 'watags' },
            t.worth_a_look ? h('span', { class: 'tag bad', text: 'Worth a look', title: (t.notes || []).join('. ') }) : null,
            ready(t) ? h('span', { class: 'tag in', text: 'You can request' }) : !t.authorities.length ? h('span', { class: 'tag out', text: 'Not published' }) : null,
            t.you_name_subject ? h('span', { class: 'tag upd', text: 'You name the subject', title: 'The request, not the directory, says who the certificate is for' }) : null,
            t.needs_approval ? h('span', { class: 'tag out', text: 'Needs approval' }) : null,
            t.needs_signatures ? h('span', { class: 'tag out', text: 'Needs a signature' }) : null,
          ),
          h(
            'span',
            { class: 'watags' },
            ready(t) ? h('button', { class: 'btn sm', text: 'Request', onclick: () => waEnroll(t, d, base) }) : null,
            t.worth_a_look ? waSaveBtn(() => (base === '/api/winapps' ? waFinding : dmFinding)(`Certificate template ${t.name} is worth a look`, [`Domain: ${d.domain.domain}`, ...(t.notes || []), `Uses: ${t.uses.join(', ')}`, `Published by: ${t.authorities.join(', ') || 'none'}`], 'high')) : null,
          ),
        ]),
        'watpl',
      ),
    );
  };
  clear(
    body,
    h('div', { class: 'wadom muted' }, `${d.domain.domain} · ${d.authorities.map((a) => `${a.name} on ${a.host}`).join(' · ')}`),
    h('div', { class: 'wactl' }, waFind('Find a template', draw), h('span', { class: 'muted fine', text: `${d.templates.filter(ready).length} of ${d.templates.length} you can request` })),
    list,
  );
  draw();
}

function waEnroll(t, d, base) {
  const go = h('button', {
    class: 'btn primary',
    text: 'Request',
    onclick: async () => {
      go.disabled = true;
      try {
        const r = await api((base || '/api/winapps') + '/adcs/request', { method: 'POST', body: { template: t.name } });
        closeModal();
        toast(r.status === 'Issued' ? `${t.display} certificate issued. It is in Certificates, with a private key.` : `Request sent: ${r.status}.`, 'ok');
      } catch (e) {
        m.err.textContent = e.message;
        go.disabled = false;
      }
    },
  });
  const m = modal(`Request a ${t.display} certificate?`, [h('div', { text: `For ${d.domain.user}, from ${t.authorities.join(' or ')}. It goes into your Personal store.` }), h('div', { class: 'muted', text: 'The certificate authority keeps a record of the request.' })], [h('button', { class: 'btn', text: 'Cancel', onclick: closeModal }), go]);
}
