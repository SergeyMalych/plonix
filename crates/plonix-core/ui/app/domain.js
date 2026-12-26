// Plonix window: Domain: the signed-in account's Active Directory domain, read as that account.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   Domain
   What the signed-in account can see and reach in its domain. Every tab
   is a plain read as that account, on request. The share sweep goes one
   computer at a time and stops on Stop.
   ====================================================================== */

const DM = { target: 'Domain Admins', rights: null, tab: 'overview', q: '', open: null, timer: null, cache: {}, hosts: null, filter: '', attrs: 'sAMAccountName,description', base: '', result: null };

const DM_TABS = [
  ['overview', 'Overview'],
  ['me', 'Me'],
  ['accounts', 'Accounts'],
  ['shares', 'Shares'],
  ['rights', 'Rights'],
  ['adcs', 'Certificate services'],
  ['query', 'Query'],
];

/** Searches to start from in the Query tab. */
const DM_SAVED = [
  ['Domain admins', '(&(objectCategory=group)(cn=Domain Admins))', 'member'],
  ['Groups with admin in the name', '(&(objectCategory=group)(cn=*admin*))', 'cn,member,description'],
  ['Users created this year', '(&(objectCategory=person)(whenCreated>=' + new Date().getFullYear() + '0101000000.0Z))', 'sAMAccountName,whenCreated,description'],
  ['Disabled accounts', '(&(objectCategory=person)(userAccountControl:1.2.840.113556.1.4.803:=2))', 'sAMAccountName,description'],
  ['Servers', '(&(objectCategory=computer)(operatingSystem=*server*))', 'name,dNSHostName,operatingSystem'],
  ['Old operating systems', '(&(objectCategory=computer)(|(operatingSystem=*2008*)(operatingSystem=*2003*)(operatingSystem=*Windows 7*)(operatingSystem=*XP*)))', 'name,operatingSystem'],
  ['Group policies', '(objectClass=groupPolicyContainer)', 'displayName,gPCFileSysPath'],
  ['Service accounts (managed)', '(objectClass=msDS-GroupManagedServiceAccount)', 'sAMAccountName,msDS-GroupMSAMembership'],
];

const DM_ATTRS = ['sAMAccountName', 'cn', 'name', 'displayName', 'description', 'distinguishedName', 'memberOf', 'member', 'mail', 'userPrincipalName', 'servicePrincipalName', 'userAccountControl', 'adminCount', 'pwdLastSet', 'lastLogonTimestamp', 'whenCreated', 'whenChanged', 'operatingSystem', 'dNSHostName', 'objectSid', 'msDS-AllowedToDelegateTo', 'managedBy', 'gPCFileSysPath', 'title', 'department', 'manager'];

async function renderDomain(main) {
  clear(
    main,
    h(
      'div',
      { class: 'view waview' },
      h('div', { class: 'toolbar' }, backButton(), h('h2', { text: 'Domain' }), h('span', { class: 'hint' }), h('button', { class: 'iconbtn', text: '↻', title: 'Read again', 'aria-label': 'Refresh', onclick: () => ((DM.cache = {}), dmShow()) })),
      h('div', { class: 'watabs' }, h('div', { class: 'seg wseg', id: 'dmseg' })),
      h('div', { class: 'wabody', id: 'dmbody' }),
    ),
  );
  dmTabs();
  dmShow();
}

function dmTabs() {
  const seg = $('#dmseg');
  if (!seg) return;
  clear(seg, DM_TABS.map(([k, label]) => h('button', { id: 'dmtab-' + k, class: DM.tab === k ? 'on' : '', text: label, onclick: () => ((DM.tab = k), (DM.q = ''), (DM.open = null), dmTabs(), dmShow()) })));
}

function dmShow() {
  clearTimeout(DM.timer);
  const body = $('#dmbody');
  if (!body) return;
  clear(body, h('div', { class: 'muted waload', text: 'Asking the domain…' }));
  ({ overview: dmOverview, me: dmMe, accounts: dmAccounts, shares: dmShares, rights: dmRights, adcs: (b) => waAdcs(b, '/api/domain'), query: dmQuery })[DM.tab](body);
}

/** Reads once per visit; ↻ reads again. */
async function dmGet(path) {
  if (!DM.cache[path]) DM.cache[path] = api(path).catch((e) => ((DM.cache[path] = null), Promise.reject(e)));
  return DM.cache[path];
}

