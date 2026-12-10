// Plonix window: GraphQL: the operations seen in traffic, the schema behind each endpoint, and the Bench's GraphQL editor.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   GraphQL
   The screen lists every operation the traffic carried, per endpoint, and
   the schema behind it: loaded from the server when the user asks, imported
   from a file, or pieced together from the traffic. It marks where to look
   first (operations nobody was seen calling, sensitive-sounding fields,
   arguments that take an id) and turns any of them into a ready request on
   the Bench. Nothing here sends on its own.
   ====================================================================== */

const GQ = { data: null, url: null, tab: 'ops', sel: null, filter: '', schemas: new Map(), loading: false, ac: null };

/** Field and argument names worth a second look: who someone is, what they may do, money. */
const GQL_SENSITIVE = /pass(word)?|secret|token|api_?key|private|role|admin|permission|scope|is_?staff|email|phone|ssn|birth|card|iban|account_?number|balance|salary|price|discount|coupon|credit|refund|owner|internal/i;
/** An argument that picks one object by its id: where one user reaching another's data shows. */
const gqlIdArg = (a) => /^(id|ids)$|Ids?$|_ids?$|ID$/.test(a.name) || gqlNamed(a.type) === 'ID';
const gqlNamed = (t) => (t || '').replace(/[[\]!]/g, '');
const GQL_SCALARS = new Set(['String', 'Int', 'Float', 'Boolean', 'ID']);

/** The kept or pieced-together schema for an endpoint, fetched once per visit. */
async function gqlSchema(url, fresh) {
  if (!fresh && GQ.schemas.has(url)) return GQ.schemas.get(url);
  const s = await api('/api/graphql/schema?url=' + encodeURIComponent(url));
  GQ.schemas.set(url, s);
  return s;
}

const gqlType = (s, name) => (s && s.schema && s.schema.types.find((t) => t.name === name)) || null;
const gqlRoot = (s, kind) => (s && s.schema ? s.schema[kind + '_type'] : null);

async function renderGraphql(main) {
  const wrap = h('div', { class: 'mapwrap gqlwrap' });
  append(wrap, [h('div', { class: 'hostlist gqllist', id: 'gqllist' }), widthGrip(wrap, 'plonix.gqlw', '--mapw'), h('div', { class: 'hostdetail gqldetail', id: 'gqldetail' })]);
  clear(
    main,
    h(
      'div',
      { class: 'view' },
      h('div', { class: 'toolbar', id: 'gqlbar' }, backButton(), h('h2', { text: 'GraphQL' }), h('span', { class: 'hint', text: 'Every GraphQL operation in your traffic and the schema behind it.' })),
      h('div', { class: 'traffic' }, wrap, h('div', { id: 'inspslot' })),
    ),
  );
  await loadGraphql();
}

async function loadGraphql(fresh) {
  if (fresh) GQ.schemas.clear();
  try {
    GQ.data = await api('/api/graphql');
  } catch (e) {
    return clear($('#gqllist') || document.createElement('div'), h('div', { class: 'rerr', text: e.message }));
  }
  const eps = GQ.data.endpoints;
  if (!eps.some((e) => e.url === GQ.url)) GQ.url = (eps.find((e) => e.in_scope) || eps[0] || {}).url || null;
  if (!GQ.url) return drawGqlBar(), drawGqlEmpty();
  await gqlSchema(GQ.url, fresh).catch(() => null);
  drawGqlBar();
  drawGqlList();
  drawGqlDetail();
}

const gqlEndpoint = () => (GQ.data ? GQ.data.endpoints.find((e) => e.url === GQ.url) : null);

function drawGqlBar() {
  const bar = $('#gqlbar');
  if (!bar || !GQ.data) return;
  const eps = GQ.data.endpoints;
  const ep = gqlEndpoint();
  const s = GQ.url && GQ.schemas.get(GQ.url);
  const pick = eps.length > 1
    ? h(
        'select',
        { class: 'gqlpick mono', title: 'GraphQL endpoint', onchange: (e) => ((GQ.url = e.target.value), (GQ.sel = null), loadGraphql()) },
        eps.map((e) => h('option', { value: e.url, selected: e.url === GQ.url, text: `${e.url}  (${e.operations.length})` })),
      )
    : ep
      ? h('span', { class: 'mono gqlurl', text: ep.url })
      : null;
  const src = s ? GQL_SOURCE[s.source] : null;
  clear(
    bar,
    backButton(),
    h('h2', { text: 'GraphQL' }),
    pick,
    src ? h('span', { class: 'tag gqlsrc ' + s.source, text: src.tag, title: src.title }) : null,
    h('span', { class: 'hint' }),
    ep ? h('button', { id: 'gqlload', class: 'btn sm' + (s && s.source === 'traffic' ? ' primary' : ''), text: s && s.source === 'server' ? 'Reload schema' : 'Load schema', title: 'Ask the server for its schema: one read-only request, sent with this endpoint’s captured headers', onclick: () => gqlLoadSchema() }) : null,
    h('button', { class: 'btn sm', text: 'Import schema…', title: 'Use a schema file you have: a .graphql file or an introspection answer in JSON. Sends nothing.', onclick: () => gqlImport() }),
    s && s.source !== 'traffic' ? h('button', { class: 'btn sm', text: 'Use traffic only', title: 'Forget the loaded schema and show only what your traffic reveals', onclick: () => gqlForget() }) : null,
    h('button', { class: 'iconbtn', text: '↻', title: 'Refresh: read the traffic again', 'aria-label': 'Refresh', onclick: () => loadGraphql(true) }),
  );
}

const GQL_SOURCE = {
  server: { tag: 'Schema from the server', title: 'The server answered a schema request, so every type and field is listed, including ones nobody was seen using.' },
  file: { tag: 'Schema from a file', title: 'Read from the schema file you imported.' },
  traffic: { tag: 'Schema from traffic', title: 'Pieced together from the requests and responses you captured, plus fields error messages hinted at. Load the full schema from the server, or import a file, to see the rest.' },
};

function drawGqlEmpty() {
  clear($('#gqllist'));
  const d = $('#gqldetail');
  if (!d) return;
  clear(
    d,
    h(
      'div',
      { class: 'empty gqlempty' },
      h('h3', { text: 'No GraphQL traffic yet' }),
      h('p', { text: 'Browse an app that uses GraphQL through Plonix. Requests to an endpoint such as /graphql show up here, one row per query or mutation, with who sent it.' }),
      h('p', { text: 'Then load the schema, look for operations nobody was seen calling, and open any of them on the Bench as a ready request. The Bench autocompletes the query from the schema.' }),
      h('p', {}, 'Already captured some? Open one in Traffic and choose ', h('b', { text: 'Open in GraphQL' }), ' in the Lens.'),
    ),
  );
}

/* ---- the list: operations, or the schema's roots and types ---- */

