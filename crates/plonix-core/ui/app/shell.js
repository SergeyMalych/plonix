// Plonix window: The window shell: screens, sidebar, keyboard, menu-bar entry points. Loaded last: it builds VIEWS from every screen and boots the page.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ---------- shell ---------- */

const VIEWS = {
  traffic: { label: 'Traffic', ico: '⇅', render: renderTraffic },
  bench: { label: 'Bench', ico: '⎇', render: renderBench },
  scope: { label: 'Scope', ico: '◉', render: renderScope },
  map: { label: 'Map', ico: '⊞', render: renderMap },
  users: { label: 'Users', ico: '☺\uFE0E', render: renderUsers, tool: 'saved-users' },
  access: { label: 'Access', ico: '⚿', render: renderAccess, tool: 'access-check' },
  callbacks: { label: 'Callbacks', ico: '↩', render: renderCallbacks, tool: 'callbacks' },
  findings: { label: 'Findings', ico: '⚑', render: renderFindings },
  agents: { label: 'Agents', ico: '✦', render: renderAgents },
  graphql: { label: 'GraphQL', ico: '◇', render: renderGraphql, tool: 'graphql' },
  saml: { label: 'SAML', ico: '✎', render: renderSaml, tool: 'saml' },
  tokens: { label: 'Tokens', ico: '⚷', render: renderTokens, tool: 'tokens' },
  libraries: { label: 'Libraries', ico: '❒', render: renderLibraries, tool: 'libraries' },
  market: { label: 'Market', ico: '⬢', render: renderMarket },
  scans: { label: 'Scans', ico: '⌖', render: renderScans },
  programs: { label: 'Programs', ico: '◈', render: renderPrograms, tool: 'programs' },
  winapps: { label: 'Windows apps', ico: '⊟', render: renderWinapps, tool: 'windows-apps' },
  mobile: { label: 'Mobile', ico: '▯', render: renderMobile, tool: 'mobile' },
  domain: { label: 'Domain', ico: '⌂', render: renderDomain, tool: 'domain' },
  rules: { label: 'Rules', ico: '⇄', render: renderRules },
  settings: { label: 'Settings', ico: '⚙', render: renderSettings, footer: true },
};

const IN_APP = !!window.__PLONIX_APP__;

/** Extensions switched on that run a given way (enumerate, probe, scan or sandbox), by name. */
const extsThat = (kind) => Object.entries((S.status && S.status.extensions) || {}).filter(([, k]) => k === kind).map(([n]) => n);
/** Whether a built-in tool has been switched on from the Market. */
const toolOn = (id) => !!(S.status && ((S.status.tools && S.status.tools.includes(id)) || (S.status.demo && DEMO_TOOLS.includes(id))));
/** Tools the demo project shows without installing them, so its walkthrough can stop on them. */
const DEMO_TOOLS = ['saved-users', 'access-check', 'programs', 'graphql', 'saml', 'tokens', ...(ON_WINDOWS ? ['windows-apps', 'domain'] : []), 'hidden-inputs', 'more-checks', 'libraries', 'race', 'smuggling', 'mobile'];

/** What a suggestion says when the built-in tool it needs is still off. */
const TOOL_ASK = {
  'saved-users': { label: 'Saved users', what: 'keeps each user’s cookies and tokens, so the Bench, Scans and your browser can send as them' },
  'access-check': { label: 'Access check', what: 'replays a request as each saved user and once signed out, and lines up who got what' },
  graphql: { label: 'GraphQL', what: 'lists every GraphQL operation in your traffic with the schema behind it, and autocompletes queries on the Bench' },
  smuggling: { label: 'Request smuggling', what: 'times probes whose length headers disagree, to find front and back ends that read a request differently' },
  race: { label: 'Send together', what: 'sends copies of a Bench request that arrive at the same moment, to find limits that can be passed more than once' },
  saml: { label: 'SAML', what: 'decodes every SAML sign-on message in your traffic and checks how the app verifies their signatures' },
  tokens: { label: 'Tokens', what: 'decodes every JSON web token in your traffic, signs changed copies and checks how the app verifies them' },
  'hidden-inputs': { label: 'Hidden inputs', what: 'finds the query parameters, body fields, headers and cookies an endpoint reads although nothing sends them' },
  libraries: { label: 'Libraries', what: 'names the JavaScript libraries in your captured scripts and the known issues of their versions' },
};

/** Makes sure the built-in tool a suggestion needs is on. If it is off, asks once and
 * switches it on from the official Market (the Access check brings Saved users with it).
 * Resolves true when the tool is ready; nothing else is sent. */
function useTool(id, action) {
  if (toolOn(id)) return Promise.resolve(true);
  const need = [id === 'access-check' && !toolOn('saved-users') ? 'saved-users' : null, id].filter(Boolean);
  const names = need.map((n) => (TOOL_ASK[n] || { label: n }).label);
  return new Promise((done) => {
    const yes = h('button', {
      class: 'btn primary',
      text: 'Switch on',
      onclick: async () => {
        yes.disabled = true;
        try {
          for (const name of need) await api('/api/market/install', { method: 'POST', body: { name } });
          await poll();
          closeModal();
          toast(`${andList(names)} switched on`, 'ok');
          done(toolOn(id));
        } catch (e) {
          m.err.textContent = e.message;
          yes.disabled = false;
        }
      },
    });
    const m = modal(
      `Switch on ${andList(names)}?`,
      [
        h('div', { text: `“${action}” needs ${andList(names)}, free ${need.length > 1 ? 'tools' : 'tool'} from the official Market. ${need.map((n) => `${(TOOL_ASK[n] || { label: n }).label} ${(TOOL_ASK[n] || { what: '' }).what}.`).join(' ')}` }),
        h('div', { class: 'muted', text: `Switching on sends nothing. You can switch ${need.length > 1 ? 'them' : 'it'} off again in the Market.` }),
      ],
      [h('button', { class: 'btn', text: 'Not now', onclick: () => (closeModal(), done(false)) }), yes],
    );
  });
}

/** Screens with a number key (⌘1-⌘9 in the app), in the sidebar's first order
 * (settings::SHORTCUT_SCREENS). Once the sidebar is reordered, the keys follow it,
 * and so does the app's View menu (plonix-app/src/view_menu.rs): see shortcutKeys. */
const SHORTCUTS = ['traffic', 'bench', 'scope', 'map', 'users', 'access', 'findings', 'agents', 'callbacks'];

/** `defaults` in the saved order. A screen the order does not name (one newer
 * than the order) goes right after the screen it follows in `defaults`.
 * The same as settings::ordered in the engine, which the app's menu uses. */
