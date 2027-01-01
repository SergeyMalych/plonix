// Plonix window: Smuggling: timing probes on one request, for front and back ends that read its length differently.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/** Right-click › Check request smuggling: shows the last check, and runs one. */
async function checkSmuggling(ex) {
  let last = null;
  try {
    last = (await api('/api/smuggling?id=' + ex.id)).report;
  } catch (_) {}
  const out = h('div', { class: 'smbody' });
  const run = h('button', { class: 'btn primary', id: 'smrun', text: last ? 'Run again' : 'Run check' });
  const paint = (r) => out.replaceChildren(...smReport(r));
  if (last) paint(last);
  else
    out.replaceChildren(
      h('p', { text: `Sends a plain copy of ${ex.method} ${ex.path} as a POST, then up to 16 probes whose two length headers disagree. A server pair that reads them differently is left waiting, and the wait shows. Nothing is smuggled.` }),
    );
  run.onclick = async () => {
    run.disabled = true;
    run.textContent = 'Checking…';
    out.replaceChildren(h('p', { class: 'muted', text: 'Each probe waits up to 15 s for an answer. This can take a minute or two.' }));
    try {
      paint(await api('/api/smuggling/run', { method: 'POST', body: { id: ex.id } }));
      run.textContent = 'Run again';
    } catch (e) {
      out.replaceChildren(h('p', { class: 'err', text: e.message }));
      run.textContent = 'Run check';
    }
    run.disabled = false;
  };
  modal('Request smuggling', [h('div', { class: 'mono small smurl', text: ex.host + ex.path }), out], [h('button', { class: 'btn', text: 'Close', onclick: closeModal }), run], true);
}

const smTime = (t) => (t.timed_out ? 'no answer' : t.status != null ? String(t.status) : t.error || 'error');

function smReport(r) {
  const found = [...new Set(r.probes.filter((p) => p.flagged).map((p) => p.kind))];
  const head = !r.baseline.status
    ? h('p', { class: 'smverdict', text: `The plain copy got no answer (${smTime(r.baseline)}), so no probes were sent.` })
    : found.length
      ? h('p', { class: 'smverdict bad' }, h('b', { text: `Looks like ${found.join(' and ')}.` }), ` Probes were left waiting twice, while the plain copy answered in ${r.baseline.ms} ms. Worth a careful look by hand.`)
      : h('p', { class: 'smverdict ok', text: `Nothing found. Every probe was answered or refused at once, like the plain copy (${r.baseline.ms} ms).` });
  const row = (p) =>
    h(
      'tr',
      { class: p.flagged ? 'smflag' : '' },
      h('td', { class: 'mono', text: p.kind }),
      h('td', { text: p.variant }),
      h('td', null, h('span', { class: p.first.timed_out ? 'sc sc-x' : statusClass(p.first.status), text: smTime(p.first) }), h('span', { class: 'muted', text: ` ${(p.first.ms / 1000).toFixed(1)} s` })),
      h('td', { text: p.again ? `${smTime(p.again)} ${(p.again.ms / 1000).toFixed(1)} s` : '' }),
      h('td', { text: p.flagged ? 'left waiting' : '' }),
    );
  return [
    head,
    r.probes.length
      ? h(
          'table',
          { class: 'actable smtable' },
          h('thead', null, h('tr', null, ['Probe', 'Transfer-Encoding', 'Answer', 'Again', ''].map((t) => h('th', { text: t })))),
          h('tbody', null, r.probes.map(row)),
        )
      : null,
    h('p', { class: 'muted small', text: `${r.requests} requests, each in Traffic.` + (r.probes.some((p) => p.kind === 'CL.TE' && p.first && (p.first.timed_out || [408, 504].includes(p.first.status))) ? ' TE.CL was skipped where CL.TE waited, so no stray byte reaches the next visitor.' : '') }),
  ];
}
