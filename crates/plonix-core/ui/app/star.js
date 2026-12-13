/* Plonix — the "Star Plonix on GitHub" card.
 *
 * The engine decides when (src/star.rs): from the second different day of use,
 * right after something is done (a Bench send comes back, a finding, report
 * or Access check). Never in the demo, never over a dialog, a menu or the
 * walkthrough, never while typing. Counted on this computer only. The
 * Feedback menu always offers "Star Plonix on GitHub" too. */

const STAR_URL = 'https://github.com/SergeyMalych/plonix';

function starNote(event) {
  return api('/api/ui/star', { method: 'POST', body: { event } }).catch(() => ({ ask: false }));
}

/** A project window opened: counts the day. */
function starOpen() {
  if (!LENS_WINDOW) starNote('open');
}

/** Something was finished ("finished"), or a Bench send came back ("sent"). */
let starPending = false;
let starTyped = 0;
addEventListener('keydown', () => (starTyped = Date.now()), true);

async function starMoment(kind) {
  if (S.status?.demo || LENS_WINDOW || starPending || $('.starcard')) return;
  const r = await starNote(kind);
  if (r && r.ask && !starPending) {
    starPending = true;
    setTimeout(showStarCard, 1500);
  }
}

/** Typing, or was a moment ago, in a field. */
function starTyping() {
  const el = document.activeElement;
  const field = el && (el.matches('input, textarea, select') || el.isContentEditable);
  return field && Date.now() - starTyped < 4000;
}

function showStarCard() {
  // Wait for a quiet moment: no dialog, no walkthrough, no menu, no typing.
  if ($('.modal, .tourcard, .popover, .ctxmenu') || starTyping() || document.hidden) return setTimeout(showStarCard, 2000);
  starPending = false;
  if ($('.starcard')) return;
  const close = (event) => {
    card.remove();
    starNote(event);
  };
  const card = h(
    'div',
    { class: 'starcard', role: 'dialog', 'aria-label': 'Star Plonix on GitHub' },
    h('span', { class: 'starmark', 'aria-hidden': 'true', text: '★' }),
    h(
      'div',
      { class: 'starbody' },
      h('b', { text: 'Finding Plonix useful?' }),
      h('p', { text: 'A star on GitHub helps other researchers find it.' }),
      h(
        'div',
        { class: 'staracts' },
        h('a', { class: 'btn sm primary', href: STAR_URL, target: '_blank', rel: 'noopener', text: 'Star on GitHub', onclick: () => setTimeout(() => close('starred'), 0) }),
        h('button', { class: 'btn sm ghost', text: 'Maybe later', onclick: () => close('later') }),
      ),
      h(
        'div',
        { class: 'starmore' },
        h('button', { class: 'linkbtn', text: 'Already starred', title: 'Thank you! Plonix won’t ask again.', onclick: () => close('starred') }),
        h('span', { 'aria-hidden': 'true', text: '·' }),
        h('button', { class: 'linkbtn', text: 'No thanks', onclick: () => close('never') }),
      ),
    ),
    h('button', { class: 'iconbtn starx', title: 'Maybe later', 'aria-label': 'Maybe later', text: '✕', onclick: () => close('later') }),
  );
  let box = $('.toasts');
  if (!box) document.body.append((box = h('div', { class: 'toasts' })));
  box.prepend(card);
  starNote('shown');
}

/** The Feedback menu's "Star Plonix on GitHub": always there, and once used
 * the card never asks again. */
function starFromMenu() {
  closePopover();
  $('.starcard')?.remove();
  window.open(STAR_URL, '_blank', 'noopener');
  starNote('starred');
}