function orderKeys(saved, defaults) {
  const out = (saved || []).filter((k, i, all) => defaults.includes(k) && all.indexOf(k) === i);
  defaults.forEach((d, i) => {
    if (out.includes(d)) return;
    const prev = defaults.slice(0, i).reverse().find((p) => out.includes(p));
    out.splice(prev ? out.indexOf(prev) + 1 : 0, 0, d);
  });
  return out;
}
/** Every sidebar screen, in the order chosen on this computer (the same for every project). */
const navKeys = () => orderKeys(S.navOrder, Object.keys(VIEWS).filter((k) => !VIEWS[k].footer));
/** The screens ⌘1 to ⌘9 open: the nine with keys, top to bottom as the sidebar lists them,
 * so those under More tools come last (settings::shortcut_screens does the same for the menu). */
const shortcutKeys = () => {
  const keys = orderKeys(S.navOrder, SHORTCUTS);
  return [...keys.filter((k) => !isMoreView(k)), ...keys.filter(isMoreView)];
};
const navCustom = () => navKeys().join() !== Object.keys(VIEWS).filter((k) => !VIEWS[k].footer).join() || Object.keys(S.navGroups || {}).length > 0;
const shownView = (key) => !!VIEWS[key] && !VIEWS[key].footer && (!VIEWS[key].tool || toolOn(VIEWS[key].tool));

/** Screens that sit under "More tools" until opened, so a new project starts
 * with the everyday ones. The screen on show is never hidden. */
const MORE_VIEWS = ['callbacks', 'scans', 'libraries', 'market', 'programs', 'rules', 'winapps', 'domain', 'mobile'];
/** GraphQL, SAML and Tokens join the everyday screens once the project has traffic for them. */
/** A screen dragged in or out of More tools stays where it was put (S.navGroups). */
const moreByDefault = (key) => MORE_VIEWS.includes(key) || (['graphql', 'saml', 'tokens'].includes(key) && !(S.status && S.status[key]));
const isMoreView = (key) => (S.navGroups && key in S.navGroups ? S.navGroups[key] : moreByDefault(key));
/** All screens in the sidebar: chosen once, and always in the demo, whose tour visits each. */
const navAll = () => S.navMore || !!(S.status && S.status.demo);

/** The sidebar's screen buttons, without the tools that are not switched on. */
function navList() {
  const nav = h('div', { class: 'nav' + (navAll() ? ' showmore' : '') });
  const keys = shortcutKeys();
  const button = (key, v) => {
    const n = keys.indexOf(key);
    return h(
      'button',
      {
        'data-v': key,
        class: isMoreView(key) ? 'xtra' : null,
        title: n < 0 ? v.label : `${v.label}  (${IN_APP ? MOD_KEY : ''}${n + 1})`,
        onclick: () => Date.now() - navDraggedAt > 300 && go(key),
        onpointerdown: (e) => sortDrag(e, nav, (k) => takeNavOrder(nav, k)),
        oncontextmenu: (e) => navMenu(e, key),
      },
      h('span', { class: 'ico', text: v.ico }),
      h('span', { class: 'nl', text: v.label }),
      h('span', { class: 'ct', id: 'ct-' + key }),
      h('span', { class: 'ngrip', 'aria-hidden': 'true', text: '⠿' }),
    );
  };
  const shown = navKeys().filter(shownView).map((key) => [key, VIEWS[key]]);
  shown.filter(([key]) => !isMoreView(key)).forEach(([key, v]) => nav.append(button(key, v)));
  if (!(S.status && S.status.demo)) {
    nav.append(
      h(
        'button',
        { class: 'navmore navdiv', title: navAll() ? 'Show only the everyday screens' : andList(shown.filter(([key]) => isMoreView(key)).map(([, v]) => v.label)), onclick: toggleMoreNav },
        h('span', { class: 'ico', text: navAll() ? '−' : '+' }),
        h('span', { class: 'nl', text: navAll() ? 'Fewer tools' : 'More tools' }),
      ),
    );
  }
  shown.filter(([key]) => isMoreView(key)).forEach(([key, v]) => nav.append(button(key, v)));
  return nav;
}

/* ---------- sidebar order ---------- */

/** Saves the sidebar's order, and which screens sit under More tools, for this
 * computer: every open project follows it, and so does each new one, ⌘1 to ⌘9
 * and the app's View menu. Empty puts back the usual order. */
function saveNavOrder(keys, groups = S.navGroups || {}) {
  S.navOrder = keys;
  S.navGroups = groups;
  store('plonix.navOrder', keys.length ? keys : null);
  store('plonix.navGroups', Object.keys(groups).length ? groups : null);
  redrawNav();
  if (S.view === 'settings' && $('#navorder')) $('#navorder').replaceWith(navOrderPanel());
  api('/api/ui/style', { method: 'PUT', body: { nav: keys, nav_more: groups } }).catch((e) => toast('The sidebar order was not saved: ' + e.message, 'err'));
}

const resetNavOrder = () => saveNavOrder([], {});

/** Takes the order as a list now shows it: `list` holds screens and, between
 * the everyday ones and More tools, the divider. Screens not in the list (a
 * tool that is off) keep their places. */
function takeNavOrder(list, moved) {
  const keys = [];
  const groups = { ...(S.navGroups || {}) };
  // Without the More tools line (the demo shows every screen), a screen keeps its part.
  const divided = !!list.querySelector('.navdiv');
  let more = false;
  for (const el of list.children) {
    if (el.classList.contains('navdiv')) more = true;
    const key = el.dataset && el.dataset.v;
    if (!key || !VIEWS[key]) continue;
    keys.push(key);
    if (key === moved && divided) {
      // Where it is by default needs no remembering.
      if (more === moreByDefault(key)) delete groups[key];
      else groups[key] = more;
    }
  }
  const order = orderKeys(keys, navKeys());
  if (order.join() === navKeys().join() && JSON.stringify(groups) === JSON.stringify(S.navGroups || {})) return redrawNav();
  saveNavOrder(order, groups);
  if (moved && isMoreView(moved) && !navAll() && S.view !== moved) toast(`${VIEWS[moved].label} is under More tools now`);
}

/** Drag to reorder, in the sidebar and in Settings: press a screen and move it.
 * A press that barely moves is a click. It can cross the More tools line. */
