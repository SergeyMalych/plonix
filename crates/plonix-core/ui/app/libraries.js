// Plonix window: Libraries: the JavaScript libraries in captured scripts and the known issues of their versions.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   Libraries
   Reads the scripts already captured and names the libraries in them,
   with the version and the known issues of that version (patterns and
   issues from Retire.js). Passive: nothing is sent.
   ====================================================================== */

const LB = { data: null, sel: null };
const lbKey = (l) => l.name + '@' + l.version;
const LB_NAMES = { jquery: 'jQuery', lodash: 'Lodash', angularjs: 'AngularJS', 'moment.js': 'Moment.js', bootstrap: 'Bootstrap', handlebars: 'Handlebars', vue: 'Vue', react: 'React', dompurify: 'DOMPurify' };
const lbName = (n) => LB_NAMES[n] || n;

async function renderLibraries(main) {
  const wrap = h('div', { class: 'mapwrap gqlwrap' });
  append(wrap, [h('div', { class: 'hostlist gqllist', id: 'lblist' }), widthGrip(wrap, 'plonix.lbw', '--mapw'), h('div', { class: 'hostdetail gqldetail', id: 'lbdetail' })]);
  clear(
    main,
    h(
      'div',
      { class: 'view' },
      h(
        'div',
        { class: 'toolbar', id: 'lbbar' },
        backButton(),
        h('h2', { text: 'Libraries' }),
        h('span', { class: 'hint', text: 'JavaScript libraries in your captured scripts.' }),
        h('span', { class: 'grow' }),
        h('button', { class: 'iconbtn', text: '↻', title: 'Refresh: read the scripts again', 'aria-label': 'Refresh', onclick: () => loadLibraries() }),
      ),
      h('div', { class: 'traffic' }, wrap, h('div', { id: 'inspslot' })),
    ),
  );
  await loadLibraries();
}

async function loadLibraries() {
  try {
    LB.data = await api('/api/libraries');
  } catch (e) {
    return clear($('#lblist') || document.createElement('div'), h('div', { class: 'rerr', text: e.message }));
  }
  const ls = LB.data.libraries;
  if (!ls.some((l) => lbKey(l) === LB.sel)) LB.sel = ls.length ? lbKey(ls[0]) : null;
  drawLibList();
  drawLibDetail();
}

function drawLibList() {
  const box = $('#lblist');
  if (!box || !LB.data) return;
  const ls = LB.data.libraries;
  if (!ls.length) return clear(box, h('div', { class: 'empty', text: `None found in ${plural(LB.data.scripts, 'script')}.` }));
  clear(
    box,
    h(
      'div',
      { class: 'gqlrows' },
      ls.map((l) =>
        h(
          'div',
          { class: 'hostrow gqlrow lbrow' + (lbKey(l) === LB.sel ? ' on' : ''), onclick: () => ((LB.sel = lbKey(l)), drawLibList(), drawLibDetail()) },
          h(
            'div',
            { class: 'hn' },
            h('span', { text: lbName(l.name) }),
            h('span', { class: 'mono lbver', text: l.version }),
            h('span', { class: 'grow' }),
            l.issues.length ? h('span', { class: 'lbsev ' + l.worst, text: String(l.issues.length), title: `${plural(l.issues.length, 'known issue')}, worst ${l.worst}` }) : h('span', { class: 'lbsev none', text: '✓', title: 'No known issues in this version' }),
          ),
          h('div', { class: 'hm' }, h('span', { class: 'mono', text: l.scripts[0].host + l.scripts[0].path }), l.in_scope ? null : h('span', { class: 'techchip', text: 'out of scope' })),
        ),
      ),
    ),
  );
}

function drawLibDetail() {
  const d = $('#lbdetail');
  if (!d || !LB.data) return;
  const l = LB.data.libraries.find((x) => lbKey(x) === LB.sel);
  if (!l) {
    return clear(
      d,
      h('div', { class: 'empty gqlempty' }, h('h3', { text: 'No libraries yet' }), h('p', { text: `Browse the app through Plonix. Plonix knows ${LB.data.known} libraries and names them in the scripts it captures.` })),
    );
  }
  const head = h(
    'div',
    { class: 'gqlhead' },
    h('h3', { text: `${lbName(l.name)} ${l.version}` }),
    h('span', { class: 'count', text: `found by ${l.how} in ${plural(l.count, 'script')}` }),
    h('span', { class: 'grow' }),
    l.issues.length ? h('button', { class: 'btn sm', id: 'lbfinding', text: 'Add to Findings', onclick: (e) => libFinding(l, e.currentTarget) }) : null,
  );
  const issues = l.issues.length
    ? h(
        'div',
        { class: 'lbissues' },
        l.issues.map((i) =>
          h(
            'div',
            { class: 'lbissue' },
            h('span', { class: 'lbsev ' + i.severity, text: i.severity }),
            h(
              'div',
              { class: 'lbtext' },
              h('div', { text: i.summary || 'No summary given.' }),
              h(
                'div',
                { class: 'lbids' },
                (i.ids || []).map((id) => h('span', { class: 'mono', text: id })),
                h('span', { class: 'lbrange', text: (i.at_or_above || i.atOrAbove ? `from ${i.at_or_above || i.atOrAbove} ` : '') + (i.below ? `before ${i.below}` : '') }),
                (i.info || []).slice(0, 1).map((u) => h('a', { href: u, target: '_blank', rel: 'noreferrer', text: 'Read more' })),
              ),
            ),
          ),
        ),
      )
    : h('div', { class: 'empty', text: 'No known issues in this version.' });
  const where = h(
    'div',
    { class: 'lbwhere' },
    h('h4', { text: 'Scripts' }),
    l.scripts.map((sc) => h('button', { class: 'link mono', text: sc.host + sc.path, title: 'Open in Traffic', onclick: () => (leaveTo('traffic'), setTimeout(() => openInspector(sc.id), 150)) })),
  );
  clear(d, head, issues, where);
}

async function libFinding(l, btn) {
  const sev = { high: 'high', medium: 'medium', low: 'low' }[l.worst] || 'info';
  const lines = l.issues.map((i) => `- ${i.severity}: ${i.summary || 'no summary'}${(i.ids || []).length ? ' (' + i.ids.join(', ') + ')' : ''}`);
  const body = {
    title: `${lbName(l.name)} ${l.version} with known issues`,
    severity: sev,
    description: [`The app serves ${lbName(l.name)} ${l.version}, a version with ${plural(l.issues.length, 'known issue')}:`, '', ...lines, '', 'Check whether the app uses the affected parts, and update the library.'].join('\n'),
    exchange_ids: l.scripts.map((s) => s.id).slice(0, 10),
  };
  try {
    await api('/api/findings', { method: 'POST', body });
    btn.textContent = 'Added';
    btn.disabled = true;
    toast('Added to Findings. Check the severity there.', 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}
