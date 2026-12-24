// Plonix window: Scope: rules, suggestions and exclusions.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   Scope
   ====================================================================== */

/** Scope screen state that outlives a redraw. The screen redraws whenever new
 * traffic arrives (about once a second while browsing), so the text fields
 * are made once and put back each time: what the user is typing survives.
 * `fold` remembers which rule lists are folded; both start open. */
const SCP = { q: '', fields: null, fold: store('plonix.scopeFold') || {} };

function scopeFields() {
  if (SCP.fields) return SCP.fields;
  const f = {
    domain: h('input', { type: 'text', placeholder: 'example.com or *.example.com', spellcheck: 'false' }),
    subs: h('input', { type: 'checkbox' }),
    gname: h('input', { type: 'text', placeholder: 'Group name, e.g. Vendor widgets', spellcheck: 'false' }),
    gdomains: h('textarea', { placeholder: 'One domain per line, or comma-separated', rows: '3', spellcheck: 'false' }),
  };
  f.domain.addEventListener('keydown', (e) => e.key === 'Enter' && addScopeRule('accept'));
  return (SCP.fields = f);
}

async function addScopeRule(action) {
  const { domain, subs } = scopeFields();
  const d = domain.value.trim();
  if (!d) return domain.focus();
  if (await decideDomain(action, d, subs.checked)) {
    domain.value = '';
    renderScopeBody();
  }
}

function renderScope(main) {
  const find = h('input', {
    type: 'search',
    id: 'scopefind',
    placeholder: 'Search this page',
    value: SCP.q,
    spellcheck: 'false',
    oninput: (e) => {
      SCP.q = e.target.value;
      renderScopeBody();
    },
    onkeydown: (e) => {
      if (e.key === 'Escape' && find.value) {
        e.stopPropagation();
        find.value = SCP.q = '';
        renderScopeBody();
      }
    },
  });
  clear(
    main,
    h(
      'div',
      { class: 'view' },
      h(
        'div',
        { class: 'toolbar' },
        h('h2', { text: 'Scope' }),
        h('span', { class: 'hint', text: 'Plonix learns which domains belong to your target as you browse. You decide.' }),
        h('label', { class: 'search scfind', title: 'Find a domain, rule, note or exclusion group' }, h('span', { class: 'mg', text: '⌕' }), find),
      ),
      h('div', { class: 'pane', id: 'scopepane' }, h('div', { class: 'stack', id: 'scopebody' })),
    ),
  );
  renderScopeBody();
}

/** Scope's Find subdomains button, there while a subdomain finder is switched on. */
function findSubdomainsButton(name) {
  const b = h('button', {
    class: 'btn sm',
    text: 'Find subdomains',
    title: `Run ${name}: ask public sources for subdomains of the domains you accepted, and add them here as suggestions`,
    onclick: async () => {
      b.disabled = true;
      b.textContent = 'Looking up subdomains…';
      try {
        toast(await findSubdomains(name), 'ok');
      } catch (e) {
        toast(e.message, 'err');
      }
      b.disabled = false;
      b.textContent = 'Find subdomains';
    },
  });
  return b;
}

/** Whether any of `texts` contains the search. */
function scopeHit(...texts) {
  const q = SCP.q.trim().toLowerCase();
  return !q || texts.some((t) => String(t || '').toLowerCase().includes(q));
}

/** A section heading with a caret that folds what is under it. */
function foldHead(key, title) {
  const open = !SCP.fold[key] || !!SCP.q.trim();
  return h(
    'div',
    { class: 'sechead' },
    h(
      'button',
      {
        class: 'disclose',
        title: open ? 'Hide' : 'Show',
        onclick: () => {
          SCP.fold[key] = !SCP.fold[key];
          store('plonix.scopeFold', SCP.fold);
          renderScopeBody();
        },
      },
      h('span', { class: 'caret', text: open ? '▾' : '▸' }),
      h('h3', { text: title }),
    ),
  );
}