function drawGqlList() {
  const box = $('#gqllist');
  const ep = gqlEndpoint();
  if (!box || !ep) return;
  const s = GQ.schemas.get(GQ.url);
  const nTypes = s ? s.schema.types.filter((t) => !t.name.startsWith('__') && !GQL_SCALARS.has(t.name)).length : 0;
  const head = h(
    'div',
    { class: 'hosthead' },
    h(
      'div',
      { class: 'seg gqlseg' },
      [
        ['ops', `Operations ${ep.operations.length}`],
        ['schema', `Schema ${nTypes}`],
        ['access', 'Access'],
      ].map(([k, lbl]) => h('button', { id: 'gqltab-' + k, class: GQ.tab === k ? 'on' : '', text: lbl, onclick: () => ((GQ.tab = k), (GQ.sel = null), drawGqlList(), drawGqlDetail()) })),
    ),
  );
  if (GQ.tab === 'access') return clear(box, head, gqlAccessSetup(ep));
  const search = h('input', {
    type: 'search',
    class: 'gqlfilter',
    placeholder: GQ.tab === 'ops' ? 'Filter operations' : 'Filter fields and types',
    value: GQ.filter,
    spellcheck: 'false',
    oninput: () => ((GQ.filter = search.value), drawRows()),
  });
  const rows = h('div', { class: 'gqlrows' });
  const drawRows = () => clear(rows, GQ.tab === 'ops' ? gqlOpRows(ep) : gqlSchemaRows(s));
  drawRows();
  clear(box, head, search, rows);
}

const gqlMatch = (...texts) => !GQ.filter || texts.some((t) => (t || '').toLowerCase().includes(GQ.filter.toLowerCase()));
const gqlKindTag = (kind) => h('span', { class: 'gqk ' + kind, text: kind === 'mutation' ? 'M' : kind === 'subscription' ? 'S' : 'Q', title: kind });

function gqlOpRows(ep) {
  const ops = ep.operations.filter((o) => gqlMatch(o.name, o.fields.join(' '), o.users.join(' ')));
  if (!ops.length) return h('div', { class: 'empty', text: GQ.filter ? 'Nothing matches.' : 'No operations on this endpoint yet.' });
  if (!GQ.sel && GQ.tab === 'ops') GQ.sel = { op: ops[0].key };
  return ops.map((o) =>
    h(
      'div',
      { class: 'hostrow gqlrow' + (GQ.sel && GQ.sel.op === o.key ? ' on' : ''), onclick: () => ((GQ.sel = { op: o.key }), drawGqlList(), drawGqlDetail()) },
      h('div', { class: 'hn' }, gqlKindTag(o.kind), h('span', { text: o.name || o.fields.join(', ') || 'unnamed', title: o.name || '' }), h('span', { class: 'gqcount', text: '×' + o.count })),
      h(
        'div',
        { class: 'hm' },
        o.name && o.fields.length ? h('span', { class: 'mono', text: o.fields.join(', ') }) : null,
        o.users.slice(0, 3).map((u) => h('span', { class: 'techchip', text: u })),
        o.persisted ? h('span', { class: 'techchip', text: 'stored query', title: 'Sent as a stored query id without its text' }) : null,
        o.errors ? h('span', { class: 'gqerr', text: 'errors', title: 'The newest response carried GraphQL errors' }) : null,
      ),
    ),
  );
}

/** The marks a root field gets: what makes it worth trying first. */
function gqlMarks(s, typeName, f, root) {
  const marks = [];
  const used = (s.usage || {})[`${typeName}.${f.name}`] || 0;
  if (s.source !== 'traffic' && root && !used) marks.push({ cls: 'unseen', text: 'never seen', why: 'Nobody was seen calling this. Operations the app never uses are often meant for other roles: try it as the user with the fewest rights.' });
  if ((f.args || []).some(gqlIdArg)) marks.push({ cls: 'idarg', text: 'takes an id', why: 'It picks an object by id. Send it with an id that belongs to another user and see whether their data comes back.' });
  if (GQL_SENSITIVE.test(f.name) || (f.args || []).some((a) => GQL_SENSITIVE.test(a.name))) marks.push({ cls: 'sens', text: 'sensitive', why: 'Its name suggests personal data, rights or money. Check who can read or change it.' });
  if (f.hinted) marks.push({ cls: 'hint', text: 'from an error', why: 'An error message suggested this field, so it exists even though the schema is not public.' });
  return { marks, used };
}

function gqlSchemaRows(s) {
  if (!s || !s.schema.types.length) return h('div', { class: 'empty', text: 'No schema yet. Load it from the server, or import a file.' });
  const out = [];
  for (const kind of ['query', 'mutation', 'subscription']) {
    const rootName = gqlRoot(s, kind);
    const t = rootName && gqlType(s, rootName);
    if (!t) continue;
    const fields = t.fields.filter((f) => gqlMatch(f.name, f.type));
    if (!fields.length) continue;
    out.push(h('div', { class: 'lbl gqlgroup', text: { query: 'Queries', mutation: 'Mutations', subscription: 'Subscriptions' }[kind] + ` (${fields.length})` }));
    // Worth-a-look first: never seen, then marked, then the rest.
    const scored = fields.map((f) => ({ f, m: gqlMarks(s, t.name, f, true) })).sort((a, b) => b.m.marks.length - a.m.marks.length || a.f.name.localeCompare(b.f.name));
    for (const { f, m } of scored) {
      const on = GQ.sel && GQ.sel.type === t.name && GQ.sel.field === f.name;
      out.push(
        h(
          'div',
          { class: 'hostrow gqlrow' + (on ? ' on' : ''), onclick: () => ((GQ.sel = { type: t.name, field: f.name, kind }), drawGqlList(), drawGqlDetail()) },
          h('div', { class: 'hn' }, gqlKindTag(kind), h('span', { class: 'mono', text: f.name }), m.used ? h('span', { class: 'gqcount', text: '×' + m.used, title: 'Times your traffic used it' }) : null),
          h('div', { class: 'hm' }, h('span', { class: 'mono', text: f.args && f.args.length ? gqlSig(f) : f.type }), m.marks.map((x) => h('span', { class: 'gqmark ' + x.cls, text: x.text, title: x.why }))),
        ),
      );
    }
  }
  const others = s.schema.types.filter((t) => !t.name.startsWith('__') && !GQL_SCALARS.has(t.name) && ![gqlRoot(s, 'query'), gqlRoot(s, 'mutation'), gqlRoot(s, 'subscription')].includes(t.name) && gqlMatch(t.name, ...(t.fields || []).map((f) => f.name)));
  if (others.length) {
    out.push(h('div', { class: 'lbl gqlgroup', text: `Types (${others.length})` }));
    for (const t of others) {
      const sens = (t.fields || []).filter((f) => GQL_SENSITIVE.test(f.name)).length;
      out.push(
        h(
          'div',
          { class: 'hostrow gqlrow' + (GQ.sel && GQ.sel.type === t.name && !GQ.sel.field ? ' on' : ''), onclick: () => ((GQ.sel = { type: t.name }), drawGqlList(), drawGqlDetail()) },
          h('div', { class: 'hn' }, h('span', { class: 'mono', text: t.name })),
          h('div', { class: 'hm' }, h('span', { text: gqlTypeSummary(t) }), sens ? h('span', { class: 'gqmark sens', text: `${sens} sensitive`, title: 'Fields whose names suggest personal data, rights or money' }) : null),
        ),
      );
    }
  }
  return out.length ? out : h('div', { class: 'empty', text: 'Nothing matches.' });
}

