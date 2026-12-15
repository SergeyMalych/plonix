// Plonix window: your own payload lists. Upload a wordlist, save a list you
// typed, make one with Claude, and manage them (on the Bench and in Settings).
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ---------- your lists ---------- */

const MAX_LIST_VALUES = 50000;
const MAX_LIST_FILE = 25 * 1024 * 1024;

/** Reloads the list catalog after a list was saved, renamed or deleted. */
async function reloadLists() {
  LIST_CATALOG = null;
  return loadLists();
}

/** Asks for a wordlist file. Resolves to the file, or null when cancelled. */
function chooseListFile() {
  return new Promise((resolve) => {
    const input = h('input', { type: 'file', accept: '.txt,.lst,.list,.dic,.csv,text/plain', style: 'display:none' });
    input.addEventListener('change', () => (resolve(input.files[0] || null), input.remove()));
    input.addEventListener('cancel', () => (resolve(null), input.remove()));
    document.body.append(input);
    input.click();
  });
}

/** The values in a wordlist file: one per line, empty lines and lines with
 * control characters left out, and at most MAX_LIST_VALUES. */
async function readListFile(file) {
  if (file.size > MAX_LIST_FILE) throw new Error(`${file.name} is ${Math.round(file.size / 1048576)} MB. A list file can be up to 25 MB.`);
  const text = await file.text();
  // eslint-disable-next-line no-control-regex
  const bad = /[\u0000-\u0008\u000b-\u001f\u007f]/;
  let skipped = 0;
  const all = [];
  for (const line of text.split('\n')) {
    const v = line.endsWith('\r') ? line.slice(0, -1) : line;
    if (v === '') continue;
    if (bad.test(v) || v.length > 8192) {
      skipped++;
      continue;
    }
    all.push(v);
  }
  if (!all.length) throw new Error(`${file.name} has no values. A list file holds one value per line.`);
  const title = (file.name.replace(/\.[A-Za-z0-9]{1,5}$/, '').replace(/[\u0000-\u001f]/g, '').trim() || 'Uploaded list').slice(0, 80);
  return { title, values: all.slice(0, MAX_LIST_VALUES), total: all.length, skipped };
}

/** Saves a list of your own. Returns {id, count}. */
async function saveMyList(title, values, source) {
  const r = await api('/api/run/lists', { method: 'POST', body: { title, values, source } });
  await reloadLists();
  return r;
}

/** Reads a dropped or chosen file and saves it as a list of your own, with
 * a toast that says what happened. Returns the saved list's id, or null. */
async function uploadListFile(file) {
  try {
    const f = await readListFile(file);
    const r = await saveMyList(f.title, f.values, 'file');
    const notes = [];
    if (f.total > MAX_LIST_VALUES) notes.push(`kept the first ${MAX_LIST_VALUES.toLocaleString()} of ${f.total.toLocaleString()}, the most a list holds`);
    if (f.skipped) notes.push(`left out ${f.skipped} line${f.skipped === 1 ? '' : 's'} with control characters`);
    toast(`Saved “${f.title}” to your lists · ${r.count.toLocaleString()} values` + (notes.length ? ` (${notes.join('; ')})` : ''));
    return r.id;
  } catch (e) {
    toast(e.message, 'err');
    return null;
  }
}

/** An inline "name it" form: a text box with Save and Cancel. */
function listNameForm(initial, saveText, onSave, onCancel) {
  const input = h('input', { type: 'text', class: 'listname', value: initial, placeholder: 'Name the list', maxlength: 80, spellcheck: false });
  const go = async () => {
    const name = input.value.trim();
    if (!name) return input.focus();
    btn.disabled = true;
    try {
      await onSave(name);
    } catch (e) {
      toast(e.message, 'err');
      btn.disabled = false;
    }
  };
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') (e.preventDefault(), go());
    if (e.key === 'Escape') (e.preventDefault(), onCancel());
  });
  const btn = h('button', { class: 'btn sm primary', text: saveText, onclick: go });
  const form = h('span', { class: 'listform' }, input, btn, h('button', { class: 'btn sm', text: 'Cancel', onclick: onCancel }));
  setTimeout(() => (input.focus(), input.select()), 0);
  return form;
}