function ruleTable(rules) {
  return h(
    'table',
    { class: 'grid' },
    h('thead', null, h('tr', null, h('th', { text: 'Domain' }), h('th', { text: 'Note' }), h('th', { text: 'Since' }), h('th'))),
    h(
      'tbody',
      null,
      rules.map((r) =>
        h(
          'tr',
          null,
          h('td', { class: 'mono', text: (r.include_subdomains ? '*.' : '') + r.pattern }),
          h('td', { class: 'muted', text: r.note || '' }),
          h('td', { class: 'muted', text: fmtDate(r.created_at) }),
          h(
            'td',
            { style: { textAlign: 'right' } },
            h('button', {
              class: 'btn sm',
              text: 'Remove',
              onclick: async () => {
                try {
                  await api('/api/scope/remove', { method: 'POST', body: { domain: r.pattern } });
                  toast('Removed the rule for ' + r.pattern);
                  await loadScope();
                  renderScopeBody();
                } catch (e) {
                  toast(e.message, 'err');
                }
              },
            }),
          ),
        ),
      ),
    ),
  );
}

/** "12" or, while searching, "3 of 12". */
function ofCount(shown, all) {
  return SCP.q.trim() && shown !== all ? `${shown} of ${all}` : String(all);
}

function renderScopeBody() {
  const box = $('#scopebody');
  if (!box) return;
  // Keep the caret and the scroll position across the redraw.
  const pane = $('#scopepane');
  const top = pane ? pane.scrollTop : 0;
  const act = document.activeElement;
  const sel = act && box.contains(act) && act.selectionStart != null ? [act.selectionStart, act.selectionEnd] : null;
  const { domain, subs } = scopeFields();
  const searching = !!SCP.q.trim();

  const allSugg = stillPending(S.scope.suggestions);
  const sugg = allSugg.filter((s) => scopeHit(s.domain, ...(s.evidence || []).flatMap((e) => [e.summary, e.detail, EV[e.kind] || e.kind])));
  const allRules = (S.scope.rules || [])
    .filter((r) => !(r.note || '').startsWith('group:'))
    .slice()
    .sort((x, y) => x.pattern.localeCompare(y.pattern));
  const rules = allRules.filter((r) => scopeHit(r.pattern, '*.' + r.pattern, r.note, r.decision));
  const lists = [
    ['accepted', 'Allowed', 'No allowed domains yet. Accept a suggestion or add one above.'],
    ['rejected', 'Rejected', 'No rejected domains.'],
  ].map(([decision, label, empty]) => {
    const all = allRules.filter((r) => r.decision === decision);
    const shown = rules.filter((r) => r.decision === decision);
    if (searching && !shown.length) return null;
    const open = !SCP.fold[decision] || searching;
    return h(
      'div',
      { class: 'rulelist ' + decision },
      foldHead(decision, `${label} (${ofCount(shown.length, all.length)})`),
      open ? h('div', { class: 'card' }, shown.length ? ruleTable(shown) : h('div', { class: 'empty', text: empty })) : null,
    );
  });

  const ex = excludedSection();
  const nothing = searching && !rules.length && !sugg.length && !ex.hits;
  clear(
    box,
    nothing ? h('div', { class: 'card' }, h('div', { class: 'empty', text: `Nothing on this page matches “${SCP.q.trim()}”.` })) : null,
    h('div', { class: 'sechead' }, h('h3', { text: 'Add a rule' })),
    h(
      'div',
      { class: 'card' },
      h(
        'div',
        { class: 'addrule' },
        domain,
        h('label', null, subs, 'include subdomains'),
        h('button', { class: 'btn danger', text: 'Reject', onclick: () => addScopeRule('reject') }),
        h('button', { class: 'btn primary', text: 'Accept', onclick: () => addScopeRule('accept') }),
      ),
    ),
    lists,
    searching && !sugg.length
      ? null
      : [
          h(
            'div',
            { class: 'sechead' },
            h('h3', { text: `Suggested domains (${ofCount(sugg.length, allSugg.length)})` }),
            h(
              'span',
              { class: 'shacts' },
              extsThat('enumerate').map((name) => findSubdomainsButton(name)),
              allSugg.length > 1 ? [h('button', { class: 'btn sm', text: 'Accept all', title: 'Accept every suggested host on its own', onclick: () => decideAll('accept') }), h('button', { class: 'btn sm danger', text: 'Reject all', onclick: () => decideAll('reject') })] : null,
            ),
          ),
          sugg.length
            ? sugg.map((s) =>
                h(
                  'div',
                  { class: 'card sugg' },
                  h(
                    'div',
                    { class: 'top' },
                    h('span', { class: 'dom', text: s.domain }),
                    h('span', { class: 'meta', text: `${s.requests} request${s.requests === 1 ? '' : 's'} · score ${s.score}` }),
                    h(
                      'span',
                      { class: 'acts' },
                      askButton({ kind: 'host', host: suggestionBase(s.domain) }, 'Ask whether this host belongs to your target'),
                      h('button', { class: 'btn sm', text: 'Traffic', onclick: () => setQuery('host:' + s.domain) }),
                      scopeButtons(s, 'sm', renderScopeBody),
                    ),
                  ),
                  evidenceList(s.evidence),
                ),
              )
            : h('div', { class: 'card' }, h('div', { class: 'empty', text: 'Nothing to review. Suggestions appear when in-scope pages call, redirect to, link to or share a session with another domain.' })),
        ],
    searching && !ex.hits ? null : ex.el,
  );
  if (pane) pane.scrollTop = top;
  if (act && act !== document.activeElement && act.isConnected) {
    act.focus();
    if (sel) {
      try {
        act.setSelectionRange(sel[0], sel[1]);
      } catch (_) {}
    }
  }
}

