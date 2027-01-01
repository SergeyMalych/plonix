/* Plonix settings forms, shared by the project window and the Start screen.
 *
 * Every settings section describes its own fields (see settings.rs), so this
 * file draws any section, including ones added later, without changes:
 *
 *   PlonixSettings.render(container, data, {
 *     save: async (section, values) => result,   // throws {problems} on bad values
 *     extra: (section, box) => {},               // optional: add panels under a section
 *     select: 'proxy',                           // optional: section to show first
 *   });
 *
 * A search box above the sections finds settings by their label, help,
 * group, section and common other words for them (SYNONYMS below).
 */
'use strict';

(function () {
  const LEVEL = { project: 'This project', global: 'All projects' };
  const APPLIES = { now: 'Saved. Changes apply right away.', next_open: 'Saved. Changes apply the next time the project opens.' };

  /** Equal values, whatever order the keys come in. */
  function same(a, b) {
    const norm = (o) => JSON.stringify(Object.keys(o || {}).sort().map((k) => [k, o[k]]));
    return norm(a) === norm(b);
  }

  /** One input for one field. Returns {el, get(), set(v), error(msg)}. */
  function control(field, value, onChange, sectionId) {
    const id = 'f-' + sectionId + '-' + field.key;
    let input;
    let get;
    let set;
    switch (field.type) {
      case 'toggle': {
        input = h('input', { type: 'checkbox', id, class: 'switch', onchange: onChange });
        get = () => input.checked;
        set = (v) => (input.checked = !!v);
        break;
      }
      case 'number': {
        input = h('input', { type: 'number', id, min: field.min, max: field.max, step: 1, oninput: onChange });
        get = () => (input.value.trim() === '' ? input.value : Number(input.value));
        set = (v) => (input.value = v);
        break;
      }
      case 'choice': {
        if (field.options.length <= 3) {
          const btns = field.options.map((o) =>
            h('button', { type: 'button', class: 'segbtn', 'data-v': o.value, text: o.label, onclick: () => { set(o.value); onChange(); } }),
          );
          input = h('div', { class: 'seg-ctl', role: 'radiogroup', id }, btns);
          let cur = value;
          get = () => cur;
          set = (v) => {
            cur = v;
            btns.forEach((b) => b.classList.toggle('on', b.dataset.v === v));
          };
        } else {
          input = h('select', { id, onchange: onChange }, field.options.map((o) => h('option', { value: o.value, text: o.label })));
          get = () => input.value;
          set = (v) => (input.value = v);
        }
        break;
      }
      case 'list': {
        input = h('textarea', { id, rows: 3, spellcheck: 'false', placeholder: field.placeholder || '', oninput: onChange });
        get = () => input.value.split('\n').map((s) => s.trim()).filter(Boolean);
        set = (v) => (input.value = (v || []).join('\n'));
        break;
      }
      case 'secret': {
        input = h('input', { type: 'password', id, autocomplete: 'off', spellcheck: 'false', oninput: onChange });
        get = () => input.value;
        set = (v) => (input.value = v || '');
        break;
      }
      default: {
        input = h('input', { type: 'text', id, autocomplete: 'off', spellcheck: 'false', placeholder: field.placeholder || '', oninput: onChange });
        get = () => input.value;
        set = (v) => (input.value = v == null ? '' : v);
      }
    }
    set(value);
    const err = h('div', { class: 'ferr' });
    const label = h('label', { for: id, class: 'flabel', text: field.label });
    const help = field.help ? h('div', { class: 'fhelp', text: field.help }) : null;
    const unit = field.unit ? h('span', { class: 'funit', text: field.unit }) : null;
    const row =
      field.type === 'toggle'
        ? h('div', { class: 'frow ftoggle', 'data-key': field.key }, h('div', { class: 'fmain' }, input, label), help, err)
        : h('div', { class: 'frow', 'data-key': field.key }, label, h('div', { class: 'finput' }, input, unit), help, err);
    return {
      el: row,
      get,
      set,
      error(msg) {
        err.textContent = msg || '';
        row.classList.toggle('bad', !!msg);
      },
    };
  }

  function form(section, opts) {
    const controls = {};
    let saved = { ...section.values };
    const status = h('span', { class: 'fstatus' });
    const saveBtn = h('button', { class: 'btn primary', text: 'Save', disabled: true });
    const revertBtn = h('button', { class: 'btn', text: 'Revert', disabled: true });
    const values = () => Object.fromEntries(Object.entries(controls).map(([k, c]) => [k, c.get()]));
    const dirty = () => !same(values(), saved);
    const changed = () => {
      // Sections marked instant (Appearance) save on every click: no Save button to find.
      if (section.instant) return dirty() && save();
      const d = dirty();
      saveBtn.disabled = !d;
      revertBtn.disabled = !d;
      if (d) status.textContent = '';
    };
    const body = h('div', { class: 'sfields' });
    let group = null;
    for (const f of section.fields) {
      f.group = f.group || '';
      if (f.group !== (group || '')) {
        group = f.group || '';
        if (group) body.append(h('div', { class: 'sgroup', 'data-group': group, text: group }));
      }
      if (f.type === 'custom') {
        // Draws itself and applies right away, outside Save and Revert.
        body.append(h('div', { class: 'frow', 'data-key': f.key }, h('span', { class: 'flabel', text: f.label }), h('div', { class: 'finput' }, f.render()), f.help ? h('div', { class: 'fhelp', text: f.help }) : null));
        continue;
      }
      const c = control(f, section.values[f.key], f.confirm ? () => confirmed(f, c) : changed, section.id);
      controls[f.key] = c;
      body.append(c.el);
    }
    /* A toggle with a confirm text asks before it turns on, right in its
       row, and a confirmed change (or turning it off) saves at once. */
    function confirmed(f, c) {
      const row = c.el;
      const old = row.querySelector('.fconfirm');
      if (old) old.remove();
      if (!c.get()) {
        row.classList.remove('asking');
        return save();
      }
      c.set(false);
      row.classList.add('asking');
      const done = (yes) => {
        box.remove();
        row.classList.remove('asking');
        if (!yes) return row.querySelector('input').focus();
        c.set(true);
        save();
      };
      const box = h(
        'div',
        { class: 'fconfirm', role: 'alertdialog', 'aria-label': f.label },
        h('p', { text: f.confirm }),
        h('div', { class: 'fconfirmbtns' }, h('button', { type: 'button', class: 'btn sm', text: 'Cancel', onclick: () => done(false) }), h('button', { type: 'button', class: 'btn sm primary', text: 'Turn on', onclick: () => done(true) })),
      );
      row.append(box);
      box.querySelector('.primary').focus();
    }
    revertBtn.addEventListener('click', () => {
      for (const [k, c] of Object.entries(controls)) {
        c.set(saved[k]);
        c.error('');
      }
      changed();
    });
    let busy = false;
    const save = async () => {
      if (busy) return;
      busy = true;
      saveBtn.disabled = true;
      Object.values(controls).forEach((c) => c.error(''));
      status.className = 'fstatus';
      status.textContent = 'Saving…';
      try {
        const sent = values();
        const r = await opts.save(section.id, sent);
        saved = { ...(r && r.values ? r.values : sent) };
        if (!section.instant) for (const [k, c] of Object.entries(controls)) c.set(saved[k]);
        section.values = saved;
        status.className = 'fstatus ok';
        status.textContent = (r && r.message) || APPLIES[(r && r.applies) || section.applies] || 'Saved.';
      } catch (e) {
        status.className = 'fstatus bad';
        const problems = (e && e.problems) || [];
        problems.forEach((p) => controls[p.field] && controls[p.field].error(p.message));
        status.textContent = problems.length ? 'Fix the highlighted settings.' : (e && e.message) || 'Could not save.';
        // Instant sections go back to what is saved, so a failure does not retry forever.
        if (section.instant) for (const [k, c] of Object.entries(controls)) c.set(saved[k]);
      }
      busy = false;
      changed();
    };
    saveBtn.addEventListener('click', save);
    const box = h(
      'div',
      { class: 'sform' },
      h('div', { class: 'shead' }, h('h2', { text: section.title }), h('span', { class: 'slevel ' + section.level, text: LEVEL[section.level] || '' })),
      section.description ? h('p', { class: 'sdesc', text: section.description }) : null,
      body,
      h('div', { class: 'sactions' }, status, section.instant ? null : revertBtn, section.instant ? null : saveBtn),
    );
    if (opts.extra) opts.extra(section, box);
    return box;
  }

  /* ---------- search ---------- */

  /** Words people type for a setting, and the words Plonix uses for it. */
  const SYNONYMS = {
    socks: ['upstream proxy', 'socks5'],
    wordlist: ['payload lists'],
    wordlists: ['payload lists'],
    fuzz: ['payload lists'],
    payload: ['payload lists'],
    dictionary: ['payload lists'],
    vpn: ['upstream proxy'],
    corporate: ['upstream proxy'],
    chain: ['upstream proxy'],
    tor: ['upstream proxy', 'socks5'],
    bypass: ['connect directly', 'never decrypt'],
    port: ['port', 'listen'],
    address: ['listen address'],
    interface: ['listen address'],
    bind: ['listen'],
    phone: ['0.0.0.0', 'other devices'],
    mobile: ['0.0.0.0', 'other devices'],
    device: ['other devices'],
    ssl: ['https', 'certificate'],
    tls: ['https', 'certificate'],
    cert: ['certificate'],
    ca: ['certificate'],
    pinning: ['never decrypt', 'pin'],
    'self-signed': ['server certificates'],
    mtls: ['client certificates'],
    p12: ['client certificates'],
    pfx: ['client certificates'],
    dark: ['theme'],
    light: ['theme'],
    mode: ['theme'],
    color: ['theme', 'style'],
    colour: ['theme', 'style'],
    look: ['appearance', 'theme', 'style'],
    font: ['text size'],
    zoom: ['text size'],
    bigger: ['text size'],
    smaller: ['text size'],
    density: ['spacing'],
    compact: ['dense'],
    padding: ['spacing'],
    slow: ['timeout'],
    wait: ['timeout'],
    large: ['keep bodies'],
    response: ['bodies'],
    disk: ['storage'],
    space: ['storage'],
    delete: ['out-of-scope', 'storage'],
    prune: ['out-of-scope'],
    clean: ['out-of-scope'],
    ai: ['agents', 'claude'],
    llm: ['agents', 'claude'],
    mcp: ['agents'],
    yolo: ['yolo mode'],
    auto: ['yolo mode'],
    'auto-approve': ['yolo mode'],
    autopilot: ['yolo mode'],
    approve: ['yolo mode'],
    permission: ['yolo mode'],
    prompts: ['yolo mode'],
    autonomous: ['yolo mode'],
    tokens: ['token'],
    budget: ['token'],
    analytics: ['usage'],
    telemetry: ['usage'],
    tracking: ['usage'],
    stats: ['usage statistics'],
    rewrite: ['match and replace'],
    regex: ['match and replace'],
    breakpoint: ['intercept'],
    pause: ['intercept'],
    hold: ['intercept'],
    plugin: ['market'],
    extension: ['market'],
    addon: ['market'],
    update: ['updates'],
    menu: ['sidebar order'],
    sidebar: ['sidebar order'],
    reorder: ['sidebar order'],
    rearrange: ['sidebar order'],
    order: ['sidebar order'],
  };

  const norm = (t) => String(t || '').toLowerCase();

  /** Every way to say each word of the query; a setting matches when it has one of each. */
  function queryTerms(q) {
    return norm(q)
      .split(/\s+/)
      .filter(Boolean)
      .map((w) => {
        const alts = new Set([w]);
        for (const [k, v] of Object.entries(SYNONYMS)) {
          if (w.length >= 2 && (k.startsWith(w) || (w.startsWith(k) && w.length - k.length <= 2))) v.forEach((x) => alts.add(x));
        }
        return [...alts];
      });
  }

  /** The text one setting is found by. */
  function fieldText(sec, f) {
    const opts = (f.options || []).map((o) => o.label).join(' ');
    return norm([f.label, f.help, f.placeholder, f.group, f.unit, opts, f.key && f.key.replace(/_/g, ' ')].join(' \n '));
  }

  /** Which settings of each section match: {section id: {all, keys:Set, score}}. */
  function search(sections, q) {
    const terms = queryTerms(q);
    const hit = (text) => terms.every((alts) => alts.some((a) => text.includes(a)));
    const out = new Map();
    for (const sec of sections) {
      const head = norm([sec.title, sec.description, (sec.keywords || []).join(' ')].join(' \n '));
      const keys = new Set();
      for (const f of sec.fields || []) if (hit(fieldText(sec, f) + ' \n ' + norm(sec.title))) keys.add(f.key);
      const all = hit(head) && !keys.size;
      if (all || keys.size) out.set(sec.id, { all, keys });
    }
    return { terms, out };
  }

  /** Wraps what the query found in `el` (text only) in <mark>. */
  function mark(el, terms) {
    if (!el) return;
    const words = terms.flat().filter((w) => w.length > 1).sort((a, b) => b.length - a.length);
    if (!words.length) return;
    const re = new RegExp('(' + words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|') + ')', 'gi');
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    const nodes = [];
    while (walker.nextNode()) nodes.push(walker.currentNode);
    for (const n of nodes) {
      const parts = n.nodeValue.split(re);
      if (parts.length < 2) continue;
      n.replaceWith(...parts.map((p, i) => (i % 2 ? h('mark', { class: 'hit', text: p }) : p)));
    }
  }

  /** Shows only the matching settings of one section's form. */
  function narrow(box, res, terms) {
    if (res.all) return;
    for (const row of box.querySelectorAll('.sfields > .frow')) row.hidden = !res.keys.has(row.dataset.key);
    for (const g of box.querySelectorAll('.sfields > .sgroup')) {
      let n = g.nextElementSibling;
      let any = false;
      while (n && !n.classList.contains('sgroup')) {
        if (!n.hidden) any = true;
        n = n.nextElementSibling;
      }
      g.hidden = !any;
    }
    for (const el of box.querySelectorAll('.sform > .spanel, .sform > .sdesc')) el.hidden = true;
    box.classList.add('narrowed');
    box
      .querySelector('.sfields')
      .after(h('button', { class: 'link sall', text: 'Show all ' + box.querySelector('h2').textContent + ' settings', onclick: () => box.dispatchEvent(new CustomEvent('showall', { bubbles: true })) }));
    for (const el of box.querySelectorAll('.sfields > .frow:not([hidden]) :is(.flabel, .fhelp), .shead h2')) mark(el, terms);
  }

  function render(container, data, opts) {
    const sections = (data.sections || []).filter((s) => !opts.only || opts.only.includes(s.level));
    const find = h('input', {
      type: 'search',
      class: 'ssearch',
      placeholder: 'Search settings',
      'aria-label': 'Search settings',
      autocomplete: 'off',
      spellcheck: 'false',
    });
    const buttons = h('div', { class: 'sbtns' });
    const list = h('nav', { class: 'slist' }, h('label', { class: 'search sfind' }, h('span', { class: 'mg', text: '⌕' }), find), buttons);
    const pane = h('div', { class: 'spane' });
    let current = null;
    const show = (id) => {
      const sec = sections.find((s) => s.id === id) || sections[0];
      if (!sec) return;
      current = sec.id;
      for (const b of buttons.querySelectorAll('button')) {
        b.classList.toggle('on', b.dataset.id === sec.id);
        b.hidden = false;
      }
      pane.replaceChildren(form(sec, opts));
      pane.scrollTop = 0;
      if (opts.onSelect) opts.onSelect(sec.id);
    };
    const results = () => {
      const q = find.value.trim();
      list.classList.toggle('searching', !!q);
      if (!q) return show(current);
      const { terms, out } = search(sections, q);
      for (const b of buttons.querySelectorAll('button')) {
        b.hidden = !out.has(b.dataset.id);
        b.classList.remove('on');
      }
      if (!out.size) {
        pane.replaceChildren(
          h('div', { class: 'snone' }, h('b', { text: `No settings match “${q}”.` }), h('span', { text: 'Try another word, such as proxy, port, theme or certificate.' })),
        );
        return;
      }
      const boxes = sections
        .filter((s) => out.has(s.id))
        .map((s) => {
          const box = form(s, opts);
          box.dataset.id = s.id;
          narrow(box, out.get(s.id), terms);
          return box;
        });
      pane.replaceChildren(h('div', { class: 'sresults' }, boxes));
      pane.scrollTop = 0;
    };
    find.addEventListener('input', results);
    find.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && find.value) {
        e.preventDefault();
        e.stopPropagation();
        find.value = '';
        results();
      } else if (e.key === 'Enter') {
        // Enter opens the first section found, whole.
        const first = pane.querySelector('.sform[data-id]');
        if (first) open(first.dataset.id);
      } else if (e.key === 'ArrowDown') {
        const el = pane.querySelector('.sform input:not([type=search]), .sform select, .sform textarea, .sform button.segbtn');
        if (el) (e.preventDefault(), el.focus());
      }
    });
    const open = (id, key) => {
      find.value = '';
      list.classList.remove('searching');
      show(id);
      const row = key && pane.querySelector(`.frow[data-key="${CSS.escape(key)}"]`);
      if (row) {
        row.scrollIntoView({ block: 'center' });
        row.classList.add('sflash');
        setTimeout(() => row.classList.remove('sflash'), 1600);
      }
    };
    pane.addEventListener('showall', (e) => open(e.target.closest('.sform').dataset.id));
    for (const s of sections) {
      buttons.append(
        h(
          'button',
          {
            'data-id': s.id,
            onclick: () => {
              if (!find.value.trim()) return show(s.id);
              const box = pane.querySelector(`.sform[data-id="${CSS.escape(s.id)}"]`);
              if (box) box.scrollIntoView({ block: 'start' });
            },
          },
          h('span', { class: 'sl', text: s.title }),
          h('span', { class: 'sb', text: s.level === 'global' ? 'All' : '' }),
        ),
      );
    }
    container.replaceChildren(h('div', { class: 'settings' }, list, pane));
    show(opts.select);
    if (opts.focus !== false) setTimeout(() => find.focus({ preventScroll: true }), 0);
    return {
      show,
      /** Opens a section and points at one of its settings. */
      open,
      /** Types a query into the search, as if the user had. */
      search(q) {
        find.value = q;
        results();
      },
      input: find,
    };
  }

  window.PlonixSettings = { render };
})();