const gqlSig = (f) => (f.args && f.args.length ? `(${f.args.map((a) => a.name + (a.type ? ': ' + a.type : '')).join(', ')})` : '') + (f.type ? ': ' + f.type : '');
function gqlTypeSummary(t) {
  const kind = { OBJECT: 'object', INPUT_OBJECT: 'input', INTERFACE: 'interface', UNION: 'union', ENUM: 'enum', SCALAR: 'scalar' }[t.kind] || t.kind;
  if (t.fields && t.fields.length) return `${kind} · ${t.fields.length} field${t.fields.length === 1 ? '' : 's'}`;
  if (t.values && t.values.length) return `${kind} · ${t.values.length} value${t.values.length === 1 ? '' : 's'}`;
  return kind;
}

/* ---- the detail pane ---- */

function drawGqlDetail() {
  const box = $('#gqldetail');
  const ep = gqlEndpoint();
  if (!box || !ep) return;
  const s = GQ.schemas.get(GQ.url);
  if (GQ.tab === 'access') return gqlAccessDetail(box, ep);
  if (GQ.tab === 'ops') {
    const o = GQ.sel && ep.operations.find((x) => x.key === GQ.sel.op);
    return clear(box, o ? gqlOpDetail(ep, o, s) : h('div', { class: 'empty', text: 'Pick an operation.' }));
  }
  if (GQ.sel && GQ.sel.field) return clear(box, gqlFieldDetail(ep, s, GQ.sel));
  if (GQ.sel && GQ.sel.type) return clear(box, gqlTypeDetail(s, gqlType(s, GQ.sel.type)));
  clear(box, gqlSchemaIntro(ep, s));
}

function gqlSchemaIntro(ep, s) {
  const src = GQL_SOURCE[s ? s.source : 'traffic'];
  const roots = ['query', 'mutation'].map((k) => gqlType(s, gqlRoot(s, k))).filter(Boolean);
  const all = roots.flatMap((t) => t.fields.map((f) => ({ t, f, m: gqlMarks(s, t.name, f, true) })));
  const count = (cls) => all.filter((x) => x.m.marks.some((m) => m.cls === cls)).length;
  return h(
    'div',
    { class: 'gqlpad' },
    h('h3', { text: src.tag }),
    h('p', { class: 'muted', text: src.title }),
    h(
      'div',
      { class: 'gqlstats' },
      [
        ['Operations', all.length, ''],
        ['Never seen', s && s.source !== 'traffic' ? count('unseen') : '–', 'unseen'],
        ['Take an id', count('idarg'), 'idarg'],
        ['Sensitive', count('sens'), 'sens'],
      ].map(([l, n, c]) => h('div', { class: 'gqlstat ' + c }, h('b', { text: String(n) }), h('span', { text: l }))),
    ),
    s && s.source === 'traffic'
      ? h('p', {}, 'Only what your traffic used is known so far. ', h('button', { class: 'link', text: 'Load the schema', onclick: () => gqlLoadSchema() }), ' to see every operation, including the ones nobody was seen calling.')
      : null,
    h('p', { class: 'muted', text: 'Pick an operation on the left. Marked ones are the first to try: send them as each of your users and compare what comes back.' }),
  );
}

function gqlOpDetail(ep, o, s) {
  const pre = (text) => h('pre', { class: 'gqlpre mono', text });
  return h(
    'div',
    { class: 'gqlpad' },
    h(
      'div',
      { class: 'gqlhead' },
      gqlKindTag(o.kind),
      h('h3', { class: 'mono', text: o.name || o.fields.join(', ') || 'unnamed' }),
      h('span', { class: 'count', text: `${o.count} request${o.count === 1 ? '' : 's'}` + (o.batched ? ' · sent in a batch' : '') }),
      h('span', { class: 'hint' }),
      h('button', { class: 'btn sm primary', id: 'gqlbench', text: 'Open in Bench', title: 'The newest request that carried it, ready to edit and send', onclick: () => sendToBench(o.last_id) }),
      o.kind !== 'subscription' ? h('button', { class: 'btn sm', text: 'Check access', title: 'Send it as each saved user and signed out, and compare the answers', onclick: () => gqlCheckOne(o) }) : null,
      h('button', { class: 'btn sm', text: 'Show request', onclick: () => showExchange(o.last_id) }),
    ),
    h(
      'div',
      { class: 'gqlwho' },
      h('span', { class: 'lbl', text: 'Sent by' }),
      o.users.length ? o.users.map((u) => h('span', { class: 'techchip', text: u })) : null,
      o.unknown_sender ? h('span', { class: 'muted', text: o.users.length ? 'and sessions Plonix can’t name' : 'sessions Plonix can’t name yet: save them in Users' }) : null,
    ),
    o.query ? [h('div', { class: 'lbl', text: 'Query' }), pre(gqlFormat(o.query))] : h('p', { class: 'muted', text: 'Sent as a stored query id, without its text. Load the schema to write it out on the Bench.' }),
    o.variables && Object.keys(o.variables).length ? [h('div', { class: 'lbl', text: 'Variables' }), pre(JSON.stringify(o.variables, null, 2))] : null,
    o.ids.length > 1 ? h('div', { class: 'gqlids' }, h('span', { class: 'lbl', text: 'Requests' }), o.ids.map((id) => h('button', { class: 'link mono', text: '#' + id, onclick: () => showExchange(id) }))) : null,
    o.kind === 'mutation' ? h('p', { class: 'mnote', text: 'A mutation changes data. On the Bench, check who may send it: as each saved user, and signed out.' }) : null,
  );
}

function gqlFieldDetail(ep, s, sel) {
  const t = gqlType(s, sel.type);
  const f = t && t.fields.find((x) => x.name === sel.field);
  if (!f) return h('div', { class: 'empty', text: 'That field is gone from the schema.' });
  const { marks, used } = gqlMarks(s, t.name, f, true);
  const ret = gqlType(s, gqlNamed(f.type));
  return h(
    'div',
    { class: 'gqlpad' },
    h(
      'div',
      { class: 'gqlhead' },
      gqlKindTag(sel.kind),
      h('h3', { class: 'mono', text: f.name }),
      h('span', { class: 'count', text: used ? `used ${used}× in traffic` : 'not seen in traffic' }),
      h('span', { class: 'hint' }),
      h('button', { class: 'btn sm primary', id: 'gqlbuild', text: 'Build query', title: 'Write a complete ' + sel.kind + ' for it and open it on the Bench', onclick: () => gqlBuildToBench(ep, s, sel.kind, f) }),
    ),
    h('div', { class: 'mono gqlsig', text: f.name + gqlSig(f) }),
    marks.length ? h('div', { class: 'gqlwhy' }, marks.map((m) => h('div', {}, h('span', { class: 'gqmark ' + m.cls, text: m.text }), h('span', { text: m.why })))) : null,
    f.args && f.args.length
      ? [h('div', { class: 'lbl', text: 'Arguments' }), h('table', { class: 'gqltbl' }, h('tbody', {}, f.args.map((a) => h('tr', {}, h('td', { class: 'mono', text: a.name }), h('td', { class: 'mono muted', text: a.type || '?' }), h('td', {}, gqlIdArg(a) ? h('span', { class: 'gqmark idarg', text: 'id' }) : null)))))]
      : null,
    ret ? gqlTypeFields(s, ret) : null,
  );
}