/** Renames or deletes one of your lists. */
async function renameMyList(id, title) {
  await api('/api/run/lists/' + encodeURIComponent(id), { method: 'PUT', body: { title } });
  await reloadLists();
}

async function deleteMyList(id) {
  await api('/api/run/lists/' + encodeURIComponent(id), { method: 'DELETE' });
  await reloadLists();
}

/** Downloads a list as a .txt file, one value per line. */
async function downloadList(id, title) {
  try {
    const v = await api('/api/run/lists/' + encodeURIComponent(id));
    const a = h('a', { href: URL.createObjectURL(new Blob([v.values.join('\n') + '\n'], { type: 'text/plain' })), download: (title || id).replace(/[\\/:*?"<>|]+/g, '-') + '.txt' });
    document.body.append(a);
    a.click();
    setTimeout(() => (URL.revokeObjectURL(a.href), a.remove()), 1000);
  } catch (e) {
    toast(e.message, 'err');
  }
}

/** The "From a list" dropdown, grouped: yours, built in, from the Market. */
function listSelect(cfg, onpick) {
  const cat = LIST_CATALOG || [];
  const opt = (l) => h('option', { value: l.id, text: `${l.title} (${l.count.toLocaleString()})`, selected: l.id === cfg.id });
  const group = (label, items) => (items.length ? h('optgroup', { label }, items.map(opt)) : null);
  return h(
    'select',
    { class: 'listsel', onchange: (e) => onpick(e.target.value) },
    group('Your lists', cat.filter((l) => l.mine)),
    group('Built in', cat.filter((l) => l.builtin)),
    group('From the Market', cat.filter((l) => !l.mine && !l.builtin)),
  );
}

/** What can be done with a list: rename (your own), download, and delete
 * (your own) or remove (built-in and Market lists, which Settings › Payload
 * lists can restore). `changed` runs after a rename or removal. */
function listActions(l, changed, long) {
  const slot = h('span', { class: 'listtools' });
  const what = l.mine ? 'Delete' : 'Remove';
  const ask = l.mine
    ? long ? `Delete “${l.title}” from your lists?` : 'Delete it?'
    : long ? `Remove “${l.title}”? You can restore it in Settings › Payload lists.` : 'Remove it? You can restore it below.';
  const idle = () =>
    clear(
      slot,
      l.mine ? h('button', { class: 'linkbtn', text: 'Rename', onclick: () => clear(slot, listNameForm(l.title, 'Rename', async (name) => (await renameMyList(l.id, name), changed()), idle)) }) : null,
      h('button', { class: 'linkbtn', text: 'Download', onclick: () => downloadList(l.id, l.title) }),
      h('button', {
        class: 'linkbtn danger',
        text: what,
        title: l.mine ? 'Delete this list' : 'Take this list out of the picker; you can restore it',
        onclick: () =>
          clear(
            slot,
            h('span', { class: 'muted', text: ask }),
            h('button', {
              class: 'btn sm danger',
              text: what,
              onclick: async () => {
                try {
                  await deleteMyList(l.id);
                  if (!l.mine) toast(`Removed “${l.title}”. Restore it in Settings › Payload lists.`);
                  changed(true);
                } catch (e) {
                  toast(e.message, 'err');
                }
              },
            }),
            h('button', { class: 'btn sm', text: 'Cancel', onclick: idle }),
          ),
      }),
    );
  idle();
  return slot;
}

/** The actions for the list picked on a position. */
function myListTools(cfg, redraw) {
  const l = (LIST_CATALOG || []).find((x) => x.id === cfg.id);
  if (!l) return null;
  return listActions(
    l,
    (gone) => {
      if (gone) {
        cfg.id = (LIST_CATALOG[0] || {}).id;
        saveBench();
      }
      redraw();
    },
    true,
  );
}

/** Brings back removed built-in or Market lists: one, or all with no id. */
async function restoreLists(id) {
  const r = await api('/api/run/lists/restore', { method: 'POST', body: id ? { id } : {} });
  await reloadLists();
  return r.restored;
}

/** "Save as a list" for values that are not saved yet (typed or from Claude).
 * Once saved, the position uses the saved list. */
function saveValuesButton(cfg, source, dflt, redraw) {
  const slot = h('span', { class: 'listtools' });
  const idle = () =>
    clear(
      slot,
      h('button', {
        class: 'linkbtn',
        text: 'Save as a list',
        title: 'Keep these values under a name, for every project',
        onclick: () =>
          clear(
            slot,
            listNameForm(dflt, 'Save', async (name) => {
              const values = (cfg.values || []).filter((v) => v !== '');
              const r = await saveMyList(name, values, source);
              toast(`Saved “${name}” to your lists · ${r.count.toLocaleString()} values`);
              for (const k of Object.keys(cfg)) delete cfg[k];
              Object.assign(cfg, { kind: 'builtin', id: r.id });
              saveBench();
              redraw();
            }, idle),
          ),
      }),
    );
  idle();
  return slot;
}

/** Lets a run card take a wordlist dropped on it. */
function listDropTarget(el, onfile) {
  let depth = 0;
  const has = (e) => [...((e.dataTransfer && e.dataTransfer.types) || [])].includes('Files');
  el.addEventListener('dragenter', (e) => {
    if (!has(e)) return;
    e.preventDefault();
    depth++;
    el.classList.add('dropping');
  });
  el.addEventListener('dragover', (e) => {
    if (!has(e)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
  });
  el.addEventListener('dragleave', () => {
    if (--depth <= 0) (depth = 0), el.classList.remove('dropping');
  });
  el.addEventListener('drop', (e) => {
    if (!has(e)) return;
    e.preventDefault();
    depth = 0;
    el.classList.remove('dropping');
    const f = e.dataTransfer.files[0];
    if (f) onfile(f);
  });
  return el;
}

/** Uploads a file for a position and points the position at the saved list. */
async function useUploadedList(file, cfg, redraw) {
  const id = await uploadListFile(file);
  if (!id) return;
  for (const k of Object.keys(cfg)) delete cfg[k];
  Object.assign(cfg, { kind: 'builtin', id });
  saveBench();
  redraw();
}

/* ---------- make a list with Claude ---------- */

// One live Claude request per list config, kept off the config so it is never
// saved with the project.
const LIST_ASKS = new WeakMap();

/** Ideas to start from, fitted to what the position holds. */
function listIdeas(pos) {
  const ctx = (pos.ctx || '').toLowerCase();
  const v = pos.value || '';
  const out = [];
  if (/^-?\d+$/.test(v)) out.push('IDs that may belong to other accounts', 'Number formats the server may read as this ID');
  if (pos.where === 'url-path') out.push('Paths this app might also have', 'Admin and debug pages');
  if (/user|name|login|email|account/.test(ctx) || /@/.test(v)) out.push('Usernames and emails for this app');
  if (/^[0-9a-f-]{32,36}$/i.test(v)) out.push('UUID formats to try');
  if (pos.where === 'url-query' || pos.where === 'body') out.push('Unusual inputs for this field');
  out.push('Parameter names this app might accept');
  return [...new Set(out)].slice(0, 3);
}

/** The "Make with Claude" panel: describe the list, Claude writes it, you
 * check and edit it, then run it or save it. */
function claudeListPanel(tab, pos, cfg, redraw) {
  const ask = LIST_ASKS.get(cfg);
  const describe = h('textarea', {
    class: 'listask',
    rows: 2,
    placeholder: 'What should the list hold? e.g. API paths a Rails shop might have',
    value: cfg.ask || '',
    oninput: () => ((cfg.ask = describe.value), saveBench()),
    onkeydown: (e) => {
      if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) (e.preventDefault(), start());
    },
  });
  const count = h(
    'select',
    { class: 'listcount', onchange: () => ((cfg.count = Number(count.value)), saveBench()) },
    [25, 50, 100, 200, 500].map((n) => h('option', { value: n, text: `about ${n}`, selected: n === (cfg.count || 50) })),
  );
  const ideas = h(
    'div',
    { class: 'listideas' },
    listIdeas(pos).map((t) => h('button', { class: 'ideachip', text: t, onclick: () => ((describe.value = cfg.ask = t), saveBench(), describe.focus()) })),
  );
  const status = h('div', { class: 'askstatus' });
  const busy = !!(ask && ask.running);
  const go = h('button', { class: 'btn sm primary', text: cfg.values && cfg.values.length ? 'Make again' : 'Make list', disabled: busy, onclick: () => start() });
  const stop = busy ? h('button', { class: 'btn sm', text: 'Stop', onclick: () => stopListAsk(cfg, redraw) }) : null;
  if (ask) ask.status = status;
  if (ask && ask.running) status.textContent = ask.line || 'Starting Claude Code…';
  else if (ask && ask.error) (status.className = 'askstatus err'), (status.textContent = ask.error);

  const start = () => {
    if (!describe.value.trim()) return describe.focus();
    cfg.ask = describe.value;
    saveBench();
    startListAsk(tab, pos, cfg, redraw);
  };

  const result = [];
  if (cfg.values && cfg.values.length && !busy) {
    const ta = h('textarea', { class: 'listvals', value: cfg.values.join('\n'), oninput: () => ((cfg.values = ta.value.split('\n')), saveBench(), redrawCount()) });
    const countEl = h('span', { class: 'muted' });
    const redrawCount = () => (countEl.textContent = 'Made by Claude. Check the values and edit them as you like.');
    redrawCount();
    result.push(h('div', { class: 'listresult' }, h('div', { class: 'pickrow' }, countEl, saveValuesButton(cfg, 'claude', (cfg.ask || 'Claude list').slice(0, 60), redraw)), ta));
  }
  return h('div', { class: 'claudelist' }, describe, ideas, h('div', { class: 'pickrow' }, h('span', { class: 'muted', text: 'Values' }), count, go, stop, status), ...result);
}

async function startListAsk(tab, pos, cfg, redraw) {
  const job = { running: true, line: 'Starting Claude Code…', status: null, run: null, stopped: false };
  LIST_ASKS.set(cfg, job);
  redraw();
  const say = (t) => {
    job.line = t;
    if (job.status && job.status.isConnected) job.status.textContent = t;
  };
  try {
    const { id } = await api('/api/run/lists/ask', {
      method: 'POST',
      body: { describe: cfg.ask, count: cfg.count || 50, method: tab.method || 'GET', url: withoutMarks(tab.url), position: `${pos.label} ${whereLabel(pos.where)}`.trim(), value: pos.value || '' },
    });
    job.run = id;
    for (;;) {
      await new Promise((r) => setTimeout(r, 700));
      if (job.stopped) return;
      const snap = await api(`/api/run/lists/ask/${id}?count=${cfg.count || 50}`);
      if (snap.status === 'running') {
        const p = snap.progress || {};
        say(`Claude is ${String(p.step || 'working').toLowerCase()}… ${claudeStats(p)}`);
        continue;
      }
      if (snap.error) throw new Error(snap.error);
      if (!snap.values || !snap.values.length) throw new Error('Claude did not write a list this time. Try describing it a little differently.');
      cfg.kind = 'claude';
      cfg.values = snap.values;
      saveBench();
      LIST_ASKS.delete(cfg);
      redraw();
      return;
    }
  } catch (e) {
    if (job.stopped) return;
    job.running = false;
    job.error = e.code === 'no_cli' || e.code === 'agents_disabled' ? e.message : 'Could not make the list: ' + e.message;
    redraw();
  }
}

function stopListAsk(cfg, redraw) {
  const job = LIST_ASKS.get(cfg);
  if (!job) return;
  job.stopped = true;
  if (job.run) api(`/api/agents/run/${job.run}`, { method: 'DELETE' }).catch(() => {});
  LIST_ASKS.delete(cfg);
  redraw();
}

/* ---------- Settings › Payload lists ---------- */

function listsSection() {
  return {
    id: 'lists',
    title: 'Payload lists',
    level: 'global',
    description: 'The lists the Bench runs through marked positions. Your own lists are kept on this computer and every project can use them. Upload one here, or save one from the Bench.',
    applies: 'now',
    instant: true,
    keywords: ['wordlist', 'wordlists', 'fuzz', 'dictionary', 'upload', 'claude'],
    fields: [],
    values: {},
  };
}

function listsPanel() {
  const panel = h('div', { class: 'spanel lists' }, h('p', { text: 'Loading…' }));
  const load = async () => {
    let cat, packs, hidden;
    try {
      const v = await api('/api/run/lists');
      cat = v.lists || [];
      hidden = v.hidden || [];
      packs = (v.packs || []).filter((p) => !p.builtin);
      LIST_CATALOG = cat;
    } catch (e) {
      return clear(panel, h('p', { text: e.message }));
    }
    const mine = cat.filter((l) => l.mine);
    const row = (l) =>
      h(
        'div',
        { class: 'rrule listrow' },
        h('span', { class: 'ltitle', text: l.title }),
        h('span', { class: 'muted', text: `${l.count.toLocaleString()} values` }),
        h('span', { class: 'lsample mono', text: (l.sample || []).slice(0, 4).join('  ·  ') }),
        listActions(l, load),
      );
    const hiddenRow = (l) =>
      h(
        'div',
        { class: 'rrule listrow' },
        h('span', { class: 'ltitle', text: l.title }),
        h('span', { class: 'muted', text: `${l.count.toLocaleString()} values · ${l.builtin ? 'built in' : l.pack}` }),
        h('span', { class: 'lsample' }),
        h('span', { class: 'listtools' }, h('button', { class: 'linkbtn', text: 'Restore', onclick: async () => (await restoreLists(l.id).catch((e) => toast(e.message, 'err')), load()) })),
      );
    const upload = h('button', {
      class: 'btn sm',
      text: 'Upload a list…',
      onclick: async () => {
        const f = await chooseListFile();
        if (f && (await uploadListFile(f))) load();
      },
    });
    const packRow = (p) =>
      h(
        'div',
        { class: 'rrule listrow' },
        h('span', { class: 'ltitle', text: p.name }),
        h('span', { class: 'muted', text: `${p.lists} list${p.lists === 1 ? '' : 's'} · ${p.version}` }),
        h('span', { class: 'lsample', text: p.description }),
        h(
          'span',
          { class: 'listtools' },
          h('button', {
            class: 'linkbtn danger',
            text: 'Remove',
            onclick: async () => {
              try {
                await api('/api/market/remove', { method: 'POST', body: { name: p.name } });
                toast(`Removed ${p.name}`);
                LIST_CATALOG = null;
                load();
              } catch (e) {
                toast(e.message, 'err');
              }
            },
          }),
        ),
      );
    const builtin = cat.filter((l) => l.builtin);
    const market = cat.filter((l) => !l.mine && !l.builtin);
    clear(
      panel,
      h('h4', { text: 'Your lists' }),
      mine.length ? mine.map(row) : h('p', { class: 'muted', text: 'None yet. Upload a wordlist (one value per line), or on the Bench save a list you typed or made with Claude.' }),
      h('div', { class: 'row' }, upload, h('span', { class: 'muted', text: 'A .txt file, one value per line, up to 50,000 values.' })),
      h('h4', { class: 'gap', text: 'Built in' }),
      builtin.length ? builtin.map(row) : h('p', { class: 'muted', text: 'All removed. Restore them below.' }),
      h('h4', { class: 'gap', text: 'From the Market' }),
      packs.length ? packs.map(packRow) : h('p', { class: 'muted', text: 'No list packs installed. Find more lists in the Market.' }),
      market.map(row),
      hidden.length
        ? [
            h('h4', { class: 'gap', text: 'Removed' }),
            hidden.map(hiddenRow),
            h('div', { class: 'row' }, h('button', { class: 'btn sm', text: 'Restore all', onclick: async () => (await restoreLists().catch((e) => toast(e.message, 'err')), load()) })),
          ]
        : null,
    );
  };
  load();
  return panel;
}