let navDraggedAt = 0;
function sortDrag(e, list, onDrop) {
  if (e.button !== 0 || !e.isPrimary || e.target.closest('input, select')) return;
  const item = e.currentTarget;
  const x0 = e.clientX;
  const y0 = e.clientY;
  let moving = false;
  let ghost = null;
  let dy = 0;
  let offX = 0;
  let offY = 0;
  const move = (ev) => {
    if (!moving) {
      if (Math.hypot(ev.clientX - x0, ev.clientY - y0) < 5) return;
      moving = true;
      const r = item.getBoundingClientRect();
      dy = y0 - r.top;
      // A lifted copy follows the pointer; the item itself marks where it will land.
      ghost = item.cloneNode(true);
      ghost.classList.add('sortghost');
      Object.assign(ghost.style, { left: r.left + 'px', top: r.top + 'px', width: r.width + 'px', height: r.height + 'px' });
      // Inside the list, so it keeps the list's look.
      list.append(ghost);
      // A parent that scrolls or is transformed can move "fixed": measure and make up for it.
      const at = ghost.getBoundingClientRect();
      offX = r.left - at.left;
      offY = r.top - at.top;
      ghost.style.left = r.left + offX + 'px';
      item.classList.add('sorthole');
      list.classList.add('sorting');
      document.documentElement.classList.add('grabbing');
      const tip = $('#railtip');
      if (tip) tip.remove();
    }
    ev.preventDefault();
    ghost.style.top = ev.clientY - dy + offY + 'px';
    const others = [...list.children].filter((el) => el !== item && el !== ghost && el.offsetParent && (el.dataset.v || el.classList.contains('navdiv')));
    const over = others.find((el) => {
      const r = el.getBoundingClientRect();
      return ev.clientY < r.top + r.height / 2;
    });
    const before = over || null;
    if (before ? item.nextElementSibling !== before : others.length && others[others.length - 1].nextElementSibling !== item) {
      // Rows slide to make room.
      const from = new Map(others.map((el) => [el, el.getBoundingClientRect().top]));
      if (before) before.before(item);
      else others[others.length - 1].after(item);
      list.append(ghost);
      for (const el of others) {
        const d = from.get(el) - el.getBoundingClientRect().top;
        if (!d) continue;
        el.animate([{ transform: `translateY(${d}px)` }, { transform: 'none' }], { duration: 140, easing: 'ease-out' });
      }
    }
    // Near the top or bottom of a scrolling list, it scrolls.
    const sc = list.closest('#railscroll, .sbody, .spane');
    if (sc) {
      const r = sc.getBoundingClientRect();
      if (ev.clientY < r.top + 24) sc.scrollBy(0, -8);
      else if (ev.clientY > r.bottom - 24) sc.scrollBy(0, 8);
    }
  };
  const up = () => {
    removeEventListener('pointermove', move);
    removeEventListener('pointerup', up);
    removeEventListener('pointercancel', up);
    if (!moving) return;
    navDraggedAt = Date.now();
    ghost.remove();
    item.classList.remove('sorthole');
    list.classList.remove('sorting');
    document.documentElement.classList.remove('grabbing');
    onDrop(item.dataset.v);
  };
  addEventListener('pointermove', move);
  addEventListener('pointerup', up);
  addEventListener('pointercancel', up);
}

/** The screens next to `key` in its part of the sidebar (everyday or More tools), as shown now. */
function navNeighbours(key) {
  const group = navKeys().filter((k) => shownView(k) && isMoreView(k) === isMoreView(key));
  const i = group.indexOf(key);
  return { group, up: group[i - 1] || null, down: group[i + 1] || null };
}

/** One step up (-1) or down (1) in its part of the sidebar. */
function stepNav(key, dir) {
  const { up, down } = navNeighbours(key);
  const keys = navKeys().filter((k) => k !== key);
  const other = dir < 0 ? up : down;
  if (!other) return;
  keys.splice(keys.indexOf(other) + (dir < 0 ? 0 : 1), 0, key);
  saveNavOrder(keys);
}

/** Puts `key` right before `before` in the order (used by the walkthrough). */
function moveNav(key, before) {
  const keys = navKeys().filter((k) => k !== key);
  const at = before ? keys.indexOf(before) : -1;
  keys.splice(at < 0 ? keys.length : at, 0, key);
  saveNavOrder(keys);
}

/** Right-click on a sidebar screen. */
function navMenu(e, key) {
  e.preventDefault();
  closePopover();
  const { up, down } = navNeighbours(key);
  const more = isMoreView(key);
  const item = (label, run, on = true) => h('button', { role: 'menuitem', disabled: !on, onclick: () => (closePopover(), run()) }, h('span', { text: label }));
  const menu = h(
    'div',
    { class: 'ctxmenu', role: 'menu', 'aria-label': VIEWS[key].label },
    item('Move up', () => stepNav(key, -1), !!up),
    item('Move down', () => stepNav(key, 1), !!down),
    item(more ? 'Move out of More tools' : 'Move to More tools', () => {
      const groups = { ...(S.navGroups || {}) };
      if (!more === moreByDefault(key)) delete groups[key];
      else groups[key] = !more;
      saveNavOrder(navKeys(), groups);
    }),
    h('div', { class: 'msep' }),
    item('Reset sidebar order', resetNavOrder, navCustom()),
    item('Sidebar order settings…', openNavOrderSetting),
  );
  showPopover(menu, { left: e.clientX, bottom: e.clientY });
  menu.querySelector('button:not([disabled])')?.focus();
}

/** Settings › Appearance, at Sidebar order. */
function openNavOrderSetting() {
  S.settingsSection = 'appearance';
  go('settings', true);
  const point = () => ($('#navorder') ? $('#navorder').scrollIntoView({ block: 'center' }) : setTimeout(point, 60));
  setTimeout(point, 0);
}

/** Settings › Appearance › Sidebar order: drag a row by its grip, or anywhere on it.
 * Alt+↑ and Alt+↓ move the focused row. */