async function dmFinding(title, lines, severity) {
  try {
    const f = await api('/api/findings', { method: 'POST', body: { title, severity: severity || 'medium', description: lines.filter(Boolean).join('\n') } });
    toast(`Saved as finding #${f.id}`, 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}

const dmKv = (pairs) => h('div', { class: 'wakv wafacts' }, pairs.filter(([, v]) => v !== '' && v != null).flatMap(([k, v]) => [h('span', { class: 'muted', text: k }), h('span', { class: 'mono', text: String(v) })]));

/* ---- Overview ---- */

async function dmOverview(body) {
  let d;
  try {
    d = await dmGet('/api/domain/overview');
  } catch (e) {
    return waFail(body, e);
  }
  const quota = Number(d.machine_quota);
  clear(
    body,
    dmKv([
      ['Domain', d.domain],
      ['Forest', d.forest],
      ['Level', d.level],
      ['Users', d.users],
      ['Computers', d.computers],
    ]),
    waSection(
      'Policy',
      null,
      dmKv([
        ['Shortest password', d.min_password],
        ['Passwords remembered', d.password_history],
        ['Password age limit', d.max_password_age],
        ['Lockout after', d.lockout_threshold === '0' ? 'never' : d.lockout_threshold ? `${d.lockout_threshold} wrong tries` : ''],
        ['Locked for', d.lockout_duration],
        ['Computers each user may add', d.machine_quota],
      ]),
      h(
        'div',
        { class: 'watags' },
        d.lockout_threshold === '0' ? h('span', { class: 'tag bad', text: 'No lockout' }) : null,
        Number(d.min_password) > 0 && Number(d.min_password) < 12 ? h('span', { class: 'tag upd', text: `Passwords from ${d.min_password} characters` }) : null,
        quota > 0 ? h('span', { class: 'tag upd', text: `Any user may add ${quota} computers` }) : null,
      ),
    ),
    waSection('Domain controllers', d.controllers.length, waTable(['Name', 'Address', 'System', 'Site'], d.controllers.map((c) => [c.name, h('span', { class: 'mono', text: c.address }), c.os, c.site]))),
    d.trusts.length ? waSection('Trusts', d.trusts.length, waTable(['Domain', 'Direction', 'Kind'], d.trusts.map((t) => [t.target, t.direction, t.kind]))) : null,
  );
}

/* ---- Me ---- */

async function dmMe(body) {
  let d;
  try {
    d = await dmGet('/api/domain/me');
  } catch (e) {
    return waFail(body, e);
  }
  const list = h('div', { class: 'walist' });
  const draw = () => clear(list, waTable(['Group'], d.groups.filter((g) => waHas(DM.q, g)).map((g) => [h('span', { class: d.admin_groups.includes(g) ? 'dmhot' : '', text: g })])));
  clear(
    body,
    dmKv([
      ['Account', d.name],
      ['SID', d.sid],
      ['DN', d.dn],
      ['Password set', d.password_set ? waTime(d.password_set) : ''],
      ['Description', d.description],
    ]),
    d.admin_groups.length ? h('div', { class: 'watags' }, d.admin_groups.map((g) => h('span', { class: 'tag bad', text: g }))) : null,
    waSection('Groups', d.groups.length, h('input', { class: 'wafind', type: 'search', placeholder: 'Find a group', value: DM.q, oninput: (e) => ((DM.q = e.target.value), draw()) }), list),
  );
  draw();
}

/* ---- Accounts ---- */

async function dmAccounts(body) {
  let d;
  try {
    d = await dmGet('/api/domain/accounts');
  } catch (e) {
    return waFail(body, e);
  }
  const found = d.groups.filter((g) => g.entries.length);
  clear(
    body,
    found.length ? null : waNone('Nothing stood out in the directory.'),
    d.groups.map((g) =>
      h(
        'div',
        { class: 'wacheck ' + (g.entries.length ? 'look' : 'ok') },
        h('span', { class: 'tag ' + (g.entries.length ? 'bad' : 'in'), text: g.entries.length ? String(g.entries.length) : 'None' }),
        h(
          'div',
          { class: 'wacbody' },
          h('div', { class: 'wactitle dmhead', text: g.title, onclick: () => g.entries.length && ((DM.open = DM.open === g.id ? null : g.id), dmAccounts(body)) }),
          h('div', { class: 'muted fine', text: g.why }),
          DM.open === g.id ? waTable(['Account', 'Detail'], g.entries.map((e) => [h('span', { title: e.dn, text: e.name }), h('span', { class: 'mono', text: e.detail })]), 'dmacc') : null,
        ),
        g.entries.length ? waSaveBtn(() => dmFinding(`${g.title}: ${g.entries.length} in the domain`, [g.why, '', ...g.entries.slice(0, 100).map((e) => `${e.name}${e.detail ? ' · ' + e.detail : ''}`)])) : null,
      ),
    ),
  );
}

/* ---- Shares ---- */

async function dmShares(body) {
  let sw;
  try {
    sw = await api('/api/domain/shares');
  } catch (e) {
    return waFail(body, e);
  }
  const running = sw.state === 'running';
  if (!running && !DM.hosts) {
    try {
      DM.hosts = (await dmGet('/api/domain/computers')).computers;
    } catch (e) {
      return waFail(body, e);
    }
  }
  const hosts = (DM.hosts || []).filter((c) => c.host);
  const head = h(
    'div',
    { class: 'warec' },
    running
      ? [h('span', { class: 'cbpill listening' }, h('span', { class: 'cbdot' }), `Looking at ${sw.current || '…'} · ${sw.done} of ${sw.total}`), h('button', { class: 'btn sm primary', text: 'Stop', onclick: async () => (await api('/api/domain/shares/stop', { method: 'POST' }), dmShow()) })]
      : [
          h('button', { class: 'btn sm primary', id: 'dmsweep', text: `Look at shares on ${hosts.length} computers`, disabled: !hosts.length, onclick: () => dmSweep(body, hosts) }),
          h('span', { class: 'muted fine', text: 'One computer at a time, as you.' }),
          sw.state === 'done' || sw.state === 'stopped' ? h('span', { class: 'muted fine', text: `${sw.state === 'done' ? 'Done' : 'Stopped'}: ${sw.done} of ${sw.total}, ${sw.silent.length} did not answer` }) : null,
        ],
  );
  const list = h('div', { class: 'walist' });
  const rows = sw.shares.slice().sort((a, b) => b.write - a.write || b.read - a.read || b.files.length - a.files.length);
  const draw = () => {
    const shown = rows.filter((x) => waHas(DM.q, x.host, x.name, x.remark, x.files.join(' ')));
    clear(
      list,
      shown.length
        ? waTable(
            ['Share', 'You can', 'Files worth a look', ''],
            shown.map((x) => [
              h('span', { class: 'mono', text: `\\\\${x.host}\\${x.name}`, title: x.remark }),
              h('span', { class: 'watags' }, x.write ? h('span', { class: 'tag bad', text: 'Write' }) : null, x.read ? h('span', { class: 'tag in', text: 'Read' }) : h('span', { class: 'tag out', text: 'No access' })),
              x.files.length ? h('div', { class: 'mono fine waitems' }, x.files.slice(0, 6).map((f) => h('div', { text: f })), x.files.length > 6 ? h('div', { class: 'muted', text: `and ${x.files.length - 6} more` }) : null) : '',
              x.write || x.files.length ? waSaveBtn(() => dmFinding(`${x.write ? 'Writable' : 'Readable'} share \\\\${x.host}\\${x.name}`, [`You can ${x.write ? 'write to' : 'read'} it.`, x.remark, ...x.files.map((f) => 'File: ' + f)])) : '',
            ]),
            'dmshares',
          )
        : waNone(sw.shares.length ? 'Nothing matches.' : running ? 'Shares show up here as they are found.' : ''),
    );
  };
  clear(body, head, rows.length ? h('div', { class: 'wactl' }, waFind('Find a share or file', draw), h('span', { class: 'muted fine', text: `${rows.filter((x) => x.read).length} readable, ${rows.filter((x) => x.write).length} writable` })) : null, list);
  draw();
  if (running) DM.timer = setTimeout(() => body.isConnected && !isTyping() && dmShares(body), 2000);
}

async function dmSweep(body, hosts) {
  try {
    await api('/api/domain/shares/start', { method: 'POST', body: { hosts: hosts.map((c) => c.host) } });
  } catch (e) {
    toast(e.message, 'err');
  }
  dmShares(body);
}

/* ---- Query ---- */

function dmQuery(body) {
  const filter = h('input', { class: 'mono dmfilter', placeholder: '(&(objectCategory=person)(adminCount=1))', value: DM.filter, oninput: (e) => (DM.filter = e.target.value) });
  const attrs = h('input', { class: 'mono', list: 'dmattrs', placeholder: 'sAMAccountName,description', value: DM.attrs, oninput: (e) => (DM.attrs = e.target.value) });
  const base = h('input', { class: 'mono', placeholder: 'Base DN (the whole domain when empty)', value: DM.base, oninput: (e) => (DM.base = e.target.value) });
  const out = h('div', { class: 'walist' });
  const run = async () => {
    clear(out, h('div', { class: 'muted waload', text: 'Searching…' }));
    try {
      DM.result = await api(`/api/domain/query?filter=${encodeURIComponent(DM.filter)}&attributes=${encodeURIComponent(DM.attrs)}&base=${encodeURIComponent(DM.base)}&max=1000`);
    } catch (e) {
      return clear(out, h('div', { class: 'rerr', text: e.message }));
    }
    drawResult();
  };
  const drawResult = () => {
    const r = DM.result;
    if (!r) return clear(out);
    const cols = DM.attrs.split(',').map((a) => a.trim()).filter(Boolean);
    clear(out, h('div', { class: 'muted fine', text: `${r.rows.length} found under ${r.base}` }), r.rows.length ? waTable(cols, r.rows.map((row) => cols.map((c) => h('span', { class: 'mono', text: row[c] || '' }))), 'dmres') : null);
  };
  clear(
    body,
    h('datalist', { id: 'dmattrs' }, DM_ATTRS.map((a) => h('option', { value: a }))),
    h('div', { class: 'wachips' }, DM_SAVED.map(([label, f, a]) => h('button', { class: 'chip', text: label, onclick: () => ((DM.filter = f), (DM.attrs = a), dmQuery(body), run()) }))),
    h('div', { class: 'dmform' }, h('label', { class: 'muted fine', text: 'Filter' }), filter, h('label', { class: 'muted fine', text: 'Attributes' }), attrs, h('label', { class: 'muted fine', text: 'Base' }), base),
    h('div', { class: 'warec' }, h('button', { class: 'btn sm primary', id: 'dmrun', text: 'Search', onclick: run })),
    out,
  );
  filter.addEventListener('keydown', (e) => e.key === 'Enter' && run());
  drawResult();
}

/* ---- Rights ---- */

const dmStep = (s, last) => [h('span', { class: 'chip', text: s.from }), h('span', { class: 'muted dmright', text: s.right + ' →' }), last ? h('span', { class: 'chip dmgoal', text: s.to }) : null];

function dmRights(body) {
  const input = h('input', { class: 'dmtarget', value: DM.target, placeholder: 'Domain Admins', oninput: (e) => (DM.target = e.target.value) });
  const out = h('div', { class: 'walist' });
  const run = async () => {
    clear(out, h('div', { class: 'muted waload', text: 'Reading memberships and permissions… this can take a minute.' }));
    try {
      DM.rights = await api('/api/domain/rights?target=' + encodeURIComponent(DM.target));
    } catch (e) {
      return clear(out, h('div', { class: 'rerr', text: e.message }));
    }
    draw();
  };
  const draw = () => {
    const r = DM.rights;
    if (!r) return clear(out);
    clear(
      out,
      h('div', { class: 'muted fine', text: `${r.read} objects read` }),
      waSection(
        `Your ways to ${r.target}`,
        r.paths.length,
        r.paths.length
          ? r.paths.map((p) =>
              h(
                'div',
                { class: 'dmpath' },
                p.length ? p.map((s, i) => dmStep(s, i === p.length - 1)) : h('span', { class: 'chip dmgoal', text: 'You are already in it' }),
                waSaveBtn(() => dmFinding(`A normal account can reach ${r.target}`, ['Path:', ...p.map((s) => `${s.from} ${s.right} ${s.to}`)], 'high')),
              ),
            )
          : waNone(`No path from your account to ${r.target} within the steps read.`),
      ),
      waSection(`Who can act on ${r.target}`, r.direct.length, r.direct.length ? waTable(['Who', 'Can'], r.direct.map((s) => [s.from, s.right])) : waNone('Only the built-in admins.')),
    );
  };
  clear(body, h('div', { class: 'warec' }, h('span', { class: 'muted', text: 'Paths to' }), input, h('button', { class: 'btn sm primary', id: 'dmrights', text: 'Find paths', onclick: run })), out);
  input.addEventListener('keydown', (e) => e.key === 'Enter' && run());
  draw();
}
