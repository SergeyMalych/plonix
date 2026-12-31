'use strict';
/* Hidden inputs: finds the query parameters, body fields, headers and
   cookies an endpoint reads although no captured request sends them.
   Opened from Traffic's right-click menu and a Lens chip. */

const HI_PLACES = { query: 'Query', body: 'Body', header: 'Headers', cookie: 'Cookies' };

/** Whether this request can be searched: the tool is on (or can be) and the host is in scope. */
function canFindHidden(ex) {
  return !!ex && decide(ex.host) === 'accepted' && ex.status != null;
}

/** Opens the Hidden inputs dialog for one captured request. */
async function findHiddenInputs(ex) {
  if (!(await useTool('hidden-inputs', 'Find hidden inputs'))) return;
  let info;
  try {
    info = await api('/api/hidden?id=' + ex.id);
  } catch (e) {
    return toast(e.message, 'err');
  }
  if (toolOn('saved-users')) await loadUsers();
  const picked = new Set(info.places.map((p) => p.place));
  const places = h(
    'div',
    { class: 'hiplaces' },
    info.places.map((p) => {
      const box = h('input', { type: 'checkbox', checked: true, onchange: () => (box.checked ? picked.add(p.place) : picked.delete(p.place), (go.disabled = !picked.size)) });
      return h('label', { class: 'hiplace' }, box, h('span', { text: HI_PLACES[p.place] || p.label }), h('small', { text: p.names + ' names' }));
    }),
  );
  const users = toolOn('saved-users') ? S.users || [] : [];
  const as = users.length
    ? h('select', { class: 'hias', title: 'Send every copy as this saved user, or with the request’s own cookies and headers' }, h('option', { value: '', text: 'As captured' }), users.map((u) => h('option', { value: u.id, text: 'As ' + (u.name || u.id) })))
    : null;
  const out = h('div', { class: 'hiout' });
  const draw = (r) => clear(out, hiReport(r));
  if (info.last) draw(info.last);
  const go = h('button', {
    class: 'btn primary',
    text: info.last ? 'Find again' : 'Find',
    onclick: async () => {
      go.disabled = true;
      go.textContent = 'Finding…';
      clear(out, h('div', { class: 'hiwait', text: 'Sending copies of the request. Each one shows in Traffic.' }));
      try {
        draw(await api('/api/hidden/run', { method: 'POST', body: { id: ex.id, places: [...picked], as_user: as && as.value ? as.value : null } }));
      } catch (e) {
        clear(out, h('div', { class: 'err', text: e.message }));
      }
      go.disabled = !picked.size;
      go.textContent = 'Find again';
    },
  });
  const head = h('div', { class: 'hihead' }, h('code', { class: 'hiurl', text: info.method + ' ' + info.url, title: info.url }), h('div', { class: 'row' }, places, as));
  modal('Hidden inputs', [head, out], [h('button', { class: 'btn', text: 'Close', onclick: closeModal }), go], true);
}

/** The result of one search: what it sent, and each input that changed the answer. */
function hiReport(r) {
  const tried = (r.tried || []).reduce((n, t) => n + t.names, 0);
  const sum = h('div', { class: 'hisum', text: `Tried ${tried} names in ${r.sent} requests${r.errors ? `, ${r.errors} without an answer` : ''}. ${r.found.length ? `${r.found.length} changed the answer.` : 'None changed the answer.'}` });
  const rows = r.found.map((f) =>
    h(
      'tr',
      null,
      h('td', null, h('span', { class: 'hitag ' + f.place, text: HI_PLACES[f.place] || f.place })),
      h('td', null, h('code', { text: f.name })),
      h('td', { class: 'hiwhy', text: f.why }),
      h(
        'td',
        { class: 'hiact' },
        h('button', { class: 'link', text: 'Bench', title: 'Open the request that showed it on the Bench', onclick: () => (closeModal(), sendToBench(f.exchange_id)) }),
        h('button', { class: 'link', text: 'Finding', title: 'Add to Findings with these requests attached', onclick: (e) => hiFinding(r, f, e.currentTarget) }),
      ),
    ),
  );
  return [
    sum,
    r.note ? h('div', { class: 'samlnote', text: r.note }) : null,
    rows.length ? h('table', { class: 'actable hitable' }, h('thead', null, h('tr', null, h('th', { text: 'Where' }), h('th', { text: 'Name' }), h('th', { text: 'What changed' }), h('th', { text: '' }))), h('tbody', null, rows)) : null,
  ];
}

async function hiFinding(r, f, btn) {
  const where = { query: 'query parameter', body: 'body field', header: 'header', cookie: 'cookie' }[f.place] || f.place;
  const body = {
    title: `Undocumented ${where} ${f.name} on ${hostOf(r.url)}`,
    severity: 'info',
    description: [`${r.url} reads the ${where} \`${f.name}\`, which no captured request sends: with it added, ${f.why}.`, '', 'Check what it changes and whether it reaches data or behaviour it should not.'].join('\n'),
    exchange_ids: [r.id, r.baseline_exchange, f.exchange_id].filter((v, i, a) => v && a.indexOf(v) === i),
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