function navOrderPanel() {
  const keys = navKeys().filter(shownView);
  const sk = shortcutKeys();
  const list = h('div', { class: 'nolist' });
  const row = (key) =>
    h(
      'div',
      {
        class: 'norow',
        'data-v': key,
        tabindex: '0',
        title: 'Drag to move · Alt+↑ or Alt+↓',
        onpointerdown: (e) => sortDrag(e, list, (k) => takeNavOrder(list, k)),
        onkeydown: (e) => {
          if (!e.altKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
          e.preventDefault();
          stepNav(key, e.key === 'ArrowUp' ? -1 : 1);
          $(`#navorder .norow[data-v="${key}"]`)?.focus();
        },
      },
      h('span', { class: 'nogrip', 'aria-hidden': 'true', text: '⠿' }),
      h('span', { class: 'ico', text: VIEWS[key].ico }),
      h('span', { class: 'nolbl', text: VIEWS[key].label }),
      h('span', { class: 'nokey', text: sk.includes(key) ? (IN_APP ? MOD_KEY : '') + (sk.indexOf(key) + 1) : '' }),
    );
  list.append(...keys.filter((k) => !isMoreView(k)).map(row), h('div', { class: 'navdiv nosep', text: 'More tools' }), ...keys.filter(isMoreView).map(row));
  return h(
    'div',
    { class: 'spanel navorder', id: 'navorder' },
    h('div', { class: 'nohead' }, h('h4', { text: 'Sidebar order' }), h('button', { class: 'btn sm', text: 'Reset', title: 'Put back the usual order', disabled: !navCustom(), onclick: resetNavOrder })),
    h('p', { text: 'Drag to reorder, here or in the sidebar. Drag across More tools to move a screen in or out. Every project uses this order, new ones too.' }),
    list,
  );
}

function toggleMoreNav() {
  S.navMore = !S.navMore;
  store('plonix.navMore', S.navMore ? '1' : null);
  redrawNav();
}

/** Rebuilds the sidebar's buttons and the Act as pill when a tool is
 * switched on or off, and leaves a screen whose tool was just removed. */
function redrawNav() {
  const old = $('#rail .nav');
  if (!old) return;
  const nav = navList();
  for (const b of nav.children) b.classList.toggle('on', b.dataset.v === S.view);
  old.replaceWith(nav);
  railShade();
  const pill = $('#actas');
  if (toolOn('saved-users') && !pill) {
    $('#engine').before(actasPill());
    loadUsers().then(drawActing);
  } else if (!toolOn('saved-users') && pill) pill.remove();
  if (!shownView(S.view) && !VIEWS[S.view]?.footer) go('traffic', true);
  updateChrome();
}

const actasPill = () => h('button', { class: 'actas', id: 'actas', onclick: (e) => actingMenu(e.currentTarget) });

/** Shown in the title bar while Yolo mode is on, so it is never on by surprise. */
const yoloPill = () =>
  h(
    'button',
    { class: 'yolopill', id: 'yolopill', title: 'Yolo mode is on: Claude runs Plonix tools and sends in-scope requests without asking. Click to change it.', onclick: openYoloSetting },
    h('span', { class: 'yshape', 'aria-hidden': 'true' }),
    h('span', { class: 'ylbl', text: 'Yolo mode' }),
  );

/** Settings › AI agents, pointing at Yolo mode. */
function openYoloSetting() {
  S.settingsSection = 'agents';
  go('settings');
  const point = () => (S.settingsUi && S.view === 'settings' ? S.settingsUi.open('agents', 'yolo') : setTimeout(point, 60));
  setTimeout(point, 0);
}

/** Whether agents act without asking right now (Settings › AI agents). */
const yoloOn = () => !!(S.status && S.status.agents_yolo);

function renderShell() {
  const nav = navList();
  clear(
    $('#app'),
    h(
      'div',
      { class: 'titlebar' },
      h('div', { class: 'brand' }, h('img', { src: '/ui/icon.svg', alt: '' }), 'Plonix', h('span', { class: 'proj', id: 'proj' })),
      h(
        'div',
        { class: 'right' },
        toolOn('saved-users') ? actasPill() : null,
        h('div', { class: 'engine', id: 'engine' }, h('span', { class: 'dot' }), h('span', { id: 'enginetxt' })),
        h('button', { class: 'iconbtn', title: 'Theme (auto / light / dark)', onclick: cycleTheme, text: '◐' }),
      ),
    ),
    S.status.demo && !S.demoBarHidden ? demoBar() : null,
    h(
      'div',
      { class: 'body' },
      h(
        'nav',
        { class: 'rail' + (S.railCollapsed ? ' collapsed' : ''), id: 'rail' },
        h(
          'button',
          { class: 'opentarget', title: `Open a target in the capture browser${IN_APP ? `  (${MOD_KEY}O)` : ''}`, onclick: openTarget },
          h('span', { class: 'ico', text: '+' }),
          h('span', { class: 'nl', text: 'Open target' }),
        ),
        h(
          'div',
          { class: 'railmid', id: 'railmid' },
          h('div', { class: 'railscroll', id: 'railscroll', onscroll: railShade }, nav, h('div', { class: 'railsecs', id: 'railsecs' })),
          h('button', { class: 'railmore', tabindex: '-1', 'aria-hidden': 'true', title: 'More below', onclick: () => $('#railscroll').scrollBy({ top: 160, behavior: 'smooth' }), text: '⌄' }),
        ),
        h(
          'div',
          { class: 'nav navfoot' },
          h(
            'button',
            { id: 'fbbtn', title: 'Feedback: report a bug or suggest a feature', 'aria-haspopup': 'menu', onclick: openFeedback },
            h('span', { class: 'ico', text: '✎\uFE0E' }),
            h('span', { class: 'nl', text: 'Feedback' }),
          ),
          h(
            'button',
            { 'data-v': 'settings', title: `Settings: proxy, storage and more${IN_APP ? `  (${MOD_KEY},)` : ''}`, onclick: () => go('settings') },
            h('span', { class: 'ico', text: '⚙' }),
            h('span', { class: 'nl', text: 'Settings' }),
          ),
        ),
        h(
          'button',
          { class: 'railtoggle', id: 'railtoggle', onclick: toggleSidebar },
          h('span', { class: 'ico', text: '⇤' }),
          h('span', { class: 'nl', text: 'Collapse' }),
        ),
      ),
      railGrip(),
      h('section', { class: 'main', id: 'main' }),
    ),
    h(
      'div',
      { class: 'footbar' },
      h('div', { class: 'seg' }, 'proxy', h('b', { id: 'f-proxy' })),
      h('div', { class: 'seg' }, 'CA', h('b', { id: 'f-ca' })),
      h('div', { class: 'seg push' }, 'captured', h('b', { id: 'f-cap' })),
      h('div', { class: 'seg' }, 'Plonix', h('b', { id: 'f-ver' })),
    ),
  );
  applyRailWidth(store('plonix.railw'));
  updateToggle();
  railShade();
  updateChrome();
  loadScope();
  loadFacets();
  loadAgentSettings();
  go(S.view, true);
  if (toolOn('saved-users')) loadUsers().then(drawActing);
}

/** Shade the sidebar's scrolling middle at an edge where items are hidden, so a short window shows there is more. */
function railShade() {
  const box = $('#railscroll');
  const mid = $('#railmid');
  if (!box || !mid) return;
  mid.classList.toggle('more-above', box.scrollTop > 1);
  mid.classList.toggle('more-below', box.scrollTop + box.clientHeight < box.scrollHeight - 1);
}
window.addEventListener('resize', railShade);

/** Folded to icons, the sidebar names a button the moment the pointer is on it,
 *  beside the icon, rather than after the browser's slow title delay. The title
 *  is lifted off while the name shows, so the two never appear together. */
let railTipOn = null;
function hideRailTip() {
  $('#railtip')?.remove();
  const b = railTipOn;
  railTipOn = null;
  if (b && !b.title && b.dataset.tip) b.title = b.dataset.tip;
}
function showRailTip(b) {
  const text = b.title || b.dataset.tip;
  if (!text) return;
  b.dataset.tip = text;
  b.removeAttribute('title');
  railTipOn = b;
  const m = text.match(/^(.*?)\s{2}\((.+)\)$/);
  const note = b.querySelector('.ct.hot')?.title;
  const tip = h(
    'div',
    { class: 'railtip', id: 'railtip', role: 'tooltip' },
    h('span', { class: 'rtname' }, m ? m[1] : text, m ? h('kbd', { text: m[2] }) : null),
    note ? h('span', { class: 'rtnote', text: note }) : null,
  );
  document.body.append(tip);
  const r = b.getBoundingClientRect();
  const half = tip.offsetHeight / 2;
  const mid = Math.max(6 + half, Math.min(innerHeight - 6 - half, r.top + r.height / 2));
  tip.style.left = Math.round(r.right + 8) + 'px';
  tip.style.top = Math.round(mid - half) + 'px';
  tip.style.setProperty('--arrow', Math.round(r.top + r.height / 2 - (mid - half)) + 'px');
}
const railTipTarget = (el) => el?.closest?.('.rail.collapsed button:not(.railmore)') || null;
document.addEventListener('mouseover', (e) => {
  const b = railTipTarget(e.target);
  if (b === railTipOn) return;
  hideRailTip();
  if (b) showRailTip(b);
});
document.addEventListener('mouseout', (e) => {
  if (!e.relatedTarget) hideRailTip();
});
document.addEventListener('focusin', (e) => {
  const b = railTipTarget(e.target);
  if (b === railTipOn) return;
  hideRailTip();
  if (b && b.matches(':focus-visible')) showRailTip(b);
});
document.addEventListener('focusout', () => hideRailTip());
document.addEventListener('scroll', () => hideRailTip(), true);

function toggleSidebar() {
  S.railCollapsed = !S.railCollapsed;
  hideRailTip();
  store('plonix.rail', S.railCollapsed ? 'collapsed' : null);
  const rail = $('#rail');
  if (rail) rail.classList.toggle('collapsed', S.railCollapsed);
  updateToggle();
  setTimeout(railShade, 200);
}

/** The sidebar's right edge drags its width. Dragged narrower than it can
 *  show its names, it folds to icons; dragged out from icons, it opens again.
 *  The width is remembered; a double-click goes back to the usual width. */
const RAIL_MIN = 160;
const RAIL_MAX = 360;
const RAIL_FOLD = 120;
function applyRailWidth(px) {
  const rail = $('#rail');
  if (!rail) return;
  if (px) rail.style.setProperty('--railw', px + 'px');
  else rail.style.removeProperty('--railw');
}
function setRailCollapsed(on) {
  if (S.railCollapsed === on) return;
  S.railCollapsed = on;
  store('plonix.rail', on ? 'collapsed' : null);
  hideRailTip();
  $('#rail')?.classList.toggle('collapsed', on);
  updateToggle();
}
function railGrip() {
  return h('div', {
    class: 'railgrip',
    title: 'Drag to resize the sidebar · drag far left to fold it · double-click to reset',
    ondblclick: () => {
      store('plonix.railw', null);
      applyRailWidth(null);
      setRailCollapsed(false);
      setTimeout(railShade, 200);
    },
    onmousedown: (e) => {
      const rail = $('#rail');
      if (!rail) return;
      e.preventDefault();
      const startX = e.clientX;
      const startW = rail.getBoundingClientRect().width;
      document.body.classList.add('colresize');
      rail.classList.add('sizing');
      const move = (ev) => {
        const w = startW + ev.clientX - startX;
        if (w < RAIL_FOLD) return setRailCollapsed(true);
        setRailCollapsed(false);
        const px = Math.round(Math.max(RAIL_MIN, Math.min(RAIL_MAX, w)));
        applyRailWidth(px);
        store('plonix.railw', px);
      };
      const up = () => {
        document.body.classList.remove('colresize');
        rail.classList.remove('sizing');
        window.removeEventListener('mousemove', move);
        window.removeEventListener('mouseup', up);
        railShade();
      };
      window.addEventListener('mousemove', move);
      window.addEventListener('mouseup', up);
    },
  });
}

function updateToggle() {
  const b = $('#railtoggle');
  if (!b) return;
  b.title = (S.railCollapsed ? 'Show the sidebar' : 'Collapse the sidebar') + (IN_APP ? '  (⌃⌘S)' : '  (\\)');
  b.querySelector('.ico').textContent = S.railCollapsed ? '⇥' : '⇤';
}

/** Sidebar shortcuts: scope decisions waiting on you, and the hosts you are testing. */
function renderRail() {
  const box = $('#railsecs');
  if (!box) return;
  const secs = [];
  const waiting = stillPending(S.scope.suggestions);
  const pending = waiting.slice(0, 4);
  if (pending.length) {
    secs.push(
      h('button', { class: 'navsec navlink', title: 'Review them on the Scope screen', onclick: () => go('scope') }, 'Scope suggestions', h('span', { class: 'qn', text: waiting.length })),
      pending.map((sg) =>
        h(
          'div',
          { class: 'railrow sugg-row', title: `${sg.domain}: seen in ${sg.requests || 0} requests. Accept it into scope, or keep it out.` },
          h('button', { class: 'rl', text: sg.domain, onclick: () => go('scope') }),
          h('button', { class: 'mini ok', text: '✓', title: 'Accept ' + suggestionBase(sg.domain) + ' only', onclick: () => decideDomain('accept', suggestionBase(sg.domain), false) }),
          h('button', { class: 'mini no', text: '✗', title: 'Keep ' + sg.domain + ' out of scope', onclick: () => decideDomain('reject', sg.domain, false) }),
        ),
      ),
    );
  }
  const hosts = ((S.facets && S.facets.hosts) || []).slice(0, 6);
  secs.push(h('div', { class: 'navsec', text: 'In scope' }));
  if (hosts.length) {
    secs.push(
      hosts.map((x) =>
        h(
          'button',
          { class: 'railrow hostlink', title: 'Show traffic for ' + x.value, onclick: () => setQuery('host:' + x.value) },
          h('span', { class: 'rl', text: x.value }),
          h('span', { class: 'ct', text: x.count }),
        ),
      ),
    );
  } else {
    const rules = (S.scope.rules || []).filter((r) => r.decision === 'accepted');
    secs.push(
      rules.length
        ? rules.slice(0, 6).map((r) => h('div', { class: 'railrow muted' }, h('span', { class: 'rl', text: (r.include_subdomains ? '*.' : '') + r.pattern })))
        : h('div', { class: 'railnote', text: 'Open a target to start. Its domain goes into scope, and related domains are suggested as you browse.' }),
    );
  }
  clear(box, secs);
  railShade();
}

/** Opens a target in the capture browser: an isolated browser that routes
 * through Plonix. With a saved user, it is that user's own browser window. */
function openTarget(user) {
  user = user && user.id ? user : null;
  const who = user ? userShortName(user) : '';
  const lastHost = () => {
    const r = ((S.scope && S.scope.rules) || []).find((x) => x.decision === 'accepted');
    return r ? r.pattern : '';
  };
  const input = h('input', { placeholder: 'example.com', spellcheck: 'false', autocomplete: 'off', value: pstore('plonix.lastTarget') || (user ? lastHost() : '') });
  const go = async () => {
    const target = input.value.trim();
    if (!target) return input.focus();
    btn.disabled = true;
    m.err.textContent = '';
    const r = await launchTarget(target, user);
    btn.disabled = false;
    // launchTarget may have replaced this dialog with one of its own.
    if (!m.el.isConnected) return;
    if (r.ok) closeModal();
    else m.err.textContent = r.message;
  };
  input.addEventListener('keydown', (e) => e.key === 'Enter' && go());
  const btn = h('button', { class: 'btn primary', text: 'Open', onclick: go });
  const m = modal(
    user ? `Open a browser as ${who}` : 'Open a target',
    [
      h('label', null, 'Site or URL', input),
      h('p', {
        class: 'muted mnote',
        text: user
          ? `Opens a browser window of ${who}’s own, with its own cookies, so you can sign in as ${who} there and stay signed in as yourself here. ${(user.cookies || []).some(cookieLive) ? 'It starts with the cookies saved here' : 'Sign in once in that window'}. The cookies and tokens it uses are saved for ${who} as you go, so the Bench, the Access check and Scans send the same.`
          : 'Opens a separate browser that captures through Plonix and trusts its certificate. The domain and its subdomains go into scope.',
      }),
    ],
    [h('button', { class: 'btn', text: 'Cancel', onclick: closeModal }), btn],
  );
  input.select();
}

/** Before the capture browser opens, explains that it is a separate browser
 * with a fresh profile of its own, so people know their everyday browser,
 * its logins and history are not used or recorded. Shown until "Don't show
 * this again" is ticked. Resolves true to go ahead, false when cancelled. */
async function privateBrowserNote(user) {
  if (store('plonix.browserNote') === 'off') return true;
  let name = '';
  try {
    const st = await api('/api/browser');
    // No browser yet: the download dialog explains the same, and this shows once it is there.
    if (!st.browser) return true;
    name = st.browser.name || '';
  } catch (e) {}
  const who = user ? userShortName(user) : '';
  return new Promise((done) => {
    let answered = false;
    const answer = (ok) => {
      if (answered) return;
      answered = true;
      if (ok && never.checked) store('plonix.browserNote', 'off');
      obs.disconnect();
      closeModal();
      done(ok);
    };
    const never = h('input', { type: 'checkbox' });
    const m = modal(
      'Your own browser stays private',
      [
        h('p', {
          class: 'mnote',
          text: `Plonix opens ${name ? name + ' as a separate window' : 'a separate browser window'} with a fresh, empty profile of its own${user ? `, just for ${who}` : ''}. It is not the profile you use every day.`,
        }),
        h(
          'ul',
          { class: 'mnote privlist' },
          h('li', { text: 'Your everyday logins, history, passwords, bookmarks and extensions are not used, read or recorded.' }),
          h('li', { text: 'Only what you do in the new window is captured, so sign in there with the account you are testing.' }),
          h('li', { text: 'The profile is kept with this project, so you stay signed in next time.' }),
        ),
        h('label', { class: 'domrow' }, never, 'Don’t show this again'),
      ],
      [h('button', { class: 'btn', text: 'Cancel', onclick: () => answer(false) }), h('button', { class: 'btn primary', text: 'Open browser', onclick: () => answer(true) })],
    );
    m.el.querySelector('.btn.primary').focus();
    // Closed with Escape or a click outside: the same as Cancel.
    const obs = new MutationObserver(() => !m.el.isConnected && answer(false));
    obs.observe(document.body, { childList: true });
  });
}

async function launchTarget(target, user) {
  const asked = store('plonix.browserNote') !== 'off';
  if (!(await privateBrowserNote(user))) return { ok: false, message: '' };
  try {
    const r = await api('/api/browser/open', { method: 'POST', body: { target, as_user: user ? user.id : null } });
    pstore('plonix.lastTarget', target);
    await loadScope();
    if (r.as_user) {
      const who = userShortName(r.as_user);
      toast(`Opened ${r.url} in a ${r.browser} window of ${who}’s own. What you do there is sent as ${who}, and their session is saved here as you go.`, 'ok');
    } else {
      toast(`Opened ${r.url} in ${r.browser}. Browse the site; requests appear in Traffic.`, 'ok');
      if (S.view !== 'traffic') go('traffic');
    }
    if (r.needs_trust) trustCertificate(r.browser, r.can_trust);
    return { ok: true };
  } catch (e) {
    if (e.code === 'no_browser' && e.data && e.data.can_install) {
      getPlonixBrowser(target, user);
      return { ok: false, message: '' };
    }
    // The note replaced the dialog that asked, so say it here.
    if (asked) toast(e.message, 'err');
    return { ok: false, message: e.message };
  }
}

/**
 * Shows a recorded response in the capture browser. The browser opens the
 * response's own URL and Plonix answers that one visit from the record, so
 * the page renders on its real site: styles, images and scripts load (through
 * the proxy, into Traffic) and links work. A reload asks the live server.
 */
async function showInBrowser(id, user) {
  // Bench tabs know their user by id.
  if (typeof user === 'string') user = (S.users || []).find((u) => u.id === user) || null;
  const asked = store('plonix.browserNote') !== 'off';
  if (!(await privateBrowserNote(user))) return { ok: false, message: '' };
  try {
    const r = await api('/api/browser/show', { method: 'POST', body: { id, as_user: user ? user.id : null } });
    const cut = r.truncated ? ' Only the start of this body was kept, so the page may be cut off.' : '';
    toast(`Showing response #${id} in ${r.browser}, at its own address.${cut} Reloading or clicking on asks the live site.`, 'ok');
    if (r.needs_trust) trustCertificate(r.browser, r.can_trust);
    return { ok: true };
  } catch (e) {
    if (e.code === 'no_browser' && e.data && e.data.can_install) {
      getPlonixBrowser('response #' + id, user, () => showInBrowser(id, user));
      return { ok: false, message: '' };
    }
    if (asked || e.code !== 'no_browser') toast(e.message, 'err');
    return { ok: false, message: e.message };
  }
}

/** The "Show in browser" button for a response label. */
function showInBrowserBtn(ex, user) {
  if (ex.status == null || !/^https?$/.test(ex.scheme || 'http')) return null;
  return h('button', {
    class: 'btn xs showbrowser',
    text: 'Show in browser',
    title: 'Open this response in the capture browser as a real page, at its own address. Plonix answers that one visit from the record; links and reloads go to the live site.',
    onclick: (e) => (e.stopPropagation(), showInBrowser(ex.id, user)),
  });
}

const megabytes = (n) => (n / 1048576).toFixed(0);

/** No browser to launch: offers the Plonix browser (Chromium, downloaded once), then opens the target in it. */
function getPlonixBrowser(target, user, open = () => launchTarget(target, user)) {
  const fill = h('div', { class: 'pbar-fill' });
  const bar = h('div', { class: 'pbar', hidden: true }, fill);
  const line = h('div', { class: 'muted fine' });
  const btn = h('button', { class: 'btn primary', text: 'Download', onclick: () => start() });
  const m = modal(
    'Get the Plonix browser',
    [
      h('p', { class: 'mnote', text: 'No Chrome, Brave, Edge or Firefox was found on this computer. Plonix can download its own browser: Chromium, about 150 MB, once.' }),
      h('p', {
        class: 'muted mnote',
        text: 'It is kept with your Plonix data, opens with a profile of its own and trusts the Plonix certificate, so HTTPS sites work right away. Your everyday browser is not touched.',
      }),
      bar,
      line,
    ],
    [h('button', { class: 'btn', text: 'Close', onclick: closeModal }), btn],
  );
  const stages = { looking: 'Finding the current Chromium build…', unpacking: 'Unpacking…', verifying: 'Checking that it starts…' };
  const show = (p) => {
    bar.hidden = false;
    const pct = p.total ? Math.min(100, (p.received * 100) / p.total) : p.stage === 'done' ? 100 : 0;
    fill.style.width = pct + '%';
    bar.classList.toggle('busy', !['downloading', 'done'].includes(p.stage));
    line.textContent =
      p.stage === 'downloading'
        ? `Downloading Chromium ${p.version} · ${megabytes(p.received)}${p.total ? ' of ' + megabytes(p.total) : ''} MB`
        : stages[p.stage] || '';
  };
  const follow = async () => {
    while (m.el.isConnected) {
      let st;
      try {
        st = await api('/api/browser');
      } catch (e) {
        m.err.textContent = e.message;
        btn.disabled = false;
        return;
      }
      const p = st.install || {};
      if (p.stage === 'failed') {
        bar.hidden = true;
        line.textContent = '';
        m.err.textContent = 'Could not get the Plonix browser: ' + (p.error || 'unknown error');
        btn.textContent = 'Try again';
        btn.disabled = false;
        return;
      }
      if (p.stage === 'done') {
        show(p);
        line.textContent = 'Ready. Opening ' + target + '…';
        const r = await open();
        if (!m.el.isConnected) return;
        if (r.ok) closeModal();
        else m.err.textContent = r.message;
        return;
      }
      show(p);
      await new Promise((ok) => setTimeout(ok, 400));
    }
  };
  const start = async () => {
    btn.disabled = true;
    m.err.textContent = '';
    try {
      await api('/api/browser/install', { method: 'POST' });
    } catch (e) {
      btn.disabled = false;
      m.err.textContent = e.message;
      return;
    }
    follow();
  };
  // A download started earlier keeps going in the background; pick it up.
  api('/api/browser')
    .then((st) => {
      if (st.install && ['looking', 'downloading', 'unpacking', 'verifying'].includes(st.install.stage)) {
        btn.disabled = true;
        follow();
      }
    })
    .catch(() => {});
}

/** Firefox checks the certificates the system trusts: offers to trust the Plonix CA, once. */
function trustCertificate(browser, canTrust) {
  if (!canTrust) {
    toast(`${browser} needs the Plonix certificate for HTTPS: import ca.pem from your Plonix folder in its certificate settings (plonix ca shows where).`, 'err');
    return;
  }
  const btn = h('button', {
    class: 'btn primary',
    text: 'Trust certificate',
    onclick: async () => {
      btn.disabled = true;
      btn.textContent = ON_WINDOWS ? 'Waiting for Windows…' : 'Waiting for macOS…';
      m.err.textContent = '';
      try {
        await api('/api/ca/trust', { method: 'POST' });
        closeModal();
        toast(`Certificate trusted. Reload the page in ${browser}; HTTPS now goes through Plonix.`, 'ok');
      } catch (e) {
        btn.disabled = false;
        btn.textContent = 'Try again';
        m.err.textContent = e.message;
      }
    },
  });
  const m = modal(
    'Trust the Plonix certificate',
    [
      h('p', { class: 'mnote', text: `${browser} checks the certificates ${THIS_COMPUTER} trusts, so HTTPS sites show a warning until the Plonix certificate is trusted.` }),
      h('p', {
        class: 'muted mnote',
        text: ON_WINDOWS
          ? 'Plonix adds it to your own trusted root certificates; Windows asks you to confirm. The certificate was made on this PC and its key never leaves it. Remove it any time in Manage user certificates ("Plonix CA").'
          : 'Plonix adds it to your login keychain; macOS asks for your password or Touch ID. The certificate was made on this Mac and its key never leaves it. Remove it any time in Keychain Access ("Plonix CA").',
      }),
    ],
    [h('button', { class: 'btn', text: 'Not now', onclick: closeModal }), btn],
  );
}

function go(view, force) {
  if (!VIEWS[view]) return;
  if (VIEWS[view].tool && !toolOn(VIEWS[view].tool)) return go('traffic', force);
  if (S.view === view && !force) return;
  // A request window that goes to another screen becomes a whole project window.
  if (LENS_WINDOW && view !== 'traffic') leaveLensWindow();
  // Going somewhere from the sidebar forgets the way back; leaveTo keeps it.
  if (!S.keepBack) S.back = null;
  S.keepBack = false;
  if (S.view === 'map') saveMapScroll();
  S.view = view;
  if (location.hash !== '#/' + view) history.replaceState(null, '', '#/' + view);
  for (const b of document.querySelectorAll('.nav button')) b.classList.toggle('on', b.dataset.v === view);
  const main = $('#main');
  clear(main);
  VIEWS[view].render(main);
  // Counted for anonymous usage statistics, when they are on: the screen's name only.
  api('/api/usage', { method: 'POST', body: { event: 'screen_' + view } }).catch(() => {});
}

/** Moves to another screen from inside one, remembering where to go back to. */
function leaveTo(view) {
  if (S.view !== view && VIEWS[S.view]) S.back = S.view;
  S.keepBack = true;
  go(view, true);
}

function goBack() {
  const back = S.back;
  S.back = null;
  if (back) go(back, true);
}

/** "← Map": returns to the screen the user came from, exactly as they left it. */
function backButton() {
  if (!S.back || !VIEWS[S.back]) return null;
  return h('button', { class: 'btn sm backbtn', text: '← ' + VIEWS[S.back].label, title: 'Back to ' + VIEWS[S.back].label, onclick: goBack });
}

function updateChrome() {
  const st = S.status;
  if (!st || !$('#engine')) return;
  $('#proj').textContent = '· ' + st.project;
  $('#proj').title = st.project_dir ? 'Project folder: ' + st.project_dir : '';
  if (!LENS_WINDOW) document.title = 'Plonix · ' + st.project;
  const eng = $('#engine');
  eng.classList.toggle('down', !S.engineUp);
  clear(
    $('#enginetxt'),
    S.engineUp ? 'capturing' : 'engine stopped',
    h('span', { class: 'full', text: S.engineUp ? ' · proxy ' + st.proxy : IN_APP ? ' · reopen Plonix' : ' · run plonix ui' }),
  );
  $('#f-proxy').textContent = st.proxy;
  $('#f-ca').textContent = (st.ca_fingerprint || '').slice(0, 23) + '…';
  $('#f-cap').textContent = st.exchanges;
  $('#f-ver').textContent = st.version;
  const yp = $('#yolopill');
  if (st.agents_yolo && !yp) $('#engine').before(yoloPill());
  else if (!st.agents_yolo && yp) yp.remove();
  const held = (st.intercept && st.intercept.held) || 0;
  const ctTraffic = $('#ct-traffic');
  ctTraffic.textContent = held || st.exchanges || '';
  ctTraffic.classList.toggle('hot', held > 0);
  ctTraffic.title = held ? held + ' held in Intercept, waiting for you' : '';
  const pending = stillPending(S.scope.suggestions).length;
  const pend = $('#ct-scope');
  pend.textContent = pending || '';
  pend.classList.toggle('hot', pending > 0);
  const rules = S.scope.rules || [];
  $('#ct-scope').title = rules.filter((r) => r.decision === 'accepted').length + ' in scope, ' + pending + ' suggested';
  $('#ct-findings').textContent = S.findingsCount || '';
  // New notes and leads from Claude's watcher.
  const unread = st.agent_inbox_unread || 0;
  const ctAgents = $('#ct-agents');
  if (ctAgents) {
    ctAgents.textContent = unread || '';
    ctAgents.classList.toggle('hot', unread > 0);
    ctAgents.title = unread ? unread + ' new from Claude' : '';
  }
  $('#ct-bench').textContent = R.tabs.length || '';
  const ctCb = $('#ct-callbacks');
  if (ctCb) {
    const fresh = S.view === 'callbacks' ? 0 : Math.max(0, (st.callbacks || 0) - cbSeen());
    ctCb.textContent = fresh || '';
    ctCb.classList.toggle('hot', fresh > 0);
    ctCb.title = fresh ? fresh + (fresh === 1 ? ' new callback' : ' new callbacks') : '';
  }
}

/* ---------- active minutes ---------- */

// For anonymous usage statistics, when they are on: once a minute, the name of
// the screen in front, but only while this window has focus and was used in
// the last two minutes. The engine counts at most one minute per minute.
let lastInput = Date.now();
for (const ev of ['pointerdown', 'keydown', 'wheel', 'pointermove']) addEventListener(ev, () => (lastInput = Date.now()), { passive: true, capture: true });
setInterval(() => {
  if (!S.token || !VIEWS[S.view] || document.visibilityState !== 'visible' || !document.hasFocus() || Date.now() - lastInput > 120000) return;
  api('/api/usage', { method: 'POST', body: { event: 'minute_' + S.view } }).catch(() => {});
}, 60000);

/* ---------- keyboard ---------- */

document.addEventListener('keydown', (e) => {
  if (!S.token || !$('#main')) return;
  const typing = isTyping();
  if (e.key === 'Escape') {
    if ($('.popover, .ctxmenu')) return closePopover();
    if ($('.modal')) return closeModal();
    if (S.view === 'traffic' && T.picked.size && !typing) return clearPicked();
    if ($('#inspector') && !typing) return closeInspector();
  }
  // Bench: Mod+[ and Mod+] step through a tab's attempts; with Shift, through the experiment tabs.
  // The platform's own modifier only: on a Mac, Ctrl+B and Ctrl+[ stay text editing keys.
  const mod = ON_MAC ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (S.view === 'bench' && mod && !e.altKey && (e.code === 'BracketLeft' || e.code === 'BracketRight') && !$('.modal')) {
    e.preventDefault();
    const dir = e.code === 'BracketLeft' ? -1 : 1;
    return e.shiftKey ? openExperiment(R.active + 1 + dir) : stepAttempt(dir);
  }
  // Bench: Mod+Shift+M moves the request's parameters between the URL and the body.
  if (S.view === 'bench' && mod && e.shiftKey && !e.altKey && e.code === 'KeyM' && R.swap && R.tabs[R.active] && !$('.modal')) {
    e.preventDefault();
    return R.swap();
  }
  // Bench: F2 renames the open experiment tab.
  if (S.view === 'bench' && e.key === 'F2' && !typing && !$('.modal') && R.tabs[R.active]) {
    e.preventDefault();
    return renameBenchTab(R.active);
  }
  // Mod+B: the selected request to the Bench; on the Bench, a copy of the open request in a new tab.
  // e.code, so it works whatever the keyboard layout.
  if (mod && !e.altKey && !e.shiftKey && e.code === 'KeyB') {
    e.preventDefault();
    return benchKey();
  }
  // Not while a dialog is open: there ⌘↵ belongs to the dialog (Save a finding…), and must not send to the target too.
  if (S.view === 'bench' && e.key === 'Enter' && (e.metaKey || e.ctrlKey) && R.send && !$('.modal')) {
    e.preventDefault();
    return R.send();
  }
  if (typing || $('.modal') || e.metaKey || e.ctrlKey || e.altKey) {
    if (S.view === 'traffic' && (e.metaKey || e.ctrlKey) && e.key === 'f') {
      e.preventDefault();
      $('#q').focus();
    }
    return;
  }
  const key = /^[1-9]$/.test(e.key) && shortcutKeys()[Number(e.key) - 1];
  if (key && shownView(key)) return go(key);
  if (e.key === '\\') return toggleSidebar();
  if (S.view !== 'traffic') return;
  if (e.key === '/') {
    e.preventDefault();
    $('#q').focus();
  } else if (e.key === 'ArrowDown' || e.key === 'j') {
    e.preventDefault();
    selectRow(1);
  } else if (e.key === 'ArrowUp' || e.key === 'k') {
    e.preventDefault();
    selectRow(-1);
  } else if (e.key === 'b' && T.sel) sendToBench(T.sel);
  else if (e.key === 'i') setIntercept(!IC.on);
  else if (e.key === 'e' && $('.lensmax')) $('.lensmax').click();
  else if (e.key === 'f' && IC.sel != null) forwardHeld(IC.sel);
  else if (e.key === 'd' && IC.sel != null) dropHeld(IC.sel);
});

/** ⌘B, from the keyboard or the app's menu bar (one press can reach both, so a
 * second call right after the first is ignored). */
let benchKeyAt = 0;
function benchKey() {
  if (!S.token || !$('#main') || $('.modal')) return;
  if (Date.now() - benchKeyAt < 400) return;
  benchKeyAt = Date.now();
  if (S.view === 'bench') return duplicateBenchTab();
  if (T.sel && (S.view === 'traffic' || $('#inspector'))) return sendToBench(T.sel);
  toast(`Pick a request first, then press ${MOD_KEY}B to open it on the Bench.`);
}

// Entry points for the Plonix app's menu bar.
window.plonix = {
  go: (view) => S.token && $('#main') && go(view),
  openTarget: () => S.token && $('#main') && openTarget(),
  toggleSidebar: () => S.token && $('#main') && toggleSidebar(),
  toBench: () => benchKey(),
  whatsNew: () => S.token && $('#main') && whatsNewFromMenu(),
  importHar: () => S.token && $('#main') && importHar(),
  exportHar: () => S.token && $('#main') && exportHar({ q: S.view === 'traffic' ? fullQuery() : '', ids: S.view === 'traffic' ? [...T.picked] : [] }),
};

boot();
