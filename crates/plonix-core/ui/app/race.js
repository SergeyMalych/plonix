// Plonix window: Race: Send together on the Bench, copies of a request that arrive at the same moment.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

const RACE_COUNTS = [5, 10, 20, 30];

/** The ⇉ button beside Send: picks how many copies leave together. */
function togetherButton(tab, main, collect) {
  const btn = h('button', {
    class: 'btn togetherbtn',
    id: 'togetherbtn',
    title: 'Send together: copies of this request that arrive at the same moment',
    'aria-label': 'Send together',
    onclick: () => {
      if ($('.racemenu')) return closePopover();
      closePopover();
      const menu = h(
        'div',
        { class: 'ctxmenu fbmenu racemenu', role: 'menu', 'aria-label': 'Send together' },
        h('div', { class: 'mnote', text: 'Each copy gets its own connection; the last byte of every copy leaves at once.' }),
        RACE_COUNTS.map((n) => h('button', { role: 'menuitem', class: 'fbitem', onclick: () => (closePopover(), sendTogether(tab, main, collect, n)) }, h('b', { text: `Send ${n} together` }))),
      );
      showPopover(menu, btn.getBoundingClientRect());
    },
  }, '⇉');
  return btn;
}

/** Sends `n` copies together, keeps them in the tab's history and shows how they were answered. */
async function sendTogether(tab, main, collect, n) {
  const req = collect();
  if (!req) return;
  const btn = $('#togetherbtn');
  if (btn) (btn.disabled = true), (btn.textContent = '…');
  let r;
  try {
    r = await api('/api/send/together', { method: 'POST', body: { request: req, count: n } });
  } catch (e) {
    if (btn) (btn.disabled = false), (btn.textContent = '⇉');
    return toast(e.message, 'err');
  }
  const group = 'together-' + Date.now();
  for (const it of r.items.slice().reverse()) {
    tab.history.unshift({ id: it.id, ts: Date.now(), status: it.status, ms: it.ms, len: it.len, error: it.error, together: group, req: { method: tab.method, url: tab.url, raw: tab.raw }, n: (tab.sent = (tab.sent || tab.history.length) + 1) });
  }
  tab.history = tab.history.slice(0, 100);
  tab.cur = r.items[0] && r.items[0].id;
  tab.race = { n, items: r.items };
  saveBench();
  renderBench(main);
  raceResult(tab, main, r.items);
}

/** What came back: answers grouped by status and size, so one odd answer stands out. */
function raceSummary(items) {
  const groups = new Map();
  for (const it of items) {
    const k = it.error ? 'error' : `${it.status}·${it.len}`;
    if (!groups.has(k)) groups.set(k, []);
    groups.get(k).push(it);
  }
  return [...groups.values()].sort((a, b) => b.length - a.length);
}

function raceResult(tab, main, items) {
  const groups = raceSummary(items);
  const ok = items.filter((i) => i.status >= 200 && i.status < 300).length;
  const rows = groups.map((g) =>
    h(
      'tr',
      { class: g.length === 1 && groups.length > 1 ? 'raceodd' : '' },
      h('td', null, h('span', { class: statusClass(g[0].status), text: g[0].error ? 'error' : String(g[0].status) })),
      h('td', { class: 'mono', text: g[0].error ? g[0].error : fmtSize(g[0].len) }),
      h('td', { text: '×' + g.length }),
      h('td', null, h('button', { class: 'link', text: 'Open', onclick: () => ((tab.cur = g[0].id), saveBench(), closeModal(), renderBench(main)) })),
    ),
  );
  const said = groups.length === 1 ? 'Every copy got the same answer.' : `${plural(groups.length, 'different answer')} came back.`;
  modal(
    `Sent ${items.length} together`,
    [h('p', { class: 'racesum', text: `${ok} of ${items.length} succeeded. ${said}` }), h('table', { class: 'actable racetable' }, h('thead', null, h('tr', null, h('th', { text: 'Status' }), h('th', { text: 'Size' }), h('th', { text: 'Copies' }), h('th', { text: '' }))), h('tbody', null, rows))],
    [h('button', { class: 'btn primary', text: 'Done', onclick: closeModal })],
  );
}