function gqlTypeDetail(s, t) {
  if (!t) return h('div', { class: 'empty', text: 'That type is gone from the schema.' });
  return h(
    'div',
    { class: 'gqlpad' },
    h('div', { class: 'gqlhead' }, h('h3', { class: 'mono', text: t.name }), h('span', { class: 'count', text: gqlTypeSummary(t) })),
    t.fields && t.fields.length ? gqlTypeFields(s, t) : null,
    t.values && t.values.length ? h('div', { class: 'gqlvals mono' }, t.values.map((v) => h('span', { class: 'techchip', text: v }))) : null,
  );
}

/** The fields of a type, each with how often traffic read it; object types open on click. */
function gqlTypeFields(s, t) {
  return [
    h('div', { class: 'lbl' }, 'Fields of ', h('span', { class: 'mono', text: t.name })),
    h(
      'table',
      { class: 'gqltbl' },
      h(
        'tbody',
        {},
        (t.fields || []).map((f) => {
          const inner = gqlType(s, gqlNamed(f.type));
          const used = (s.usage || {})[`${t.name}.${f.name}`] || 0;
          return h(
            'tr',
            {},
            h('td', { class: 'mono', text: f.name + (f.args && f.args.length ? '(…)' : '') }),
            h('td', {}, inner && inner.fields && inner.fields.length ? h('button', { class: 'link mono', text: f.type, onclick: () => ((GQ.sel = { type: inner.name }), drawGqlList(), drawGqlDetail()) }) : h('span', { class: 'mono muted', text: f.type || '?' })),
            h('td', { class: 'num muted', text: used ? '×' + used : '' }),
            h('td', {}, GQL_SENSITIVE.test(f.name) ? h('span', { class: 'gqmark sens', text: 'sensitive' }) : null, f.hinted ? h('span', { class: 'gqmark hint', text: 'from an error' }) : null),
          );
        }),
      ),
    ),
  ];
}

/* ---- writing operations ---- */

/** A readable layout for a query: one field per line, nested by braces. */
function gqlFormat(q) {
  const out = [];
  let depth = 0;
  let line = '';
  let inStr = false;
  let paren = 0;
  const push = () => {
    if (line.trim()) out.push('  '.repeat(depth) + line.trim());
    line = '';
  };
  for (let i = 0; i < q.length; i++) {
    const c = q[i];
    if (inStr) {
      line += c;
      if (c === '\\') line += q[++i] || '';
      else if (c === '"') inStr = false;
      continue;
    }
    if (c === '"') {
      inStr = true;
      line += c;
    } else if (c === '(') {
      paren++;
      line += c;
    } else if (c === ')') {
      paren--;
      line += c;
    } else if (c === '{' && !paren) {
      line = line.trimEnd() + ' {';
      push();
      depth++;
    } else if (c === '}' && !paren) {
      push();
      depth = Math.max(0, depth - 1);
      line = '}';
      push();
    } else if ((c === '\n' || c === ',') && !paren) {
      push();
    } else if (c === '#') {
      while (i < q.length && q[i] !== '\n') line += q[i++];
      push();
    } else if (/\s/.test(c)) {
      if (paren || !line.trim()) {
        if (line && !line.endsWith(' ')) line += ' ';
      } else {
        // A space between two fields on one line starts a new line.
        const rest = q.slice(i).trimStart();
        if (/^[A-Za-z_.]/.test(rest) && !/^on\b/.test(rest) && !/(\.\.\.|\bon|:)\s*$/.test(line) && !/^(query|mutation|subscription|fragment)\b/.test(line.trim())) push();
        else if (!line.endsWith(' ')) line += ' ';
      }
    } else line += c;
  }
  push();
  return out.join('\n');
}

/** The fields to ask for on a type: its plain fields, and one level of objects. */
function gqlSelection(s, typeName, depth, seen = new Set()) {
  const t = gqlType(s, typeName);
  if (!t || !t.fields || !t.fields.length || t.kind === 'INPUT_OBJECT' || seen.has(typeName)) return '';
  const next = new Set(seen).add(typeName);
  const pad = '  '.repeat(depth + 1);
  const lines = [];
  for (const f of t.fields) {
    if ((f.args || []).some((a) => /!$/.test(a.type))) continue;
    const inner = gqlType(s, gqlNamed(f.type));
    if (!inner || !inner.fields || !inner.fields.length) {
      if (lines.length < 16) lines.push(pad + f.name);
    } else if (depth < 2 && lines.length < 20) {
      const sub = gqlSelection(s, inner.name, depth + 1, next);
      if (sub) lines.push(pad + f.name + sub);
    }
  }
  if (!lines.length) return t.kind === 'UNION' || t.kind === 'INTERFACE' ? ` {\n${pad}__typename\n${'  '.repeat(depth)}}` : '';
  return ` {\n${lines.join('\n')}\n${'  '.repeat(depth)}}`;
}

