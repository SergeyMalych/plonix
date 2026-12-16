// Plonix window: What's new, the highlights of a release, shown once after Plonix updates.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* The engine decides (src/whatsnew.rs): the first project window that opens
 * after an update shows the notes of every release since the one last seen,
 * read from the CHANGELOG.md built into the app. Never after a fresh install,
 * never in the Lens window, over a dialog or the walkthrough. Help › What's New
 * and the Feedback menu show it again. Kept on this computer only. */

const RELEASES_URL = 'https://github.com/SergeyMalych/plonix/releases';
const WN_KINDS = { new: 'New', improved: 'Improved', fixed: 'Fixed' };

/** A project window opened: shows the card once, if Plonix was just updated. */
async function whatsNewOpen() {
  if (LENS_WINDOW) return;
  const r = await api('/api/ui/whatsnew', { method: 'POST', body: { event: 'check' } }).catch(() => null);
  if (r && r.show && r.releases && r.releases.length) whatsNewWhenQuiet(r);
}

/** Waits for a quiet moment: no dialog, walkthrough or menu, window in front. */
function whatsNewWhenQuiet(r) {
  if ($('.modal, .tourcard, .popover, .ctxmenu') || (typeof TOUR !== 'undefined' && TOUR.el) || document.hidden) return setTimeout(() => whatsNewWhenQuiet(r), 1500);
  showWhatsNew(r, true);
  api('/api/ui/whatsnew', { method: 'POST', body: { event: 'seen' } }).catch(() => {});
}

/** Help › What's New in Plonix…, and the Feedback menu: this version's notes. */
async function whatsNewFromMenu() {
  closePopover();
  const r = await api('/api/ui/whatsnew').catch(() => null);
  if (!r || !r.releases || !r.releases.length) return window.open(RELEASES_URL, '_blank', 'noopener');
  showWhatsNew(r, false);
}

/** `**bold**` and `code` in a line of notes, as elements (never as HTML). */
function wnText(s) {
  return String(s || '')
    .split(/(\*\*[^*]+\*\*|`[^`]+`)/)
    .filter(Boolean)
    .map((p) => (p.startsWith('**') ? h('b', { text: p.slice(2, -2) }) : p.startsWith('`') ? h('code', { text: p.slice(1, -1) }) : p));
}

/** "2026-12-13" as "13 Dec 2026". */
function wnDate(d) {
  const t = Date.parse(d + 'T12:00:00Z');
  return isNaN(t) ? d || '' : new Date(t).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}

/** Opens what a "Try it" names: a screen, or `settings/<section>`. */
function wnTry(target) {
  const [view, section] = String(target).split('/');
  closeModal();
  if (view === 'settings' && section) S.settingsSection = section;
  go(view);
}

/** Whether a "Try it" target can open in this window. */
function wnCanTry(target) {
  const view = String(target || '').split('/')[0];
  return !!VIEWS[view] && (!VIEWS[view].tool || toolOn(VIEWS[view].tool));
}

function wnItem(it) {
  return h(
    'div',
    { class: 'wnitem k-' + it.kind },
    h('span', { class: 'wnkind', text: WN_KINDS[it.kind] || 'New' }),
    h('div', { class: 'wnbody' }, h('b', { class: 'wntitle' }, ...wnText(it.title)), it.summary ? h('div', { class: 'wnsum' }, ...wnText(it.summary)) : null),
    it.try && wnCanTry(it.try) ? h('button', { class: 'btn sm wntry', text: 'Try it →', title: 'Open ' + (VIEWS[it.try.split('/')[0]] || {}).label, onclick: () => wnTry(it.try) }) : null,
  );
}

/** Fixes take one line each, under the highlights. */
function wnFixes(items) {
  if (!items.length) return null;
  return h(
    'div',
    { class: 'wnfixes' },
    h('span', { class: 'wnkind', text: 'Fixed' }),
    h('ul', null, ...items.map((it) => h('li', { title: it.summary.replace(/\*\*|`/g, '') }, ...wnText(it.title)))),
  );
}

function showWhatsNew(r, updated) {
  const many = r.releases.length > 1;
  const body = r.releases.map((rel) =>
    h(
      'section',
      { class: 'wnrel' },
      many ? h('div', { class: 'wnver' }, h('b', { text: 'Plonix ' + rel.version }), h('span', { class: 'muted', text: wnDate(rel.date) })) : null,
      ...rel.items.filter((it) => it.kind !== 'fixed').map(wnItem),
      wnFixes(rel.items.filter((it) => it.kind === 'fixed')),
    ),
  );
  const lead = updated
    ? `Plonix is now ${r.version}. Here is what changed${many ? ' since your last version' : ''}.`
    : many
      ? 'What changed in the latest versions.'
      : `What changed in Plonix ${r.version}${r.releases[0].date ? ', ' + wnDate(r.releases[0].date) : ''}.`;
  const tag = 'v' + r.releases[0].version;
  const m = modal(
    `What’s new in Plonix ${r.version}`,
    [h('div', { class: 'wnlead muted', text: lead }), h('div', { class: 'wnlist' }, ...body)],
    [
      h('a', { class: 'link wnall', href: RELEASES_URL + '/tag/' + tag, target: '_blank', rel: 'noopener', text: 'Full release notes ↗' }),
      h('button', { class: 'btn primary', text: 'Got it', onclick: closeModal }),
    ],
  );
  m.el.querySelector('.mcard').classList.add('wncard');
  m.el.querySelector('.mcard .btn.primary').focus();
}