/* ---- exclusions: grouped out-of-scope domains ---- */

/** Which exclusion groups are expanded on the Scope screen. */
const X = { open: {} };

const groupStateLabel = { on: 'On', partial: 'Some', off: 'Off' };

async function reloadExclusions(ex) {
  if (ex) S.exclusions = ex;
  // Group changes add or drop reject rules, so refresh the rest of the screen too.
  await loadScope();
  renderScopeBody();
}

async function toggleGroup(id, on) {
  try {
    const ex = await api('/api/scope/exclusions/group', { method: 'POST', body: { id, on } });
    toast(on ? 'Excluded the group' : 'Removed the group from exclusions', on ? 'ok' : '');
    await reloadExclusions(ex);
  } catch (e) {
    toast(e.message, 'err');
  }
}

async function toggleExcludedDomain(id, host, on) {
  try {
    const ex = await api('/api/scope/exclusions/domain', { method: 'POST', body: { id, host, on } });
    await reloadExclusions(ex);
  } catch (e) {
    toast(e.message, 'err');
  }
}

function groupCard(g) {
  // While searching, a group shows only its matching domains, unfolded,
  // unless its name or description is what matched.
  const searching = !!SCP.q.trim();
  const byName = searching && scopeHit(g.name, g.description);
  const domains = searching && !byName ? g.domains.filter((d) => scopeHit(d.host)) : g.domains;
  const open = !!X.open[g.id] || (searching && !byName);
  const count = g.domains.filter((d) => d.excluded).length;
  const header = h(
    'div',
    { class: 'top' },
    h(
      'button',
      { class: 'disclose', title: open ? 'Hide domains' : 'Show domains', onclick: () => ((X.open[g.id] = !X.open[g.id]), renderScopeBody()) },
      h('span', { class: 'caret', text: open ? '▾' : '▸' }),
      h('span', { class: 'dom', text: g.name }),
    ),
    h('span', { class: 'meta', text: `${count}/${g.domains.length} excluded${g.builtin ? '' : ' · custom'}${searching && !byName ? ` · ${domains.length} match${domains.length === 1 ? '' : 'es'}` : ''}` }),
    h(
      'span',
      { class: 'acts' },
      h('span', { class: 'tag ' + (g.state === 'off' ? 'out' : g.state === 'on' ? 'rej' : ''), text: groupStateLabel[g.state] }),
      h('button', { class: 'btn sm', text: g.state === 'on' ? 'Turn off' : 'Exclude all', onclick: () => toggleGroup(g.id, g.state !== 'on') }),
      g.builtin ? null : h('button', { class: 'btn sm danger', text: 'Delete', title: 'Delete this custom group', onclick: () => removeCustomGroup(g) }),
    ),
  );
  const desc = g.description ? h('div', { class: 'gdesc muted', text: g.description }) : null;
  const list = open
    ? h(
        'div',
        { class: 'domlist' },
        domains.map((d) =>
          h(
            'label',
            { class: 'domrow' },
            h('input', { type: 'checkbox', checked: d.excluded, onchange: (e) => toggleExcludedDomain(g.id, d.host, e.target.checked) }),
            h('span', { class: 'mono', text: d.host }),
          ),
        ),
      )
    : null;
  return h('div', { class: 'card group' }, header, desc, list);
}