/** A value seen for an argument of this name in the traffic, else a blank of its type. */
function gqlSampleValue(ep, arg) {
  for (const o of ep ? ep.operations : []) {
    const v = o.variables && o.variables[arg.name];
    if (v !== undefined && v !== null) return v;
  }
  const t = gqlNamed(arg.type);
  if (/^\[/.test(arg.type)) return [];
  return t === 'Int' || t === 'Float' ? 0 : t === 'Boolean' ? false : t === 'String' || t === 'ID' ? '' : null;
}

/** A complete operation for one root field, with its arguments as variables. */
function gqlBuild(ep, s, kind, f) {
  const opName = f.name[0].toUpperCase() + f.name.slice(1);
  const vars = (f.args || []).map((a) => `$${a.name}: ${a.type || 'String'}`);
  const args = (f.args || []).map((a) => `${a.name}: $${a.name}`);
  const query = `${kind} ${opName}${vars.length ? `(${vars.join(', ')})` : ''} {\n  ${f.name}${args.length ? `(${args.join(', ')})` : ''}${gqlSelection(s, gqlNamed(f.type), 1)}\n}`;
  const variables = Object.fromEntries((f.args || []).map((a) => [a.name, gqlSampleValue(ep, a)]));
  return { query, operationName: opName, variables };
}

/** Opens a built operation on the Bench, on a copy of the endpoint's newest request (its headers sign in). */
async function gqlBuildToBench(ep, s, kind, f) {
  const body = JSON.stringify(gqlBuild(ep, s, kind, f), null, 2);
  const before = R.tabs.length;
  if (ep.sample_id) await sendToBench(ep.sample_id);
  let tab = R.tabs.length > before ? R.tabs[R.tabs.length - 1] : null;
  if (!tab) {
    R.tabs.push({ name: '', method: 'POST', url: ep.url, raw: '', bodyB64: null, history: [], cur: null, picks: [] });
    R.active = R.tabs.length - 1;
    tab = R.tabs[R.active];
  }
  const head = (tab.raw || '').split('\n\n')[0].split('\n').filter((l) => l.trim() && !/^content-(length|type)\s*:/i.test(l));
  head.push('Content-Type: application/json');
  Object.assign(tab, { name: `${kind} ${f.name}`.slice(0, 60), method: 'POST', url: ep.url, raw: head.join('\n') + '\n\n' + body, bodyB64: null });
  store('plonix.bench.gql', null);
  saveBench();
  if (S.view !== 'bench') leaveTo('bench');
  else renderBench($('#main'));
  toast(f.args && f.args.length ? 'Fill in the variables, then Send. Try it as each user from the As… menu.' : 'Ready to send. Try it as each user from the As… menu.', 'ok');
}

/* ---- the access check: every operation as every user ---- */

// The access options for the open endpoint, and its last report.
function gqlAc() {
  if (!GQ.ac || GQ.ac.url !== GQ.url) GQ.ac = { url: GQ.url, lowest: null, picks: null, anon: true, owners: true, unseen: true, unseenAs: null, mutations: false, keys: [], running: false, err: null, report: undefined };
  return GQ.ac;
}

/** The saved user least likely to have rights, as the server picks it: not named like an admin, then the one who sent the fewest operations. */
function gqlLowest() {
  const ac = gqlAc();
  return (S.users || []).find((u) => u.id === ac.lowest) || null;
}

function gqlCheckOne(o) {
  const ac = gqlAc();
  ac.keys = [o.key];
  if (o.kind === 'mutation') ac.mutations = true;
  GQ.tab = 'access';
  drawGqlList();
  gqlRunAccess();
}

const gqlCount = (ep, kind, one, many) => {
  const n = ep.operations.filter((o) => o.kind === kind).length;
  return `${n} ${n === 1 ? one : many}`;
};

/** The left side of the Access tab: who to send as and what to try. */
function gqlAccessSetup(ep) {
  const ac = gqlAc();
  if (!S.users) {
    loadUsers().then(() => GQ.tab === 'access' && drawGqlList());
    return h('div', { class: 'empty', text: 'Loading users…' });
  }
  const users = S.users;
  if (ac.picks === null) ac.picks = new Set(users.map((u) => u.id));
  if (!ac.unseenAs || !users.some((u) => u.id === ac.unseenAs)) ac.unseenAs = (gqlLowest() || {}).id || '';
  const s = GQ.schemas.get(GQ.url);
  const box = h('div', { class: 'gqlac' });
  const redraw = () => drawGqlList();
  const tick = (label, note, on, set, title) =>
    h('label', { class: 'gqlopt', title: title || '' }, h('input', { type: 'checkbox', checked: on, onchange: (e) => (set(e.target.checked), redraw()) }), h('span', null, h('b', { text: label }), note ? h('span', { class: 'muted', text: note }) : null));
  const scopeLine = ac.keys.length
    ? h('div', { class: 'gqlacscope' }, h('span', { text: ac.keys.length === 1 ? 'One operation: ' : `${ac.keys.length} operations: ` }), h('b', { class: 'mono', text: ac.keys.map((k) => k.split(':').slice(1).join(':')).join(', ') }), h('button', { class: 'link', text: 'all of them', onclick: () => ((ac.keys = []), redraw()) }))
    : h('div', { class: 'gqlacscope muted', text: `Every operation seen on this endpoint: ${gqlCount(ep, 'query', 'query', 'queries')} and ${gqlCount(ep, 'mutation', 'mutation', 'mutations')}.` });
  append(box, [
    h('div', { class: 'lbl', text: 'Check' }),
    scopeLine,
    h('div', { class: 'lbl', text: 'Send as' }),
    users.length
      ? h(
          'div',
          { class: 'gqlacids' },
          users.map((u) => h('label', { class: 'acid' }, h('input', { type: 'checkbox', checked: ac.picks.has(u.id), onchange: (e) => (e.target.checked ? ac.picks.add(u.id) : ac.picks.delete(u.id)) }), h('span', { class: 'acname', text: u.name }))),
          h('label', { class: 'acid anon' }, h('input', { type: 'checkbox', checked: ac.anon, onchange: (e) => (ac.anon = e.target.checked) }), h('span', { class: 'acname', text: 'Signed out' })),
        )
      : h('div', { class: 'mnote' }, 'No saved users yet. ', h('button', { class: 'link', text: 'Save the sessions found in traffic', onclick: () => leaveTo('users') }), ' to compare people; the signed-out check works without them.'),
    h('div', { class: 'lbl', text: 'Also try' }),
    tick('Each person’s own request, as everyone else', 'An operation that takes an id is sent once per person who sent it, with their id, as every other user.', ac.owners, (v) => (ac.owners = v)),
    tick(
      'Operations nobody was seen calling',
      s && s.source !== 'traffic' ? 'Sent once, as the user below. Arguments are filled from values seen in traffic.' : 'Load the schema first to know them all.',
      ac.unseen,
      (v) => (ac.unseen = v),
    ),
    ac.unseen && users.length
      ? h(
          'label',
          { class: 'gqlopt sub' },
          h('span', { class: 'muted', text: 'as' }),
          h('select', { onchange: (e) => (ac.unseenAs = e.target.value) }, users.map((u) => h('option', { value: u.id, selected: u.id === ac.unseenAs, text: u.name + (u.id === ac.lowest ? ' · fewest rights' : '') }))),
        )
      : null,
    tick('Mutations too', 'Off: only queries are sent, so nothing is created, changed or deleted.', ac.mutations, (v) => (ac.mutations = v), 'Mutations change data. Each one is sent once per user.'),
    h(
      'div',
      { class: 'gqlacrun' },
      h('button', { class: 'btn primary', id: 'gqlacrun', text: ac.running ? 'Checking…' : 'Check access', disabled: ac.running, onclick: () => gqlRunAccess() }),
      ac.err ? h('span', { class: 'rerr', text: ac.err }) : null,
    ),
  ]);
  return box;
}

async function gqlRunAccess() {
  const ac = gqlAc();
  const ep = gqlEndpoint();
  if (!ep) return;
  if (ac.picks === null) ac.picks = new Set((S.users || []).map((u) => u.id));
  if (!ac.anon && !ac.picks.size) {
    ac.err = 'Pick at least one user, or keep Signed out.';
    return drawGqlList();
  }
  Object.assign(ac, { running: true, err: null });
  drawGqlList();
  drawGqlDetail();
  try {
    ac.report = await api('/api/graphql/access', {
      method: 'POST',
      body: { url: ep.url, keys: ac.keys, user_ids: [...ac.picks], include_anon: ac.anon, owners: ac.owners, unseen: ac.unseen, unseen_as: ac.unseenAs || null, include_mutations: ac.mutations },
    });
    starMoment('finished');
  } catch (e) {
    ac.err = e.message;
  }
  ac.running = false;
  if (GQ.tab !== 'access') return;
  drawGqlList();
  drawGqlDetail();
}

/** The right side of the Access tab: the grid. */
async function gqlAccessDetail(box, ep) {
  const ac = gqlAc();
  if (ac.report === undefined) {
    ac.report = null;
    try {
      const d = await api('/api/graphql/access?url=' + encodeURIComponent(ep.url));
      ac.report = d.report;
      ac.lowest = d.fewest_rights || null;
    } catch {
      ac.report = null;
    }
    if (GQ.tab === 'access') drawGqlList();
  }
  if (GQ.tab !== 'access') return;
  if (ac.running) return clear(box, h('div', { class: 'empty', text: 'Sending each operation as each user…' }));
  const r = ac.report;
  if (!r)
    return clear(
      box,
      h(
        'div',
        { class: 'gqlpad' },
        h('h3', { text: 'Who may run what' }),
        h('p', { class: 'muted', text: 'Each operation from your traffic is sent again as every saved user and once signed out. GraphQL answers 200 to almost everyone, so Plonix reads each answer: did it carry data, or an error?' }),
        h('p', { class: 'muted', text: 'An operation that takes an id is also sent as each person with someone else’s request, and operations nobody was seen calling are tried as the user with the fewest rights. You decide what each difference means.' }),
      ),
    );
  clear(box, gqlAccessGrid(r));
}

function gqlAccessGrid(r) {
  const look = r.rows.filter((x) => x.look).length;
  const head = h(
    'div',
    { class: 'aclead' },
    `Sent ${r.sent} request${r.sent === 1 ? '' : 's'} for ${r.rows.length} row${r.rows.length === 1 ? '' : 's'}` + (r.truncated ? ' (stopped at the limit)' : '') + '.',
    look ? h('b', { class: 'acflag', text: ` ${look} to look at.` }) : h('span', { class: 'muted', text: ' Nothing stood out.' }),
    r.skipped && r.skipped.length ? h('span', { class: 'muted', title: r.skipped.join('\n'), text: ` Left out ${r.skipped.length}.` }) : null,
  );
  const rank = (x) => (x.look ? 0 : x.public ? 2 : 1);
  const rows = [];
  for (const row of [...r.rows].sort((a, b) => rank(a) - rank(b))) {
    const byId = Object.fromEntries(row.cells.map((c) => [c.identity, c]));
    const label = h(
      'td',
      { class: 'actarget' },
      h(
        'div',
        { class: 'acreq gqlacreq' },
        gqlKindTag(row.op_kind),
        h('span', { class: 'mono acpath', text: row.name, title: row.name }),
        row.kind === 'owner' ? h('span', { class: 'gqlacwho', text: `${shortName(row.owner)}’s` + (row.detail ? ` · ${row.detail}` : ''), title: `${row.owner}’s own request` + (row.detail ? `, ${row.detail}` : '') }) : null,
        row.kind === 'unseen' ? h('span', { class: 'gqlacwho unseen', text: 'never seen', title: row.detail || '' }) : null,
      ),
    );
    const tds = [label];
    for (const id of r.identities) {
      const c = byId[id.id];
      if (!c) {
        tds.push(h('td', { class: 'accell' }, h('span', { class: 'muted', text: '·' })));
        continue;
      }
      const owner = row.kind === 'owner' && shortName(id.label) === shortName(row.owner);
      const text = c.error ? 'error' : c.data ? 'data' : c.message ? gqlShortError(c.message) : c.status == null ? '—' : c.status >= 200 && c.status < 300 ? 'no data' : String(c.status);
      tds.push(
        h(
          'td',
          { class: 'accell' },
          h(
            'button',
            {
              class: 'acbtn gqlcell' + (c.error ? ' err' : c.data ? ' ok' : ' no') + (owner ? ' own' : ''),
              title: [owner ? 'Their own request' : null, c.error || c.message || (c.data ? 'Answered with data' : 'No data'), `HTTP ${c.status ?? '—'} · ${fmtSize(c.len)}`, 'Click to open'].filter(Boolean).join('\n'),
              onclick: () => c.exchange_id && showExchange(c.exchange_id),
            },
            h('span', { text }),
          ),
        ),
      );
    }
    rows.push(h('tr', { class: row.look ? 'acnote' : '' }, tds));
    if (row.notes.length) {
      rows.push(
        h(
          'tr',
          { class: 'acnoterow' + (row.public ? ' public' : '') },
          h(
            'td',
            { colspan: String(r.identities.length + 1) },
            h(
              'div',
              { class: 'acnotes' },
              row.notes.map((n) => h('span', { class: 'acnotechip' }, h('span', { class: 'acnoteico', text: '⚑' }), h('span', { text: n }))),
              row.look ? h('button', { class: 'link gqlfind', text: 'Add to Findings', title: 'Write this up as a finding, with these requests attached. You set the severity there.', onclick: (e) => gqlFinding(row, r, e.currentTarget) }) : null,
            ),
          ),
        ),
      );
    }
  }
  const cols = h('colgroup', null, [h('col', { class: 'acreqcol' }), ...r.identities.map(() => h('col', { class: 'acidc' }))]);
  const headCells = [h('th', { class: 'actarget', text: 'Operation' }), ...r.identities.map((id) => h('th', { class: 'acidcol' + (id.anon ? ' anon' : ''), text: shortName(id.label), title: id.label }))];
  return h('div', { class: 'gqlpad gqlacgrid' }, head, h('table', { class: 'actable' }, cols, h('thead', null, h('tr', null, headCells)), h('tbody', null, rows)));
}

const shortName = (n) => (n || '').split(' (')[0];
const gqlShortError = (m) => (m.length > 22 ? m.slice(0, 21) + '…' : m);

async function gqlFinding(row, r, btn) {
  const who = (id) => shortName((r.identities.find((i) => i.id === id) || {}).label || id);
  const lines = row.cells.map((c) => `- ${who(c.identity)}: ${c.error ? 'error: ' + c.error : c.data ? 'data' : c.message || 'no data'} (HTTP ${c.status ?? '—'}, request #${c.exchange_id})`);
  const title = row.kind === 'owner' ? `GraphQL ${row.name}: answered with ${shortName(row.owner)}’s data for other users` : row.kind === 'unseen' ? `GraphQL ${row.name}: answers a user nobody was seen calling it as` : `GraphQL ${row.name}: ${row.notes[0].replace(/\.$/, '')}`;
  const body = {
    title,
    severity: 'medium',
    description: [`${row.op_kind} ${row.name} on ${r.url}` + (row.detail ? ` (${row.detail})` : ''), '', ...row.notes, '', 'Answers:', ...lines].join('\n'),
    exchange_ids: [row.target_id, ...row.cells.map((c) => c.exchange_id)].filter((v, i, a) => v && a.indexOf(v) === i),
  };
  try {
    await api('/api/findings', { method: 'POST', body });
    if (btn) (btn.textContent = 'Added to Findings'), (btn.disabled = true);
    toast('Added to Findings. Set its severity there.', 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}

/* ---- schema: load, import, forget ---- */

async function gqlLoadSchema() {
  const ep = gqlEndpoint();
  if (!ep) return;
  const btn = $('#gqlload');
  if (btn) (btn.disabled = true), (btn.textContent = 'Loading…');
  try {
    const r = await api('/api/graphql/schema/load', { method: 'POST', body: { url: ep.url, from: ep.sample_id } });
    if (r.ok) toast(`Loaded ${r.fields} fields in ${r.types} types from the server.`, 'ok');
    else toast(r.message, 'err');
  } catch (e) {
    toast(e.code === 'out_of_scope' ? `${ep.host} is not in scope. Accept it on Scope first.` : e.message, 'err');
  }
  GQ.sel = null;
  GQ.tab = 'schema';
  await loadGraphql(true);
}

function gqlImport() {
  const url = GQ.url;
  const input = h('input', { type: 'file', accept: '.graphql,.graphqls,.gql,.json,.sdl,.txt', style: { display: 'none' } });
  input.onchange = async () => {
    const file = input.files && input.files[0];
    if (!file) return;
    if (!url) return toast('Capture a request to the GraphQL endpoint first, so Plonix knows which endpoint the schema is for.', 'err');
    try {
      const r = await api('/api/graphql/schema/import', { method: 'POST', body: { url, text: await file.text() } });
      toast(`Read ${r.fields} fields in ${r.types} types from ${file.name}.`, 'ok');
      GQ.tab = 'schema';
      GQ.sel = null;
      await loadGraphql(true);
    } catch (e) {
      toast(e.message, 'err');
    }
  };
  document.body.append(input);
  input.click();
  setTimeout(() => input.remove(), 60000);
}

async function gqlForget() {
  if (!GQ.url) return;
  await api('/api/graphql/schema/forget', { method: 'POST', body: { url: GQ.url } }).catch((e) => toast(e.message, 'err'));
  GQ.sel = null;
  await loadGraphql(true);
}

/** From the Lens: the GraphQL screen, on this request's endpoint and operation. */
async function openInGraphql(ex) {
  if (!(await useTool('graphql', 'Open in GraphQL'))) return;
  GQ.url = ex.url;
  GQ.tab = 'ops';
  GQ.sel = null;
  GQ.filter = '';
  leaveTo('graphql');
  // Pick the operation this request carried, once the list is in.
  for (let i = 0; i < 40 && !(GQ.data && GQ.url === ex.url && $('#gqllist .gqlrow')); i++) await new Promise((r) => setTimeout(r, 50));
  const ep = gqlEndpoint();
  const o = ep && ep.operations.find((x) => x.ids.includes(ex.id));
  if (o) {
    GQ.sel = { op: o.key };
    drawGqlList();
    drawGqlDetail();
  }
}

/* ======================================================================
   The Bench's GraphQL editor
   A GraphQL request opens with its query and variables side by side. The
   query autocompletes from the endpoint's schema. The editor underneath
   stays the request: every change here is written into its body.
   ====================================================================== */

const GQL_BENCH_KEY = 'plonix.bench.gql';

/** The GraphQL body of a Bench tab, when it holds exactly one operation as JSON. */
function gqlBody(tab) {
  const body = parseRaw(editorText(tab)).body.trim();
  if (!body.startsWith('{')) return null;
  try {
    const v = JSON.parse(body);
    return v && typeof v.query === 'string' && /\b(query|mutation|subscription)\b|^\s*\{/.test(v.query) ? v : null;
  } catch (_) {
    return null;
  }
}
const gqlBenchOn = (tab) => toolOn('graphql') && store(GQL_BENCH_KEY) !== 'off' && !!gqlBody(tab);

function gqlView(tab, editor, main) {
  const v0 = gqlBody(tab) || {};
  const q = h('textarea', { id: 'gqlquery', class: 'gqlq mono', spellcheck: 'false', value: gqlFormat(v0.query || '') });
  const vars = h('textarea', { id: 'gqlvars', class: 'gqlv mono', spellcheck: 'false', value: v0.variables && Object.keys(v0.variables).length ? JSON.stringify(v0.variables, null, 2) : '{}' });
  const varsNote = h('span', { class: 'gqlvnote' });
  const pop = h('div', { class: 'gqlpop', hidden: true });
  const note = h('div', { class: 'tidynote' });
  const url = () => withoutMarks(tab.url).split('?')[0].split('#')[0];
  let schema = null;
  let self = false;

  const writeBack = () => {
    let variables;
    try {
      variables = JSON.parse(vars.value || '{}');
      varsNote.textContent = '';
      vars.classList.remove('bad');
    } catch (e) {
      varsNote.textContent = 'not valid JSON yet';
      vars.classList.add('bad');
      return;
    }
    const cur = gqlBody({ ...tab, raw: splitRequestLine(editor.value).rest }) || v0;
    const ops = [...q.value.matchAll(/\b(query|mutation|subscription)\s+([A-Za-z_]\w*)/g)].map((m) => m[2]);
    const next = { ...cur, query: q.value, variables };
    if (ops.length === 1) next.operationName = ops[0];
    else if (!ops.length) delete next.operationName;
    const text = editor.value;
    const cut = text.indexOf('\n\n');
    editor.value = (cut < 0 ? text : text.slice(0, cut)) + '\n\n' + JSON.stringify(next, null, 2);
    self = true;
    editor.dispatchEvent(new Event('input'));
    self = false;
  };
  const drawNote = () => {
    const src = schema ? GQL_SOURCE[schema.source] : null;
    const n = parseRaw(editor.value).headers.length;
    clear(
      note,
      h('span', { class: 'tok', text: '✓ Sends the real request' }),
      ` with its ${n} header${n === 1 ? '' : 's'}. `,
      schema && schema.schema.types.length ? h('span', { title: src.title, text: `Suggestions from the ${schema.source === 'server' ? 'server’s schema' : schema.source === 'file' ? 'schema file' : 'traffic'}. ` }) : h('span', { text: 'No schema yet for suggestions. ' }),
      toolOn('graphql') ? h('button', { class: 'link', text: 'Open in GraphQL', onclick: () => ((GQ.url = url()), (GQ.tab = 'schema'), (GQ.sel = null), leaveTo('graphql')) }) : null,
    );
  };

  q.addEventListener('input', () => (writeBack(), gqlComplete(q, pop, schema)));
  q.addEventListener('keydown', (e) => {
    if (!pop.hidden && gqlPopKey(e, q, pop, () => (writeBack(), gqlComplete(q, pop, schema)))) return;
    if (e.key === 'Tab') {
      e.preventDefault();
      q.setRangeText('  ', q.selectionStart, q.selectionEnd, 'end');
      writeBack();
    }
    if (e.key === ' ' && e.ctrlKey) {
      e.preventDefault();
      gqlComplete(q, pop, schema, true);
    }
  });
  q.addEventListener('blur', () => setTimeout(() => (pop.hidden = true), 150));
  q.addEventListener('click', () => (pop.hidden = true));
  vars.addEventListener('input', writeBack);
  vars.addEventListener('keydown', (e) => {
    if (e.key === 'Tab') {
      e.preventDefault();
      vars.setRangeText('  ', vars.selectionStart, vars.selectionEnd, 'end');
      writeBack();
    }
  });
  // An edit in Raw (or a proposal applied) shows up here when not typing in it.
  editor.addEventListener('input', () => {
    if (self || document.activeElement === q || document.activeElement === vars) return;
    const v = gqlBody({ ...tab, raw: splitRequestLine(editor.value).rest });
    if (!v) return;
    q.value = gqlFormat(v.query);
    vars.value = v.variables && Object.keys(v.variables).length ? JSON.stringify(v.variables, null, 2) : '{}';
    drawNote();
  });
  editor._tidy = () => editor.dispatchEvent(new Event('input'));

  const fmt = h('button', { class: 'link', text: 'Format', title: 'Lay the query out one field per line', onclick: () => ((q.value = gqlFormat(q.value)), writeBack()) });
  const box = h(
    'div',
    { class: 'tidywrap gqlbench' },
    h(
      'div',
      { class: 'gqlpanes' },
      h('div', { class: 'gqlpane' }, h('div', { class: 'gqlplbl' }, 'Query', h('span', { class: 'muted', text: ` · ${MOD_KEY === '⌘' ? '⌃' : 'Ctrl+'}Space suggests fields` }), fmt), q, pop),
      h('div', { class: 'gqlpane vars' }, h('div', { class: 'gqlplbl' }, 'Variables', varsNote), vars),
    ),
    note,
  );
  drawNote();
  if (toolOn('graphql'))
    gqlSchema(url())
      .then((s) => {
        schema = s;
        if (box.isConnected) drawNote();
      })
      .catch(() => {});
  return box;
}

/* ---- autocomplete ---- */

/** Where the cursor is in a query: the type whose fields fit there, or the
 * field whose arguments do, and the word being typed. */
function gqlContext(text, s) {
  const stack = [];
  let lastField = null;
  let lastOn = null;
  let argsOf = null;
  let kind = null;
  const re = /"(?:[^"\\]|\\.)*"?|#[^\n]*|\.\.\.|[A-Za-z_]\w*|\$\w*|[{}():]|\S/g;
  let m;
  let prev = '';
  while ((m = re.exec(text))) {
    const t = m[0];
    if (t[0] === '"' || t[0] === '#') continue;
    if (/^(query|mutation|subscription)$/.test(t) && !stack.length) kind = t;
    else if (t === '{') {
      let ty = null;
      if (!stack.length) ty = gqlRoot(s, kind || 'query');
      else if (lastOn) ty = lastOn;
      else if (lastField) {
        const parent = gqlType(s, stack[stack.length - 1]);
        const f = parent && parent.fields.find((x) => x.name === lastField);
        ty = f ? gqlNamed(f.type) : null;
      }
      stack.push(ty);
      lastField = lastOn = null;
    } else if (t === '}') {
      stack.pop();
      lastField = null;
    } else if (t === '(') {
      argsOf = stack.length ? { type: stack[stack.length - 1], field: lastField } : null;
    } else if (t === ')') argsOf = null;
    else if (/^[A-Za-z_]/.test(t) && !argsOf) {
      if (prev === 'on') lastOn = t;
      else if (t !== 'on' && t !== 'fragment' && prev !== ':') lastField = t;
    }
    prev = t;
  }
  const word = (text.match(/[A-Za-z_]\w*$/) || [''])[0];
  return { type: stack.length ? stack[stack.length - 1] : null, argsOf, word, top: !stack.length };
}

function gqlComplete(q, pop, s, force) {
  if (!s || !s.schema || !s.schema.types.length) return (pop.hidden = true);
  const before = q.value.slice(0, q.selectionStart);
  const ctx = gqlContext(before, s);
  if (!force && !ctx.word) return (pop.hidden = true);
  let items = [];
  if (ctx.argsOf) {
    const t = gqlType(s, ctx.argsOf.type);
    const f = t && t.fields.find((x) => x.name === ctx.argsOf.field);
    // Only where an argument name goes: after "(" or a comma or space, not after a colon.
    if (f && !/:\s*[\w$"]*$/.test(before)) items = (f.args || []).map((a) => ({ name: a.name, detail: a.type, ins: a.name + ': ' }));
  } else if (ctx.top) {
    items = ['query', 'mutation', 'subscription', 'fragment'].map((k) => ({ name: k, detail: '', ins: k + ' ' }));
  } else {
    const t = gqlType(s, ctx.type);
    if (t) items = [...(t.fields || []).map((f) => ({ name: f.name, detail: gqlSig(f).replace(/^\(/, '(').trim(), ins: f.name, sens: GQL_SENSITIVE.test(f.name) })), { name: '__typename', detail: 'String!', ins: '__typename' }];
  }
  const w = ctx.word.toLowerCase();
  items = items.filter((i) => i.name.toLowerCase().startsWith(w) && i.name !== ctx.word).concat(items.filter((i) => w && !i.name.toLowerCase().startsWith(w) && i.name.toLowerCase().includes(w)));
  if (!items.length) return (pop.hidden = true);
  pop._items = items.slice(0, 40);
  pop._at = 0;
  pop._word = ctx.word;
  gqlDrawPop(q, pop);
}

function gqlDrawPop(q, pop) {
  clear(
    pop,
    pop._items.map((it, i) =>
      h(
        'div',
        { class: 'gqlopt' + (i === pop._at ? ' on' : ''), onmousedown: (e) => (e.preventDefault(), (pop._at = i), gqlAccept(q, pop)) },
        h('span', { class: 'mono', text: it.name }),
        it.sens ? h('span', { class: 'gqmark sens', text: 'sensitive' }) : null,
        h('span', { class: 'muted mono', text: it.detail || '' }),
      ),
    ),
  );
  const c = gqlCaret(q);
  pop.style.left = Math.min(c.left, q.clientWidth - 220) + 'px';
  pop.style.top = c.top + 'px';
  pop.hidden = false;
  const on = pop.children[pop._at];
  if (on) on.scrollIntoView({ block: 'nearest' });
}

function gqlAccept(q, pop) {
  const it = pop._items[pop._at];
  if (!it) return;
  const end = q.selectionStart;
  q.setRangeText(it.ins, end - pop._word.length, end, 'end');
  pop.hidden = true;
  q.dispatchEvent(new Event('input'));
  q.focus();
}

/** Keys while the suggestions are open. True when the key was theirs. */
function gqlPopKey(e, q, pop) {
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    pop._at = (pop._at + (e.key === 'ArrowDown' ? 1 : -1) + pop._items.length) % pop._items.length;
    gqlDrawPop(q, pop);
    return true;
  }
  if (e.key === 'Enter' || e.key === 'Tab') {
    e.preventDefault();
    gqlAccept(q, pop);
    return true;
  }
  if (e.key === 'Escape') {
    e.preventDefault();
    e.stopPropagation();
    pop.hidden = true;
    return true;
  }
  return false;
}

/** The cursor's position inside a textarea, measured with a hidden copy of it. */
function gqlCaret(ta) {
  const cs = getComputedStyle(ta);
  const div = h('div', { class: 'gqlmirror' });
  for (const p of ['fontFamily', 'fontSize', 'lineHeight', 'paddingTop', 'paddingLeft', 'paddingRight', 'borderTopWidth', 'borderLeftWidth', 'letterSpacing', 'tabSize', 'whiteSpace', 'wordBreak']) div.style[p] = cs[p];
  div.style.width = ta.clientWidth + 'px';
  div.textContent = ta.value.slice(0, ta.selectionStart);
  const mark = h('span', { text: '​' });
  div.append(mark);
  ta.parentElement.append(div);
  const top = mark.offsetTop - ta.scrollTop + parseFloat(cs.lineHeight || '16') + ta.offsetTop;
  const left = mark.offsetLeft - ta.scrollLeft + ta.offsetLeft;
  div.remove();
  return { top, left };
}