function newGroupForm() {
  const { gname: name, gdomains: domains } = scopeFields();
  const create = async () => {
    const list = domains.value
      .split(/[\s,]+/)
      .map((d) => d.trim())
      .filter(Boolean);
    if (!name.value.trim()) return name.focus();
    if (!list.length) return domains.focus();
    try {
      const res = await api('/api/scope/exclusions/custom', { method: 'POST', body: { id: '', name: name.value.trim(), domains: list } });
      name.value = '';
      domains.value = '';
      toast('Created the group. Turn it on to exclude its domains.', 'ok');
      await reloadExclusions(res.exclusions);
    } catch (e) {
      toast(e.message, 'err');
    }
  };
  return h(
    'div',
    { class: 'card newgroup' },
    h('div', { class: 'caph', text: 'New group' }),
    name,
    domains,
    h('div', { class: 'row end' }, h('button', { class: 'btn primary', text: 'Create group', onclick: create })),
  );
}

function removeCustomGroup(g) {
  modal(
    'Delete group',
    h('p', null, 'Delete the custom group ', h('b', { text: g.name }), ' and remove any exclusions it added? This cannot be undone.'),
    [
      h('button', { class: 'btn', text: 'Cancel', onclick: closeModal }),
      h('button', {
        class: 'btn danger',
        text: 'Delete group',
        onclick: async () => {
          closeModal();
          try {
            const ex = await api('/api/scope/exclusions/custom', { method: 'DELETE', body: { id: g.id } });
            toast('Deleted the group');
            await reloadExclusions(ex);
          } catch (e) {
            toast(e.message, 'err');
          }
        },
      }),
    ],
  );
}

/** The Excluded domains section, and whether the search found anything in it. */
function excludedSection() {
  const all = (S.exclusions && S.exclusions.groups) || [];
  const groups = SCP.q.trim() ? all.filter((g) => scopeHit(g.name, g.description, ...g.domains.map((d) => d.host))) : all;
  const total = all.reduce((n, g) => n + g.domains.filter((d) => d.excluded).length, 0);
  const el = h(
    'div',
    { class: 'excluded' },
    h(
      'div',
      { class: 'sechead' },
      h('h3', { text: `Excluded domains (${total})` }),
      h('span', { class: 'hint', text: 'Hosts you never want captured as targets. They are never suggested and never sent to.' }),
    ),
    all.length ? groups.map(groupCard) : h('div', { class: 'card' }, h('div', { class: 'empty', text: 'No exclusion groups.' })),
    SCP.q.trim() ? null : newGroupForm(),
  );
  return { el, hits: groups.length > 0 };
}

/** First run: keep common third parties (analytics, ads, CDNs…) out of scope,
 * once per project, without asking a question a newcomer can't answer yet.
 * The demo is already curated, so it is only marked as asked. A toast says
 * what happened and where to change it. */
async function maybeAskExclusions() {
  if (!S.exclusions || S.exclusions.asked || S.askedExclusionsThisSession) return;
  const groups = S.exclusions.groups || [];
  if (!groups.length) return;
  S.askedExclusionsThisSession = true;
  try {
    const st = S.status || (await api('/api/status'));
    const demo = !!(st && st.demo);
    if (!demo) for (const g of groups) if (g.state !== 'on') await api('/api/scope/exclusions/group', { method: 'POST', body: { id: g.id, on: true } });
    await api('/api/scope/exclusions/asked', { method: 'POST' });
    await loadScope();
    if (S.view === 'scope') renderScopeBody();
    if (!demo) toast('Analytics, ads, CDNs and other common third parties are kept out of scope. Change this on the Scope screen.', 'ok');
  } catch (e) {
    toast(e.message, 'err');
  }
}
