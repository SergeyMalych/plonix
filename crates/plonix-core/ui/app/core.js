// Plonix window: Shared state, the API client, the session, the demo walkthrough, theme, live updates and the exchange cache.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ---------- formatting ---------- */

const fmtTime = (ms) => new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false });
const fmtDate = (ms) => new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
const b64len = (s) => (s ? Math.floor((s.length * 3) / 4) - (s.endsWith('==') ? 2 : s.endsWith('=') ? 1 : 0) : 0);
const statusClass = (s) => (s == null ? 'sc sc-x' : 'sc sc-' + String(s)[0]);
const target = (ex) => ex.path + (ex.query ? '?' + ex.query : '');
const shortMime = (m) => (m || '').replace(/^(application|text)\//, '').replace(/^x-/, '');
const header = (headers, name) => {
  const hit = (headers || []).find(([k]) => k.toLowerCase() === name);
  return hit ? hit[1] : null;
};

/* State kept in the browser for one project (search, Bench tabs, last
 * target) is keyed by the project's id, so it stays with the project even
 * when another project later opens at the same address. */
const PROJECT_ID = (document.querySelector('meta[name="plonix-project"]') || {}).content || '';
const pkey = (key) => (PROJECT_ID && !PROJECT_ID.includes('{') ? `${key}@${PROJECT_ID}` : key);
const pstore = (key, value) => store(pkey(key), value);

/* ---------- API ---------- */

const S = {
  token: null,
  railCollapsed: store('plonix.rail') === 'collapsed',
  navMore: store('plonix.navMore') === '1',
  // The sidebar's order, the same in every project (shell.js saveNavOrder); stored here only to avoid a flash.
  navOrder: store('plonix.navOrder') || [],
  // Screens dragged in (true) or out (false) of More tools.
  navGroups: store('plonix.navGroups') || {},
  status: null,
  engineUp: true,
  view: 'traffic',
  scope: { rules: [], suggestions: [] },
  /** Named filters (is:id) from filter packs, for the filter builder and chips. */
  named: [],
  exclusions: { groups: [], asked: true },
};

async function api(path, { method = 'GET', body } = {}) {
  let resp;
  try {
    resp = await fetch(path, {
      method,
      headers: {
        Authorization: 'Bearer ' + S.token,
        'X-Plonix-Client': 'gui',
        ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}),
      },
      body: body !== undefined ? JSON.stringify(body) : undefined,
      cache: 'no-store',
    });
  } catch (e) {
    throw new ApiError(0, 'engine_down', 'The Plonix engine is not reachable. Start it with `plonix ui`.');
  }
  let data = null;
  try {
    data = await resp.json();
  } catch (_) {}
  if (resp.status === 401 && path.startsWith('/api/')) {
    signOut();
    throw new ApiError(401, 'unauthorized', 'Signed out');
  }
  if (!resp.ok) throw new ApiError(resp.status, (data && data.code) || 'error', (data && data.error) || resp.statusText, data);
  return data;
}

/* ---------- session ---------- */

async function boot() {
  applyTheme(store('plonix.theme') || 'auto');
  applyDensity(store('plonix.density') || 'dense');
  applyStyle(store('plonix.style') || 'studio');
  showTextSize(store('plonix.textSize'));
  const hash = location.hash;
  const code = hash.startsWith('#code=') ? hash.slice(6) : null;
  if (code) {
    history.replaceState(null, '', location.pathname + '#/traffic');
    try {
      const r = await fetch('/ui/session', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ code }),
      });
      const data = await r.json().catch(() => ({}));
      if (r.ok && data.token) {
        store('plonix.token', data.token);
      } else if (!store('plonix.token')) {
        return showLock(data.error);
      }
    } catch (_) {
      return showLock('The Plonix engine is not reachable.');
    }
  }
  S.token = store('plonix.token');
  if (!S.token) return showLock();
  try {
    S.status = await api('/api/status');
  } catch (e) {
    if (e.code === 'unauthorized') return;
    return showLock(e.message);
  }
  syncLook();
  addEventListener('focus', syncLook);
  // The demo ships its Bench experiments with the project, in the same place.
  await loadBenchTabs();
  const v = (location.hash.match(/^#\/(\w+)/) || [])[1];
  if (VIEWS[v]) S.view = v;
  if (LENS_WINDOW) {
    document.documentElement.classList.add('lenswin');
    S.view = 'traffic';
  }
  renderShell();
  poll();
  if (LENS_WINDOW) return openInspector(LENS_WINDOW);
  starOpen();
  whatsNewOpen();
  if (S.status.demo && !pstore('plonix.demoTourSeen')) autoTour();
}

/** Offers the walkthrough the first time the demo opens, once any
 * first-launch question has been answered. */
function autoTour() {
  if ($('.modal')) return setTimeout(autoTour, 400);
  if (!pstore('plonix.demoTourSeen') && !TOUR.el) startTour();
}

function signOut(message) {
  store('plonix.token', null);
  S.token = null;
  showLock(message || 'This session has ended.');
}

function showLock(message) {
  clearTimeout(S.pollTimer);
  closeModal();
  clear(
    $('#app'),
    h(
      'div',
      { class: 'lock' },
      h(
        'div',
        { class: 'mcard' },
        h('img', { src: '/ui/icon.svg', alt: '' }),
        h('h1', { text: IN_APP ? 'Reopen Plonix' : 'Open Plonix from your terminal' }),
        message ? h('p', { text: message }) : null,
        IN_APP
          ? h('p', { text: 'Quit Plonix and open it again to reconnect to the capture engine.' })
          : [
              h('p', { text: 'For your safety this page only opens through a one-time link. Run:' }),
              h('pre', { text: 'plonix ui' }),
              h('p', { class: 'muted', text: 'or `plonix open <target>` to start capturing and open this window in one step.' }),
            ],
      ),
    ),
  );
}

/* ---------- the demo project ---------- */


/** A strip that says what the demo is, with the walkthrough as its one action. */
function demoBar() {
  const bar = h(
    'div',
    { class: 'demobar' },
    h('span', null, h('b', { text: 'Demo project. ' }), 'Brightcart, a made-up shop, captured ahead of time. Nothing here reaches the internet.'),
    h('span', { class: 'tour' }, h('button', { class: 'btn sm primary', text: 'Take the tour', title: 'A walk through every part of Plonix, with live examples  (about ten minutes; leave whenever you like)', onclick: () => startTour() })),
    h('button', {
      class: 'iconbtn x',
      title: 'Hide this strip until the demo opens again',
      text: '✕',
      onclick: () => {
        // Hidden for this window only: the strip holds the only Take the tour
        // button, so hiding it for good would leave no way back to the tour.
        S.demoBarHidden = true;
        bar.remove();
      },
    }),
  );
  return bar;
}

/** The demo's filters overview: views of its traffic, each one click away,
 * and the search language at a glance. */
async function filterTour() {
  let views = [];
  try {
    views = (await api('/api/views/filter_tour')).views || [];
  } catch (_) {}
  const chip = (f) => {
    const { key, value } = filterLabel(f.term);
    return h('span', { class: 'fchip ' + f.mode }, h('span', { class: 'fbody' }, h('span', { class: 'fmode', text: f.mode === 'include' ? '+' : '−' }), key ? h('span', { class: 'fk', text: key }) : null, h('span', { class: 'fv', text: value })), h('span', { class: 'fpad' }));
  };
  const apply = (v) => {
    closeModal();
    T.filters = v.filters.map((f) => ({ ...f }));
    T.text = '';
    T.viewLoaded = true;
    if (S.view === 'traffic') {
      const q = $('#q');
      if (q) q.value = '';
      filtersChanged();
    } else {
      saveTrafficView();
      go('traffic');
    }
    toast(v.title + ': ' + v.why);
  };
  const rows = views.map((v) => {
    const n = h('span', { class: 'n muted' });
    api('/api/traffic?limit=0&q=' + encodeURIComponent(queryFor(v.filters, '')))
      .then((r) => (n.textContent = r.total + ' requests'))
      .catch(() => {});
    return h(
      'div',
      { class: 'ftour-row' },
      h('div', { class: 'ftour-main' }, h('b', { text: v.title }), h('span', { class: 'muted', text: v.why }), h('span', { class: 'fgroup' }, v.filters.map(chip))),
      n,
      h('button', { class: 'btn sm', text: 'Apply', onclick: () => apply(v) }),
    );
  });
  const lang = [
    ['host:api.example.com', 'a host and its subdomains (globs: host:*.cdn.*)'],
    ['-host:a.com,b.com', 'a leading minus hides; a comma list matches any value'],
    ['status:4xx,5xx', 'status classes or codes; status:none for no response'],
    ['method:POST', 'request method'],
    ['path:/api', 'path prefix (globs: path:*admin*)'],
    ['ext:js  mime:json', 'file extension, response type'],
    ['ip:10.0.', 'server IP address, or a range ending in a dot'],
    ['kind:static', 'images, fonts, styles, scripts and media'],
    ['scope:in  source:replay', 'in scope or not; captured or sent from the Bench'],
    ['is:auth', 'a named filter from a filter pack (see + Filter)'],
    ['"set-cookie: sid"', 'anything else is full text: URLs, headers, bodies'],
  ];
  const m = modal(
    'Filters',
    [
      h('p', { class: 'muted', text: 'Filters narrow the traffic list. Each is a chip: + chips show only what matches, − chips hide it. Click a chip to flip it. Add them with + Filter, from the suggested chips under the search box, from a row’s right-click menu, or by typing a term such as host:api.example.com and pressing Enter. They are saved with the project.' }),
      h('div', { class: 'ftour' }, rows.length ? rows : h('p', { class: 'muted', text: 'No examples in this project.' })),
      h('h4', { class: 'ftour-h', text: 'The search language' }),
      h('div', { class: 'ftour-lang' }, lang.map(([q, what]) => [h('code', { text: q }), h('span', { class: 'muted', text: what })])),
    ],
    [h('button', { class: 'btn', text: 'Clear filters', onclick: () => (closeModal(), clearFilters(), go('traffic')) }), h('button', { class: 'btn primary', text: 'Done', onclick: closeModal })],
  );
  m.el.querySelector('.mcard').classList.add('wide');
}

/* ---------- the demo walkthrough ---------- */

/** A guided walk through every part of Plonix, over the demo's own data.
 * Each step opens a screen and rings the part it talks about; a step whose
 * part isn't on screen still shows its card, just without the ring. */
const TOUR_STEPS = [
  {
    title: 'Welcome to the Plonix demo',
    text: 'Brightcart is a made-up shop whose traffic was captured ahead of time. This walk stops on each part of Plonix, about ten minutes in all. Where you see Test now!, press it to watch that part work for real on the demo. Use the arrow keys or the buttons, and leave whenever you like.',
    view: 'traffic',
  },
  {
    view: 'traffic',
    target: '#searchbox',
    title: 'Traffic',
    test: 'traffic',
    text: 'Every request your browser makes through Plonix lands here, live. Search any text, or type a filter such as host:, status:, path: or method: and press Enter.',
  },
  {
    view: 'traffic',
    target: '#chips',
    title: 'Filters',
    test: 'filters',
    text: 'Filters are chips: + shows only what matches, − hides it. The Suggested chips come from this traffic, so the useful ones are a click away. Filters are saved with the project.',
    action: { label: 'See ready-made filters', run: () => filterTour() },
  },
  {
    view: 'traffic',
    target: '#groupseg',
    title: 'Grouping',
    test: 'grouping',
    text: 'The same request sent several times in a row folds into one ×N row with its time span. Switch between Grouped and Every request here, or click a folded row to unfold it in place.',
  },
  {
    view: 'traffic',
    target: '#pathseg',
    title: 'Short paths',
    test: 'shortpath',
    text: 'Long paths full of ids and tokens are hard to scan. Short path folds them into {id} and {token}, as the Map does, and keeps the last part of each path in view. Hover a row for the full path.',
  },
  {
    view: 'traffic',
    target: '.ttable thead',
    title: 'More columns',
    test: 'columns',
    text: 'Right-click any column title to choose the columns you want. The server’s IP address starts hidden; switch it on here, filter by it with ip:, or right-click a row to show only or hide its address.',
  },
  {
    view: 'traffic',
    prep: async () => {
      const r = await api('/api/traffic?limit=1&q=' + encodeURIComponent('path:/v1/orders/1042 mime:json'));
      if (r.items.length) await openInspector(r.items[0].id);
    },
    target: '#inspector',
    title: 'Lens',
    test: 'lens',
    text: 'Lens shows the request and response, and points out what matters in them: tokens, emails and card numbers in this order. Select any text in it to decode it, find it in other traffic or ask Claude about it.',
  },
  {
    view: 'traffic',
    prep: tourHomePage,
    target: ['.showbrowser', '#inspector'],
    title: 'Show in browser',
    test: 'showbrowser',
    text: 'A response is easier to judge as a page. Show in browser opens it in the capture browser at its own address, with Plonix answering that one visit from the record, so a stored page or a Bench result renders with its styles, scripts and cookies, even a response to a POST. Links and reloads go to the live site. It is on every response in the Lens and the Bench, and in the Traffic right-click menu.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('path:/v1/orders/1042 mime:json'),
    target: ['.lenssugg:not([hidden])', '#inspector'],
    title: 'Mind Reader',
    test: 'suggestions',
    text: 'Mind Reader reads the request on screen and offers the next steps that fit it, as chips under the Lens header and in the right-click menu in Traffic. Nothing is sent until you click, and anything that sends stays in scope. The next stops show each one.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('path:/v1/orders/1042 mime:json'),
    target: [() => mindChip(/across users/), '.lenssugg:not([hidden])', '#inspector'],
    title: 'Check this id across users',
    test: 'mrid',
    text: 'An order number in the path is the “could I read someone else’s?” question. One click replays this request as every saved user and once signed out, and lines up who got the record.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('host:auth.brightcart-id.example method:POST path:/login'),
    target: [() => mindChip(/save login/i), '.lenssugg:not([hidden])', '#inspector'],
    title: 'Save login as a user',
    test: 'mrlogin',
    text: 'This sign-in handed back a session cookie. Save it as a user and it is ready in the Bench “As…” box, the Act as menu and the Access check, without copying a cookie by hand.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('host:www.brightcart.example path:/search'),
    target: [() => mindChip(/reflected/i), '.lenssugg:not([hidden])', '#inspector'],
    title: 'Reflected value → Bench',
    test: 'mrreflect',
    text: 'The search words come straight back in the page. Mind Reader opens the request on the Bench with that value marked, ready to vary and compare how the page changes.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('host:www.brightcart.example path:/login'),
    target: [() => mindChip(/redirect/i), '.lenssugg:not([hidden])', '#inspector'],
    title: 'Trace this redirect',
    test: 'mrredirect',
    text: 'A “next” parameter tells the server where to send you afterwards. Mind Reader opens it on the Bench with “next” marked, so you can point it somewhere else and see where the server really goes.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('path:/v1/wishlist'),
    target: [() => mindChip(/cors/i), '.lenssugg:not([hidden])', '#inspector'],
    title: '+ Finding: open CORS policy',
    test: 'mrcors',
    text: 'This response lets any site read it while allowing the user’s cookies, a header pair that is easy to miss. Mind Reader drafts the finding with this request as evidence.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('status:500'),
    target: [() => mindChip(/find others/i), '.lenssugg:not([hidden])', '#inspector'],
    title: 'Find others like this',
    test: 'mrothers',
    text: 'One error with a stack trace is rarely alone. One click shows every error like it from this host in Traffic.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('path:/v1/products category=new status:200'),
    target: [() => mindChip(/hidden inputs/i), '.lenssugg:not([hidden])', '#inspector'],
    title: 'Hidden inputs',
    test: 'hidden',
    text: 'Endpoints often read more than the app sends: a debug flag, a role, a header a proxy trusts. Hidden inputs sends copies of this request with batches of likely names in the query, body, headers and cookies, and keeps the ones that change the answer.',
  },
  {
    view: 'traffic',
    prep: () => tourLens('path:/v1/orders/1042 mime:json'),
    target: ['#inspector .lenshead', '#inspector'],
    title: 'Ask Claude',
    test: 'ask',
    text: 'Ask Claude Code about any request, finding or host. You see exactly what it gets before anything is sent, and the answer comes back here with what it was based on.',
  },
  {
    view: 'scope',
    target: ['#scopebody .card.sugg', '#scopebody'],
    title: 'Scope',
    test: 'scope',
    text: 'As you browse, Plonix spots domains that belong to your target and shows why. You accept or reject each one, and anything that sends requests stays inside what you accepted.',
  },
  {
    view: 'map',
    target: ['#hostlist', '#main .view'],
    title: 'Map',
    test: 'map',
    text: 'Every in-scope host, with the endpoints, parameters and technologies Plonix learned from the traffic. Order the list as you like and hide hosts you are done with. Click any endpoint to see its requests in place.',
  },
  {
    view: 'map',
    prep: () => {
      M.sel = 'api.brightcart.example';
      M.scriptsOpen = M.sel;
      store('plonix.map.scripts', null);
    },
    target: ['#hostdetail .scriptsec', '#main .view'],
    title: 'Found in scripts',
    test: 'mapscripts',
    text: 'With the js-endpoints extension on (Store), Plonix reads the app’s JavaScript as you browse and lists the API paths the code calls under the host they belong to, marked Not visited until your traffic reaches them. Each one opens on the Bench in a click.',
  },
  {
    view: 'bench',
    target: ['.reqbar', '#main .view'],
    title: 'Bench',
    test: 'bench',
    text: `Each tab is an experiment: edit a request, send it, branch it and compare the responses. The demo comes with three ready-made experiments. ${MOD_KEY}B sends the selected request here from anywhere, and on the Bench copies the open request into a new tab.`,
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i >= 0) (R.active = i), (R.tabs[i].panel = 'send');
    },
    target: ['.rsplit > .rcol:first-child', '#main .view'],
    title: 'Tidy requests',
    test: 'tidy',
    text: 'Tidy reads the request for you: a sign-in token shows whose it is, as JWT of Maya, Base64 values show decoded, and the headers every browser adds fold into one line. Click a token to see its claims, edit it or swap in another user’s. Raw shows every byte, and Send always sends the real values.',
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i >= 0) R.active = i;
    },
    target: ['#attempts', '#main .view'],
    title: 'Attempts',
    test: 'attempts',
    text: `Every send in an experiment is an attempt, lined up above the request and labelled by what it changed. Click one, or press ‹ and › (${MOD_KEY}[ and ${MOD_KEY}]), to bring back its request and its response together. Edits you have not sent wait under Unsent edit, and ${MOD_KEY}⇧[ and ${MOD_KEY}⇧] move between experiment tabs.`,
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i >= 0) R.active = i;
    },
    target: ['.rtabs', '#main .view'],
    title: 'Name your tabs',
    test: 'renameTab',
    text: 'Double-click a tab to give it a name of your own, like IDOR test, or press F2. Right-click a tab to rename, duplicate or close it.',
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Unsigned admin token');
      if (i >= 0) (R.active = i), (R.tabs[i].panel = 'send');
    },
    target: ['.reqbar', '#main .view'],
    title: 'GET ⇄ POST',
    test: 'swap',
    text: `⇄ beside the method moves the request’s parameters between the URL and the body in one click: a GET to …/orders?limit=10 becomes a POST with limit=10 as its form body and the Content-Type to match. ▾ picks a JSON or XML body instead. Press ⇄ again, or ${ON_WINDOWS ? 'Ctrl+Shift+M' : '⇧⌘M'}, and the request is back exactly as it was.`,
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i >= 0) (R.active = i), (R.tabs[i].panel = 'send');
    },
    target: ['.rsplit > .rcol:first-child', '#main .view'],
    title: 'Encode on send',
    test: 'liveEnc',
    text: 'Select text in the request, click Encode ▾ and pick an encoding under Encode on send. It stays readable here as «base64:like this» and goes out encoded. Marks nest, and work in every request of a run.',
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Redeem gift card');
      if (i >= 0) (R.active = i), (R.tabs[i].panel = 'send');
    },
    target: ['#togetherbtn', '.reqbar', '#main .view'],
    title: 'Send together',
    test: 'race',
    text: '⇉ beside Send sends copies of the request that reach the server at the same moment. A gift card that should pay out once, redeemed by ten copies at once, shows whether the check and the update can be squeezed apart.',
  },
  {
    view: 'traffic',
    target: ['#main .view'],
    title: 'Request smuggling',
    test: 'smuggling',
    text: 'Right-click a request and choose Check request smuggling. Probes whose two length headers disagree leave a back end waiting when it reads the length differently from the front end, and the wait gives it away. Nothing is smuggled.',
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i >= 0) R.active = i;
    },
    target: ['.hist', '#main .view'],
    title: 'Compare',
    test: 'compare',
    text: 'Every send is kept in the tab’s history. Tick any two and Compare puts them side by side, with the lines that differ marked, for the response or the request.',
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => (x.url || '').includes(MARK));
      if (i >= 0) R.active = i;
    },
    target: ['.runconf', '#main .view'],
    title: 'Fuzz',
    test: 'run',
    text: 'Switch the Bench to Fuzz, mark a value with • and Plonix sends the request once per value, with a sensible list picked for you. Here it walks the order id through nearby numbers so you can spot orders that aren’t yours.',
  },
  {
    view: 'bench',
    prep: () => {
      const i = R.tabs.findIndex((x) => (x.url || '').includes(MARK));
      if (i >= 0) R.active = i;
    },
    target: ['.runcard', '.runconf', '#main .view'],
    title: 'Your own lists',
    test: 'mylists',
    text: 'Bring your own wordlist: ⇪ Upload, or drop a .txt file on the card, and it is saved to your lists for every project. ✦ Make with Claude writes a list from a sentence, fitted to this request, for you to check and edit. Settings › Payload lists renames or deletes them.',
  },
  {
    view: 'users',
    prep: () => (US.sel = 'dana'),
    target: ['.uscookies', '#main .view'],
    title: 'Users',
    test: 'sameuser',
    text: 'The people you test as, each with their cookies and headers. Edit a value, expire a cookie to stop sending it, or paste a fresh Cookie header. Cookies the server sets for a user are kept here, so the session stays current. Open a browser as Dana to get a window of her own, where you can sign in as her without signing out anywhere else.',
  },
  {
    view: 'users',
    prep: () => (US.pickFound = 'maya'),
    target: ['.fdetail .ussec', '#main .view'],
    title: 'Users found in traffic',
    test: 'foundusers',
    text: 'Plonix reads the sessions in your traffic and works out whose they are. Maya’s browser used a cookie for the shop, a bearer token for the API and another token for the seller back office under /v2/seller. Keep them with Maya in one click: each token goes only to its own part of the app. Sam, a colleague who used the same browser, shows up as a new user to save.',
  },
  {
    view: 'users',
    prep: () => (US.sel = 'ari'),
    target: ['.usstate', '#main .view'],
    title: 'Is a user still signed in?',
    test: 'userstate',
    text: 'Each user shows whether its session still works and what it may do: the expiry its tokens and cookies state, the roles and scopes they carry, and how the server answered requests sent as that user. Ari’s admin token says it ran out days ago. Where nothing says, Plonix tells you it can’t tell, and Check now asks the server once.',
  },
  {
    view: 'users',
    target: '#actas',
    title: 'Act as a user',
    test: 'actas',
    text: 'Pick who you are from the title bar. Your browser, the Bench and Scans then send as that user to in-scope hosts, so you can click around as Dana and compare with Maya. Switching sends nothing by itself.',
  },
  {
    view: 'access',
    target: ['#main .view .accard', '#main .view .acpane', '#main .view'],
    title: 'Access check',
    text: 'Pick a host, or rows in Traffic, and the Access check replays each request as every saved user and once signed out, side by side. A customer who gets the admin’s answer stands out at the top. Only requests that read are replayed unless you tick otherwise.',
  },
  {
    view: 'graphql',
    prep: () => ((GQ.tab = 'ops'), (GQ.sel = null), (GQ.filter = '')),
    target: ['#gqllist', '#main .view'],
    title: 'GraphQL',
    test: 'graphql',
    text: 'Every GraphQL query and mutation your traffic carried, with who sent each one. Load the schema and Plonix marks where to look first: operations nobody was seen calling, sensitive fields, and arguments that take an id. Build query opens any of them on the Bench, where the query autocompletes from the schema.',
  },
  {
    view: 'graphql',
    prep: () => ((GQ.tab = 'access'), (GQ.sel = null), (GQ.filter = '')),
    target: ['#gqllist .gqlac', '#gqllist', '#main .view'],
    title: 'Who may run what',
    test: 'gqlaccess',
    text: 'The Access tab sends every operation again as each saved user and signed out, and reads each answer: data, or an error. An order someone looked up by its id is also sent as everyone else, and operations nobody called are tried as the user with the fewest rights. Only queries go out unless you tick mutations.',
  },
  {
    view: 'saml',
    prep: () => ((SA.tab = 'message'), (SA.view = 'pretty'), (SA.report = null)),
    target: ['#samldetail .samlfacts', '#samldetail', '#main .view'],
    title: 'SAML',
    test: 'saml',
    text: 'Every single sign-on message in your traffic, decoded: who it signs in, for which app, and whether its signatures hold. Edit one and open it on the Bench, or let Checks send changed copies and see which ones the app takes.',
  },
  {
    view: 'mobile',
    target: ['#mbdevice', '#main .view'],
    title: 'Mobile',
    test: 'mobile',
    text: 'Testing an Android or iPhone app? One button gets a device ready: Plonix downloads an emulator the first time, sends its traffic here, trusts the Plonix certificate and puts Frida on it. Install the app, open it with Frida to switch certificate pinning off, and read its checks, files and log.',
  },
  {
    view: 'tokens',
    prep: () => ((TK.tab = 'token'), (TK.report = null)),
    target: ['#tkdetail .samlfacts', '#tkdetail', '#main .view'],
    title: 'Tokens',
    test: 'tokens',
    text: 'Every JSON web token in your traffic, decoded: whose it is and when it runs out. Edit a claim and sign it again, guess a weak secret here on your computer, or let Checks send changed copies and see which ones the app takes.',
  },
  {
    view: 'libraries',
    prep: () => (LB.sel = null),
    target: ['#lbdetail .lbissues', '#lbdetail', '#main .view'],
    title: 'Libraries',
    test: 'libraries',
    text: 'Every JavaScript library Plonix recognises in the scripts you captured, with its version and the known issues of that version, worst first. Nothing is sent: it reads what is already recorded.',
  },
  {
    view: 'callbacks',
    target: ['#main .view .cbinstall', '#main .view .toolbar', '#main .view'],
    title: 'Callbacks',
    text: 'Some flaws only show when the server calls out: a webhook, an image fetch, an email. Callbacks gives you a host to put in a request and lists everything that later reaches it. Plonix downloads the small helper it needs the first time, then Start listening.',
  },
  // Windows apps reads Windows itself, so the walk stops on it on Windows only.
  ...(ON_WINDOWS
    ? [
        {
          view: 'winapps',
          prep: () => ((WA.tab = 'certs'), (WA.q = ''), (WA.open = null)),
          target: ['#waseg', '#main .view'],
          title: 'Windows apps',
          test: 'winapps',
          text: 'Testing a desktop app? Pick it at the top. Process shows what it is made of, and Watch lists every file, registry key and connection it touches. Then its events, LDAP searches, SMB and named pipes, every certificate on this PC, and your domain’s certificate templates, requested in a click, no mmc.',
        },
        {
          view: 'domain',
          prep: () => ((DM.tab = 'overview'), (DM.q = '')),
          target: ['#dmseg', '#main .view'],
          title: 'Domain',
          test: 'domain',
          text: 'On a PC in a domain? Domain reads it as you: policy and trusts, your groups, accounts worth a look, shares you can open, certificate templates and any LDAP search. One click saves what you find.',
        },
      ]
    : []),
  {
    view: 'findings',
    target: ['#findbody > .finding', '#findbody'],
    title: 'Findings',
    test: 'report',
    text: 'Write up what you found, each finding tied to the requests that prove it, then export the lot as a report.',
  },
  {
    view: 'scans',
    target: ['#scanbody .scansug', '#scanbody'],
    title: 'Scans',
    test: 'scan',
    text: 'Plonix lists what it sees in an in-scope host and recommends checks that fit it. You pick the checks and press Run; nothing scans on its own. Quick runs the low-volume passive and safe checks, Thorough adds active probes per endpoint, and the bar shows how many requests a pick will send. Afterwards every request the scan sent is listed here, ready to open.',
  },
  {
    view: 'scans',
    prep: () => {
      SC.host = 'www.brightcart.example';
      SC.focus = { mode: 'path', method: 'GET', path: '/search', label: '', categories: null, title: 'GET /search', note: '' };
      SC.suggest = null;
      SC.report = null;
    },
    target: ['#scanbody .scansug', '#scanbody'],
    title: 'More checks',
    test: 'morechecks',
    text: 'Thorough scans also try each parameter an endpoint takes: is it worked out as a template, code or a shell command, does it read files, break the database, split headers, steer a redirect or come back as markup. Every probe is harmless, such as arithmetic or a marker.',
  },
  {
    view: 'rules',
    target: ['.rllist', '#main .view'],
    title: 'Rules',
    test: 'rules',
    text: 'Rules change traffic as it passes: send a header on every request, change or remove one, or replace any text. Each rule says where it applies (your browser, the Bench, Scans) and can have a condition, written like a Traffic search.',
  },
  {
    view: 'rules',
    prep: () => {
      ruleDialog({ pattern: 'X-Bug-Bounty', replace: 'brightcart-researcher' });
      // Shown, not for typing yet: the walk's keys and buttons stay in charge.
      $('.modal').classList.add('tourmodal');
      document.activeElement.blur();
    },
    target: '.rldialog',
    title: 'Adding a rule',
    text: 'Pick what the rule does, fill in a name and a value, and the preview shows what every request will carry. You can also right-click any header in the Lens to start a rule from it. The green pill in Traffic shows when rules are on.',
  },
  {
    view: 'market',
    target: ['#mkinds', '#main .view'],
    title: 'Market',
    test: 'market',
    text: 'Extensions, skills, filter packs and word lists, each signed and checked before it installs. Recommended for you picks what suits your kind of work; the type menu and topic chips narrow the rest down. Tools such as Saved users, the Access check and Callbacks come switched on, and can be removed or added back here.',
  },
  {
    view: 'market',
    target: '#mkinds',
    title: 'Official, Community and Your own',
    text: 'Each item says who stands behind it. Official items are reviewed by the Plonix maintainers. Community items are written by their authors and checked automatically. Your own are what you add from a GitHub repository, a folder or a file. Plonix asks before anything sensitive, and says when nobody has reviewed the code.',
    action: { label: 'Add your own', run: () => addExternal() },
  },
  {
    view: 'programs',
    target: ['#progbody', '#main .view'],
    title: 'Programs',
    text: 'Connect a bug bounty platform and follow a program: its assets become your scope, and its rules, such as rate limits and required headers, are kept for you.',
  },
  {
    view: 'agents',
    target: '#main .view > .toolbar',
    title: 'Agents',
    text: 'Let an AI agent such as Claude Code work with this project over MCP: ask about the traffic, the map and the findings, and see what each answer was based on. When Claude watches your traffic, you set how many tokens it may use a day, and Stop ends a look at once.',
  },
  {
    view: 'settings',
    prep: () => (S.settingsSection = 'agents'),
    target: '.frow[data-key="yolo"] .fmain',
    title: 'Yolo mode',
    test: 'yolo',
    text: 'When you want Claude to move faster, turn on Yolo mode: Claude Code stops asking before each Plonix tool, can send requests to in-scope hosts and read the answers, and its suggestions open on the Bench by themselves. It is off until you confirm it, a yellow Yolo mode pill shows while it is on, and hosts outside scope stay refused.',
  },
  {
    view: 'settings',
    target: '.slist .sfind',
    title: 'Search settings',
    test: 'settingssearch',
    text: 'Every setting is one search away. Type what you are after, such as socks, port or dark, and only the matching settings show, ready to change. Esc clears the search.',
  },
  {
    view: 'traffic',
    target: '#rail .nav',
    title: 'Your sidebar, your order',
    test: 'navorder',
    text: 'Drag any screen up or down to move it, even in or out of More tools. Every project uses your order, new ones too, and the number keys follow it. Right-click a screen to reset the order.',
  },
  {
    title: 'That’s the tour',
    text: 'Press Open target to capture a site of your own. The demo stays on the Start screen, where ⋯ › Start demo over puts it back as it shipped, and you can take this walk again with Take the tour in the demo strip.',
    view: 'traffic',
  },
];

/* ---- Test now: a live example for each stop ---- */

/** What a Test now example can do: wait, type like a person, press a
 * button where it can be seen, and move the ring to what it shows. Every
 * example runs on the demo's own data; its made-up hosts are answered by the
 * demo's stand-in API, so nothing reaches the internet. */
function tourKit(i) {
  const alive = () => TOUR.i === i && !!TOUR.el;
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const kit = {
    alive,
    wait,
    async until(fn, ms = 6000) {
      for (let t = 0; t < ms && alive(); t += 100) {
        const v = fn();
        if (v) return v;
        await wait(100);
      }
      return fn();
    },
    ring(target) {
      TOUR.focus = target;
      placeTour();
    },
    async type(el, text, { clear: wipe = true, ms = 40 } = {}) {
      if (!el) return;
      if (wipe) el.value = '';
      for (const ch of text) {
        if (!alive()) return;
        el.value += ch;
        el.dispatchEvent(new Event('input', { bubbles: true }));
        await wait(ms);
      }
      el.blur();
    },
    /** Glides the pointer to the middle of `el`. */
    async point(el) {
      if (!el || !alive()) return;
      el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      const m = tourMouse();
      const r = el.getBoundingClientRect();
      m.hidden = false;
      m.classList.remove('gone');
      m.style.transform = `translate(${Math.round(r.left + Math.min(r.width / 2, 40))}px, ${Math.round(r.top + r.height / 2)}px)`;
      await wait(620);
    },
    /** Points at `el` and clicks it, so the user sees where the click lands. */
    async press(el) {
      if (!el || !alive()) return;
      await kit.point(el);
      if (!alive()) return;
      const m = tourMouse();
      m.classList.add('click');
      el.classList.add('tourpress');
      await wait(260);
      m.classList.remove('click');
      el.classList.remove('tourpress');
      el.click();
      await wait(120);
    },
  };
  // Typing starts with a click into the field.
  const type = kit.type;
  kit.type = async (el, text, opts) => {
    await kit.press(el);
    await type(el, text, opts);
  };
  return kit;
}

/** The pointer a Test now example moves and clicks with, starting from the Test now button. */
function tourMouse() {
  let m = $('.tourmouse');
  if (!m) {
    m = h('div', { class: 'tourmouse', hidden: true, 'aria-hidden': 'true' });
    m.innerHTML = '<svg width="22" height="26" viewBox="0 0 22 26"><path d="M2 2 L2 21 L7 16.5 L10.5 24 L14 22.5 L10.6 15.2 L17.5 15 Z" fill="#fff" stroke="#14161c" stroke-width="1.6" stroke-linejoin="round"/></svg><span class="tmring"></span>';
    document.body.append(m);
    const b = $('.tourcard .ttest');
    const r = b ? b.getBoundingClientRect() : { left: innerWidth / 2, top: innerHeight / 2, width: 0, height: 0 };
    m.style.transform = `translate(${Math.round(r.left + r.width / 2)}px, ${Math.round(r.top + r.height / 2)}px)`;
  }
  return m;
}

function hideTourMouse(now) {
  const m = $('.tourmouse');
  if (!m) return;
  if (now) return m.remove();
  m.classList.add('gone');
  setTimeout(() => m.classList.contains('gone') && m.remove(), 900);
}

const andList = (xs) => (xs.length < 2 ? xs.join('') : xs.slice(0, -1).join(', ') + ' and ' + xs[xs.length - 1]);

/** Opens the first request matching a Traffic search in the Lens, for a tour stop. */
async function tourLens(q) {
  const r = await api('/api/traffic?limit=1&q=' + encodeURIComponent(q));
  if (r.items.length) await openInspector(r.items[0].id);
}

/** Opens the demo shop's home page in the Lens. */
async function tourHomePage() {
  const r = await api('/api/traffic?limit=20&q=' + encodeURIComponent('host:www.brightcart.example mime:html status:200'));
  const home = r.items.find((x) => x.path === '/') || r.items[0];
  if (home) await openInspector(home.id);
}

/** The Mind Reader chip under the Lens header whose label matches. */
const mindChip = (re) => [...document.querySelectorAll('.lenssugg .chip')].find((b) => re.test(b.textContent)) || null;

/** A Mind Reader Test now that presses the chip; `then` shows what it did. */
const mindTest = (re, then, undo) => ({
  run: async (t) => {
    const chip = await t.until(() => mindChip(re));
    if (!chip) return 'That suggestion is not showing; start the demo over to get its request back.';
    await t.press(chip);
    return then(t);
  },
  undo,
});

/** Removes the Bench tab a Test now opened, so the demo's experiments stay as they were. */
const dropTourTab = (n) => () => {
  if (R.tabs.length <= n) return;
  R.tabs.splice(n);
  R.active = Math.min(R.active, R.tabs.length - 1);
  saveBench();
};

/** Shows the Bench tab a Mind Reader chip just opened, with its marked value. */
async function tourBenchTab(t, before, what) {
  const tab = await t.until(() => R.tabs.length > before && R.tabs[R.tabs.length - 1]);
  if (!tab) return 'The Bench did not open.';
  TOUR.undo = dropTourTab(before);
  await t.until(() => S.view === 'bench' && $('#benchurl'));
  await t.wait(250);
  t.ring(['.reqbar', '#main .view']);
  let marked = ((tab.url || '').match(/•([^•]*)•/) || [])[1];
  for (let n = 0; marked && n < 2 && /%[0-9a-f]{2}|\+/i.test(marked); n++) {
    try {
      marked = decodeURIComponent(marked.replace(/\+/g, ' '));
    } catch (_) {
      break;
    }
  }
  return marked ? `Opened on the Bench with ${what} marked (${marked}). Change it and send, or switch to Fuzz to try a list of values.` : `Opened on the Bench, ready for you to change ${what} and send.`;
}

/** Points at a field and fills it in at once, as a paste would. */
async function tourFill(t, el, value) {
  await t.press(el);
  el.value = value;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.classList.add('tourpress');
  await t.wait(500);
  el.classList.remove('tourpress');
}

/** Puts `value` between the Bench tab's • marks, presses Send and returns what came back. */
async function tourSendMarked(t, tab, value) {
  const url = await t.until(() => $('#benchurl'));
  if (!url || !/•[^•]*•/.test(url.value)) return null;
  await tourFill(t, url, url.value.replace(/•[^•]*•/, MARK + value + MARK));
  const before = tab.cur;
  await t.press(await t.until(() => $('.reqbar .btn.primary:not([disabled])')));
  await t.until(() => tab.cur && tab.cur !== before && !$('.reqbar .btn.primary[disabled]'), 8000);
  if (!tab.cur || tab.cur === before) return null;
  await t.wait(250);
  t.ring(['.rsplit > .rcol:last-child', '#main .view']);
  return getExchange(tab.cur).catch(() => null);
}

/** Saves the finding a Mind Reader chip drafted, then shows it in Findings. */
async function tourSaveDraft(t) {
  const m = await t.until(() => $('.modal'));
  if (!m) return null;
  m.classList.add('tourmodal');
  t.ring(m.querySelector('.mcard'));
  const had = new Set((await api('/api/findings').catch(() => [])).map((f) => f.id));
  await t.wait(1200);
  const save = [...m.querySelectorAll('button')].find((b) => /^save/i.test(b.textContent.trim()));
  if (!save) return null;
  await t.press(save);
  await t.until(() => !$('.modal'));
  const made = (await api('/api/findings').catch(() => [])).find((f) => !had.has(f.id));
  if (!made) return null;
  TOUR.undo = () => api('/api/findings/' + made.id, { method: 'DELETE' }).then(refreshFindingsCount).catch(() => {});
  go('findings', true);
  const card = await t.until(() => [...document.querySelectorAll('#findbody .finding')].find((c) => ((c.querySelector('.fmeta') || {}).textContent || '').startsWith('#' + made.id + ' ')));
  if (card) {
    card.scrollIntoView({ block: 'nearest' });
    t.ring(card);
  }
  return made;
}

const TOUR_TESTS = {
  mobile: {
    run: async (t) => {
      const card = await t.until(() => $('#mbdevice'), 15000);
      if (!card) return 'Open Mobile from the sidebar, then try again.';
      await mbLoad();
      t.ring(['#mbdevice', '#main .view']);
      const st = MB.st || {};
      const a = st.android || {};
      const tools = a.tools || {};
      const live = (a.devices || []).filter((d) => d.state === 'device');
      const sims = ((st.ios && st.ios.state && st.ios.state.devices) || []).length;
      const android = !tools.supported
        ? 'This computer can’t run the Android emulator, but a phone on USB works.'
        : live.length
          ? `Android: ${live.map((d) => (d.plonix ? 'the Plonix emulator' : d.model || d.serial)).join(', ')} ${live.length === 1 ? 'is' : 'are'} connected and ready to set up.`
          : tools.adb && tools.emulator && tools.image
            ? 'Android: the emulator is set up. Press Start emulator and it gets itself ready.'
            : 'Android: nothing to install by hand. Set up Android downloads the emulator and a test phone (about 2 GB, once), then Start gets it ready.';
      const ios = st.ios && st.ios.available ? ` iPhone: Xcode is here${sims ? ` with ${sims} simulator${sims === 1 ? '' : 's'}` : ''}, so the iPhone tab works too.` : st.ios && st.ios.mac ? ' iPhone: install Xcode for the iOS Simulator.' : '';
      return android + ios;
    },
  },
  domain: {
    run: async (t) => {
      const tab = await t.until(() => $('#dmtab-overview'));
      if (!tab) return 'Open Domain from the sidebar, then try again.';
      await t.press(tab);
      const done = await t.until(() => $('#dmbody .wafacts') || $('#dmbody .rerr'), 60000);
      t.ring(['#dmbody', '#main .view']);
      if (!done || done.classList.contains('rerr')) return (done && done.textContent) || 'The domain did not answer in time.';
      return 'Read your domain as you: its controllers, policy and trusts. Accounts and Shares show what your account can reach.';
    },
  },
  winapps: {
    run: async (t) => {
      const tab = await t.until(() => $('#watab-certs'));
      if (!tab) return 'Open Windows apps from the sidebar, then try again.';
      await t.press(tab);
      const table = await t.until(() => $('#wabody .wacerts') || $('#wabody .rerr'), 30000);
      t.ring(['#wabody', '#main .view']);
      if (!table || table.classList.contains('rerr')) return (table && table.textContent) || 'Windows did not answer in time.';
      const n = $('#wabody .wseg button.on');
      return `Read your and this PC’s certificate stores straight from Windows: ${n ? n.textContent.replace(/\s+(\d+)$/, ': $1') : 'listed here'}. Click one for its details, or save it as .pem.`;
    },
  },
  showbrowser: {
    run: async (t) => {
      const btn = await t.until(() => $('#inspector .showbrowser'));
      if (!btn) return 'Pick a request with a response in Traffic, then try again.';
      t.ring('#inspector .showbrowser');
      await t.wait(500);
      const r = await showInBrowser(T.sel);
      if (!r.ok) return r.message || 'The browser did not open this time.';
      return 'The shop’s home page opened in the capture browser, at www.brightcart.example, straight from the record. The demo shop is made up, so its styles and pictures don’t load; on a real site they do, through Traffic.';
    },
  },
  mrid: mindTest(/across users/, async (t) => {
    const btn = await t.until(() => $('#main .acpane .btn.primary:not([disabled])'));
    if (!btn) return 'The Access check did not open.';
    t.ring('#main .view');
    await t.press(btn);
    await t.until(() => AC.report || AC.err, 15000);
    await t.wait(200);
    t.ring(['#main .actable', '#main .view']);
    if (!AC.report) return AC.err || 'The check did not finish.';
    const ok = AC.report.identities.filter((id) => AC.report.rows[0].cells.some((c) => c.identity === id.id && okStatus(c.status)));
    return `Replayed Maya’s order ${andList(AC.report.identities.map((x) => (x.anon ? 'signed out' : 'as ' + x.label.replace(/\s*\(.*\)$/, ''))))}. ${ok.length === AC.report.identities.length ? 'Every one of them got it, even signed out, so it is flagged.' : `${plural(ok.length, 'identity', 'identities')} got it.`}`;
  }),
  mrlogin: (() => {
    let had = null;
    return {
      run: async (t) => {
        await loadUsers(true);
        had = new Set(S.users.map((u) => u.id));
        const chip = await t.until(() => mindChip(/save login/i));
        if (!chip) return 'That suggestion is not showing; start the demo over to get its request back.';
        await t.press(chip);
        const fresh = await t.until(() => (S.users || []).find((u) => !had.has(u.id) && u.id));
        if (!fresh) return 'The user was not saved.';
        await t.until(() => S.view === 'users' && $('#main .view'));
        await t.wait(300);
        t.ring(['.uscookies', '#main .view']);
        return `Saved “${fresh.name}” with the session cookie this sign-in set. Pick ${fresh.name} in the Bench “As…” box or the Act as menu, and requests go out as them.`;
      },
      undo: () => {
        if (!had || !S.users) return;
        const keep = S.users.filter((u) => had.has(u.id));
        had = null;
        if (keep.length === S.users.length) return;
        S.users = keep;
        US.sel = null;
        saveUsers().catch(() => {});
      },
    };
  })(),
  mrreflect: (() => {
    let before = 0;
    return {
      run: async (t) => {
        before = R.tabs.length;
        const chip = await t.until(() => mindChip(/reflected/i));
        if (!chip) return 'That suggestion is not showing; start the demo over to get its request back.';
        await t.press(chip);
        const opened = await tourBenchTab(t, before, 'the search words');
        const tab = R.tabs.length > before ? R.tabs[R.tabs.length - 1] : null;
        const mark = 'plonix-7f3a';
        const ex = tab && (await tourSendMarked(t, tab, mark));
        if (!ex) return opened;
        const n = (ex.resp_text || '').split(mark).length - 1;
        return n
          ? `Sent the search again with ${mark} in place of “trail running”: it came back ${plural(n, 'time')} in the page, written as typed. Whatever goes in q lands in the page, so this is the place to check how it handles special characters.`
          : `Sent the search again with ${mark} in place of “trail running”, and this time it did not come back in the page.`;
      },
    };
  })(),
  mrredirect: (() => {
    let before = 0;
    return {
      run: async (t) => {
        before = R.tabs.length;
        const chip = await t.until(() => mindChip(/redirect/i));
        if (!chip) return 'That suggestion is not showing; start the demo over to get its request back.';
        await t.press(chip);
        const opened = await tourBenchTab(t, before, 'where “next” points');
        const tab = R.tabs.length > before ? R.tabs[R.tabs.length - 1] : null;
        const away = 'https://elsewhere.example/';
        const ex = tab && (await tourSendMarked(t, tab, away));
        if (!ex) return opened;
        const loc = header(ex.resp_headers, 'location');
        return loc === away
          ? `Sent it with next pointing at ${away}: the shop answered ${ex.status} and sent the browser straight there. It follows next to any site, which is worth a finding.`
          : `Sent it with next pointing at ${away}: the shop answered ${ex.status}${loc ? ' and sent the browser to ' + loc : ''}, so it keeps visitors on its own pages.`;
      },
    };
  })(),
  mrcors: mindTest(/cors/i, async (t) => {
    const made = await tourSaveDraft(t);
    if (!made) return 'The finding did not open.';
    return `Mind Reader drafted it, Save recorded it: finding #${made.id}, “${made.title}”, ${made.severity}, with why it matters and this request as evidence. Edit it here any time, or let Claude write it up.`;
  }),
  hidden: {
    run: async (t) => {
      const chip = await t.until(() => mindChip(/hidden inputs/i));
      if (!chip) return 'That suggestion is not showing; start the demo over to get its request back.';
      await t.press(chip);
      const go = await t.until(() => $('.modal .mf .btn.primary'));
      if (!go) return 'The Hidden inputs dialog did not open.';
      await t.wait(400);
      await t.press(go);
      const done = await t.until(() => $('.modal .hisum') || $('.modal .hiout .err'), 30000);
      if (!done || !$('.modal .hisum')) return (done && done.textContent) || 'The search did not finish.';
      const names = [...document.querySelectorAll('.modal .hitable tbody tr')].map((tr) => tr.children[1].textContent);
      t.ring(['.modal .hitable', '.modal .hiout']);
      if (!names.length) return 'Nothing changed the answer here. Try it on your own app.';
      return `The catalog reads ${andList(names.map((n) => '“' + n + '”'))}, which the shop never sends. Open one on the Bench to see what it does, or add it to Findings.`;
    },
    undo: async () => closeModal(),
  },
  mrothers: (() => {
    let saved = null;
    return {
      run: async (t) => {
        saved = { filters: T.filters.map((f) => ({ ...f })), text: T.text };
        const chip = await t.until(() => mindChip(/find others/i));
        if (!chip) return 'That suggestion is not showing; start the demo over to get its request back.';
        const host = T.sel ? ((await getExchange(T.sel).catch(() => null)) || {}).host : null;
        await t.press(chip);
        await t.wait(700);
        t.ring(['#chips', '#tablewrap']);
        const r = await api('/api/traffic?limit=200&q=' + encodeURIComponent(queryFor(T.filters, T.text))).catch(() => ({ items: [], total: 0 }));
        const paths = new Set(r.items.map((x) => x.path));
        return `Traffic now shows every server error from ${host || 'this host'}: ${plural(r.total, 'request')} across ${plural(paths.size, 'endpoint')}, failing with the same trace. One leaked error led to the rest.`;
      },
      undo: () => {
        if (!saved) return;
        T.filters = saved.filters;
        T.text = saved.text;
        saved = null;
        if (S.view === 'traffic') filtersChanged();
        else saveTrafficView();
      },
    };
  })(),
  traffic: {
    run: async (t) => {
      await t.type($('#q'), 'usr_8f2c41');
      await t.wait(700);
      t.ring('#tablewrap');
      const n = (($('#tcount') || {}).textContent || '').trim();
      return `${n || 'These requests'} carry Maya’s user id, usr_8f2c41, somewhere in a URL, header or body. One search, across every host, as fast as you type.`;
    },
    undo: () => {
      const q = $('#q');
      if (q) q.value = '';
      T.text = '';
      saveTrafficView();
      if (S.view === 'traffic' && T.refresh) T.refresh(true);
    },
  },
  filters: {
    run: async (t) => {
      TOUR.saved = { filters: T.filters.map((f) => ({ ...f })), text: T.text };
      const filters = [{ term: 'is:auth', mode: 'include' }];
      T.filters = filters;
      T.text = '';
      const q = $('#q');
      if (q) q.value = '';
      filtersChanged();
      await t.wait(700);
      t.ring('#tablewrap');
      const r = await api('/api/traffic?limit=200&q=' + encodeURIComponent(queryFor(filters, ''))).catch(() => ({ items: [], total: 0 }));
      const hosts = new Set(r.items.map((x) => x.host));
      return `One chip, is:auth, pulls out the whole sign-in flow: ${plural(r.total, 'request')} across ${plural(hosts.size, 'host')}, from the login page to the token exchange.`;
    },
    undo: () => {
      if (!TOUR.saved) return;
      T.filters = TOUR.saved.filters;
      T.text = TOUR.saved.text;
      TOUR.saved = null;
      if (S.view === 'traffic') filtersChanged();
      else saveTrafficView();
    },
  },
  grouping: {
    run: async (t) => {
      const rowsNow = () => document.querySelectorAll('#rows tr').length;
      const seg = await t.until(() => $('#groupseg'));
      if (!seg) return 'Grouping lives in Traffic.';
      t.ring('#groupseg');
      const grouped = rowsNow();
      await t.press([...seg.querySelectorAll('button')].find((b) => /every/i.test(b.textContent)));
      await t.until(() => rowsNow() !== grouped, 2500);
      const every = rowsNow();
      t.ring('#tablewrap');
      await t.wait(900);
      await t.press([...$('#groupseg').querySelectorAll('button')].find((b) => /grouped/i.test(b.textContent)));
      await t.until(() => rowsNow() === grouped, 2500);
      const tag = await t.until(() => $('#rows .tag.alike:not(.on)'));
      if (!tag) return `Every request shows ${every} rows; Grouped folds them into ${grouped}.`;
      const id = Number(tag.closest('tr').dataset.id);
      const n = (tag.textContent.match(/\d+/) || ['2'])[0];
      await t.press(tag);
      await t.wait(250);
      const tr = $(`#rows tr[data-id="${id}"]`);
      if (tr) t.ring(tr);
      const ex = await getExchange(id).catch(() => null);
      return `Every request: ${every} rows. Grouped: ${grouped}, with repeats folded into one row. ${ex ? ex.method + ' ' + ex.path : 'This one'} was sent ${n} times in a row; one click unfolds them right underneath.`;
    },
    undo: () => {
      if (!T.group) setGrouping(true);
    },
  },
  lens: {
    run: async (t) => {
      const ex = T.sel ? await getExchange(T.sel).catch(() => null) : null;
      const auth = ex && (ex.req_headers || []).find(([k]) => /^authorization$/i.test(k));
      const tok = auth && auth[1].replace(/^Bearer\s+/i, '');
      const slot = $('#inspector .selslot');
      if (!tok || !slot) return 'Select any text in the Lens to decode it.';
      t.ring(slot.parentElement);
      decodeSelection(slot.parentElement, tok);
      await t.wait(200);
      t.ring($('#inspector .spotdetail') || slot.parentElement);
      const it = genericDecode(tok);
      const p = (it.jwt && it.jwt.payload) || {};
      const who = [p.sub && 'user ' + p.sub, p.role && 'role ' + p.role, p.exp && 'expires ' + new Date(p.exp * 1000).toLocaleDateString()].filter(Boolean).join(', ');
      return `The bearer token, decoded in place: ${who || 'its claims and header'}. Select any value in a request or response to do the same.`;
    },
    undo: () => document.querySelectorAll('#inspector .selslot').forEach((s) => clear(s)),
  },
  suggestions: {
    run: async (t) => {
      const chip = await t.until(() => $('.lenssugg .chip.k-warn') || $('.lenssugg .chip'));
      if (!chip) return 'No suggestions for this request.';
      const label = chip.textContent.trim();
      await t.press(chip);
      const made = await tourSaveDraft(t);
      if (!made) return label;
      return `Pressed “${label}”: Mind Reader filled in the finding, title, severity and this request as evidence, and Save recorded it as #${made.id}. From spotting it to writing it down in two clicks.`;
    },
  },
  scope: {
    run: async (t) => {
      const card = $('#scopebody .card.sugg');
      const btn = card && card.querySelector('button.primary');
      if (!btn) return 'Nothing waiting for a decision.';
      const host = (card.querySelector('.dom') || {}).textContent || 'This host';
      const why = card.querySelectorAll('.ev').length;
      await t.press(btn);
      await t.wait(600);
      t.ring(['#railsecs', '#scopebody']);
      return `${host.trim()} is now in scope, accepted on ${why ? plural(why, 'piece', 'pieces') + ' of' : 'the'} evidence Plonix found while you browsed. The Bench, Scans and every check can reach it; anything you didn’t accept stays out.`;
    },
  },
  mapscripts: {
    run: async (t) => {
      const host = 'api.brightcart.example';
      M.sel = host;
      store('plonix.map.scripts', null);
      if (typeof drawHostList === 'function') drawHostList();
      drawHostDetail();
      const sec = await t.until(() => $('#hostdetail .scriptsec'));
      if (!sec) return 'No endpoints were found in this host’s scripts.';
      sec.scrollIntoView({ block: 'start' });
      await t.wait(250);
      t.ring(sec);
      const rows = [...sec.querySelectorAll('tbody tr')];
      const todo = rows.filter((tr) => !tr.classList.contains('seen'));
      const found = `The app’s script calls ${plural(rows.length, 'endpoint')} on ${host}; ${todo.length} of them never showed up in the traffic.`;
      const row = todo.find((tr) => /admin/.test(tr.textContent)) || todo[0];
      if (!row) return found;
      await t.wait(600);
      t.ring(row);
      await t.wait(700);
      const before = R.tabs.length;
      await t.press(row.querySelector('button.btn'));
      const tab = await t.until(() => R.tabs.length > before && R.tabs[R.tabs.length - 1]);
      if (!tab) return found;
      TOUR.undo = dropTourTab(before);
      await t.until(() => S.view === 'bench' && $('.reqbar'));
      await t.wait(300);
      t.ring('.reqbar');
      return `${found} ${tab.url} is open on the Bench, ready to send when you are.`;
    },
  },
  map: {
    run: async (t) => {
      const host = 'api.brightcart.example';
      M.sel = host;
      M.specOpen = host;
      if (typeof drawHostList === 'function') drawHostList();
      drawHostDetail();
      const sec = await t.until(() => $('#hostdetail .specsec'));
      if (!sec) return 'This host has no API description.';
      sec.scrollIntoView({ block: 'center' });
      await t.wait(250);
      t.ring(sec);
      const spec = await api('/api/hosts/' + encodeURIComponent(host) + '/spec').catch(() => null);
      const todo = spec ? spec.endpoints.filter((e) => !e.visited) : [];
      const pick = todo.find((e) => e.method === 'GET' && /admin/.test(e.path)) || todo.find((e) => e.method === 'GET') || todo[0];
      const found = `Plonix found the API’s own description in the traffic: ${plural(spec ? spec.endpoints.length : 0, 'endpoint')}, ${todo.length} never visited.`;
      const row = pick && [...sec.querySelectorAll('tbody tr')].find((tr) => tr.textContent.includes(pick.path) && tr.textContent.includes(pick.method));
      if (!row) return found;
      row.scrollIntoView({ block: 'center' });
      t.ring(row);
      await t.wait(700);
      const before = R.tabs.length;
      await t.press(row.querySelector('button'));
      const tab = await t.until(() => R.tabs.length > before && R.tabs[R.tabs.length - 1]);
      if (!tab) return found;
      TOUR.undo = dropTourTab(before);
      await t.until(() => S.view === 'bench' && $('.reqbar .btn.primary:not([disabled])'));
      await t.wait(300);
      t.ring('.reqbar');
      await t.press($('.reqbar .btn.primary'));
      await t.until(() => tab.cur && !$('.reqbar .btn.primary[disabled]'), 8000);
      if (!tab.cur) return found;
      await t.wait(250);
      t.ring(['.rsplit > .rcol:last-child', '#main .view']);
      const ex = await getExchange(tab.cur).catch(() => null);
      let said = '';
      try {
        said = JSON.parse(ex.resp_text).message || '';
      } catch (_) {}
      return `${found} Opened one of them, ${pick.method} ${pick.path}, on the Bench and sent it: ${ex ? ex.status : 'no answer'}${said ? ', “' + said + '”' : ''}. The endpoint is real and was never in your traffic.`;
    },
  },
  sameuser: {
    run: async (t) => {
      if (!userById('maya') || !userById('dana')) return 'Maya and Dana are gone; start the demo over to get them back.';
      go('bench', true);
      const tab = { name: 'Who am I', method: 'GET', url: 'https://api.brightcart.example/v1/me', raw: 'Accept: application/json\nUser-Agent: Plonix\n\n', bodyB64: null, history: [], cur: null, picks: [], asUser: 'maya' };
      const was = R.active;
      R.tabs.push(tab);
      R.active = R.tabs.length - 1;
      TOUR.undo = () => {
        const i = R.tabs.indexOf(tab);
        if (i < 0) return;
        R.tabs.splice(i, 1);
        R.active = Math.min(was, R.tabs.length - 1);
        saveBench();
      };
      saveBench();
      renderBench($('#main'));
      const who = async () => {
        const send = await t.until(() => $('.reqbar .btn.primary:not([disabled])'));
        const before = tab.cur;
        await t.press(send);
        await t.until(() => tab.cur && tab.cur !== before && !$('.reqbar .btn.primary[disabled]'));
        await t.wait(250);
        t.ring(['.rsplit > .rcol:last-child', '#main .view']);
        try {
          return JSON.parse((await getExchange(tab.cur)).resp_text).name || null;
        } catch (_) {
          return null;
        }
      };
      t.ring('.reqbar');
      const first = await who();
      await t.wait(900);
      const sel = await t.until(() => $('.reqbar .assel'));
      t.ring('.reqbar');
      await t.press(sel);
      sel.value = 'dana';
      sel.dispatchEvent(new Event('change', { bubbles: true }));
      await t.wait(500);
      const second = await who();
      if (!first || !second) return 'The shop did not recognise the session; start the demo over to refresh the users’ cookies.';
      return `Sent one request as Maya, then picked Dana in the box next to Send and sent it again. The shop answered ${first}, then ${second}: each user’s cookies went with the same request, and nothing else changed.`;
    },
  },
  foundusers: (() => {
    let before = null;
    let tab = null;
    return {
      run: async (t) => {
        await loadUsers(true);
        before = JSON.parse(JSON.stringify((S.users || []).map(({ _rows, ...u }) => u)));
        const payouts = 'https://api.brightcart.example/v2/seller/payouts';
        const send = () => api('/api/send', { method: 'POST', body: { method: 'GET', url: payouts, headers: [['Accept', 'application/json']], as_user: 'maya' } }).catch(() => null);
        const was = await send();
        const add = await t.until(() => [...document.querySelectorAll('.fdetail .ushead .btn.primary')].find((b) => /maya/i.test(b.textContent)));
        if (!add) return 'Maya’s session is not in the traffic any more; start the demo over to get it back.';
        await t.press(add);
        await t.until(() => S.view === 'users' && US.sel === 'maya' && $('.usrow.hdr:not(.head)'));
        await t.wait(300);
        t.ring(['.usrow.hdr:not(.head)', '#main .view']);
        const maya = userById('maya');
        const where = ((maya && maya.scoped) || []).map((x) => x.host + (x.path || ''));
        await t.wait(1400);
        go('bench', true);
        tab = { name: 'Seller payouts', method: 'GET', url: payouts, raw: 'Accept: application/json\nUser-Agent: Plonix\n\n', bodyB64: null, history: [], cur: null, picks: [], asUser: 'maya' };
        R.tabs.push(tab);
        R.active = R.tabs.length - 1;
        saveBench();
        renderBench($('#main'));
        const sendBtn = await t.until(() => $('.reqbar .btn.primary:not([disabled])'));
        t.ring('.reqbar');
        await t.press(sendBtn);
        await t.until(() => tab.cur && !$('.reqbar .btn.primary[disabled]'));
        await t.wait(250);
        t.ring(['.rsplit > .rcol:last-child', '#main .view']);
        const now = tab.cur ? await getExchange(tab.cur).catch(() => null) : null;
        const kept = where.length ? `Kept ${plural(where.length, 'token')} with Maya, each for its own place (${andList(where)})` : 'Kept the tokens with Maya';
        return `${kept}. Then sent the seller payouts request as Maya: ${now ? now.status : 'no answer'}${was ? `, where a moment ago, with only her shop cookie, the back office answered ${was.status}` : ''}.`;
      },
      undo: () => {
        if (tab) {
          const i = R.tabs.indexOf(tab);
          if (i >= 0) {
            R.tabs.splice(i, 1);
            R.active = Math.min(R.active, R.tabs.length - 1);
            saveBench();
          }
          tab = null;
        }
        if (!before) return;
        S.users = before;
        before = null;
        saveUsers()
          .then(loadFound)
          .catch(() => {});
      },
    };
  })(),
  userstate: {
    run: async (t) => {
      if (S.view !== 'users' || US.sel !== 'ari') {
        US.sel = 'ari';
        go('users', true);
      }
      const btn = await t.until(() => [...document.querySelectorAll('.usstate .ussech .btn')].find((b) => /check now/i.test(b.textContent) && !b.disabled));
      if (!btn) return 'Ari is gone; start the demo over to get the admin user back.';
      const st = STAND.byUser.get('ari');
      t.ring('.usstate');
      await t.press(btn);
      await t.until(() => !STAND.checking && $('.usstate .usst'));
      await t.wait(300);
      t.ring(['.usstate', '#main .view']);
      const now = STAND.byUser.get('ari');
      const roles = ((now && now.grants) || []).filter((g) => g.kind === 'role').map((g) => g.value);
      const answer = now && now.refused ? `${now.refused.status}${now.refused.why ? ' “' + now.refused.why + '”' : ''}` : 'no clear answer';
      return `Sent ${st && st.probe ? answerText(st.probe) : 'one request'} as Ari, once: the shop answered ${answer}, so Ari is now marked ${now ? (STATE_LOOK[now.state] || STATE_LOOK.unknown)[0].toLowerCase() : 'unchanged'}.${roles.length ? ` The token still tells you what Ari could do: ${andList(roles)}.` : ''} Sign in again as Ari to test the admin pages.`;
    },
  },
  actas: {
    run: async (t) => {
      const pill = await t.until(() => $('#actas'));
      if (!pill) return 'Saved users is not switched on in this project.';
      await t.press(pill);
      const dana = await t.until(() => [...document.querySelectorAll('.actmenu .actitem')].find((b) => /dana/i.test(b.textContent)));
      if (!dana) return 'Dana is gone; start the demo over to get her back.';
      await t.wait(350);
      await t.press(dana);
      await t.until(() => S.acting);
      await t.wait(300);
      t.ring('#actas');
      const send = (as_user) => api('/api/send', { method: 'POST', body: { method: 'GET', url: 'https://api.brightcart.example/v1/me', headers: [['Accept', 'application/json']], as_user } });
      const who = async (as_user) => {
        try {
          return JSON.parse((await send(as_user)).resp_text).name || null;
        } catch (_) {
          return null;
        }
      };
      const [asDana, asMaya] = [await who(S.acting), await who('maya')];
      if (!asDana) return 'The shop did not recognise Dana; her session may have run out. Start the demo over to refresh it.';
      return `You are now ${asDana}. The shop’s “who am I” endpoint answers ${asDana}, where the same request as Maya answers ${asMaya || 'Maya'}. Browse, use the Bench or run a scan and it all goes out as ${asDana.split(' ')[0]}, with no logging out and back in.`;
    },
    undo: () => S.acting && api('/api/users/acting', { method: 'PUT', body: { id: null } }).then(() => ((S.acting = null), drawActing())).catch(() => {}),
  },
  yolo: {
    run: async (t) => {
      const row = await t.until(() => $('.frow[data-key="yolo"]'));
      if (!row) return 'Settings did not open.';
      const sw = row.querySelector('input');
      if (!sw.checked) {
        // Show the question it asks first, then leave it off.
        await t.press(sw);
        const cancel = await t.until(() => row.querySelector('.fconfirm .btn:not(.primary)'));
        t.ring(row.querySelector('.fconfirm'));
        await t.wait(2200);
        if (cancel) await t.press(cancel);
      }
      t.ring(row.querySelector('.fmain'));
      // Claude's requests go through the same scope check as these two.
      const tryOne = async (url) => {
        try {
          const ex = await api('/api/send', { method: 'POST', body: { method: 'GET', url, headers: [['Accept', 'application/json']] } });
          return { ok: true, status: ex.status };
        } catch (e) {
          return { ok: false, code: e.code };
        }
      };
      const inside = await tryOne('https://api.brightcart.example/v1/products');
      const outside = await tryOne('https://collector.example/upload');
      const inTxt = inside.ok ? `a request to the shop’s API went out and came back ${inside.status}` : `the shop’s API answered ${inside.code}`;
      const outTxt = outside.ok ? 'a host outside scope went out too' : 'one to collector.example, outside scope, was refused before it left';
      return `This is the question Yolo mode asks before it turns on; it stays off here. With it on, Claude’s requests pass the same check these two just did: ${inTxt}, and ${outTxt}.`;
    },
  },
  settingssearch: {
    run: async (t) => {
      const box = await t.until(() => $('.slist .ssearch'));
      if (!box) return 'Settings did not open.';
      await t.type(box, 'socks', { ms: 90 });
      await t.wait(250);
      t.ring('.spane');
      const rows = [...document.querySelectorAll('.sresults .frow:not([hidden]) .flabel')].map((l) => l.textContent);
      return rows.length ? `Typed “socks”, and only the ${plural(rows.length, 'setting')} for an upstream proxy are left. Put a socks5:// address in Upstream proxy, and this project’s traffic goes out through it.` : 'Nothing matched “socks”.';
    },
    undo: () => S.settingsUi && S.settingsUi.search(''),
  },
  navorder: {
    run: async (t) => {
      const nav = await t.until(() => $('#rail .nav button[data-v="findings"]'));
      if (!nav) return 'Findings is not in the sidebar.';
      TOUR.navBefore = [(S.navOrder || []).slice(), { ...(S.navGroups || {}) }];
      moveNav('findings', navKeys()[1]);
      await t.wait(200);
      t.ring('#rail .nav button[data-v="findings"]');
      const n = shortcutKeys().indexOf('findings') + 1;
      return `Findings moved up to second place, and ${IN_APP ? MOD_KEY : ''}${n} now opens it, in every project. Your own order comes back when you leave this stop.`;
    },
    undo: () => TOUR.navBefore && (saveNavOrder(...TOUR.navBefore), (TOUR.navBefore = null)),
  },
  rules: {
    run: async (t) => {
      const ex = await api('/api/send', { method: 'POST', body: { method: 'GET', url: 'https://api.brightcart.example/v1/orders/1042', headers: [['Accept', 'application/json']] } });
      t.ring(['.rllist', '#main .view']);
      // Only Accept was sent, so any other header was added by a rule on the way.
      const changes = (ex.req_headers || []).filter(([k]) => !/^(accept|host|content-length)$/i.test(k)).map(([k, v]) => `${k}: ${v}`);
      return `Sent a bare request from the Bench. On the way, the rules ${changes.length ? 'added ' + changes.join(', ') : 'checked it and changed nothing'}, and the request is tagged “changed” in Traffic so you always know.`;
    },
  },
  ask: {
    run: async (t) => {
      const btn = await t.until(() => [...document.querySelectorAll('#inspector button')].find((b) => /ask claude/i.test(b.textContent)));
      if (!btn) return 'Open a request in the Lens to ask about it.';
      await t.press(btn);
      const m = await t.until(() => $('.modal textarea.askq'));
      if (!m) return `Ask Claude needs Claude Code on ${THIS_COMPUTER}.`;
      $('.modal').classList.add('tourmodal');
      t.ring($('.modal .mcard'));
      await t.type(m, 'Can this token read other customers’ orders? What should I try next?', { ms: 22 });
      m.dispatchEvent(new Event('input', { bubbles: true }));
      await t.wait(500);
      const parts = document.querySelectorAll('.modal .askparts input[type=checkbox]:checked').length;
      return `Ask Claude opened on this request with your question, and shows exactly what Claude Code gets${parts ? ` (${plural(parts, 'part')}, each one you can untick)` : ''}. Press Ask Claude and the answer is written here, then kept in Agents.`;
    },
  },
  attempts: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i < 0 || R.tabs[i].history.length < 2) return 'The order lookup experiment is gone; start the demo over to get it back.';
      const tab = R.tabs[i];
      R.active = i;
      tab.panel = 'send';
      saveBench();
      renderBench($('#main'));
      await t.until(() => $('#attempts'));
      t.ring('#attempts');
      await t.wait(700);
      // Step back one attempt, as Mod+[ does.
      const before = tab.cur;
      await t.press($('#attempts .iconbtn'));
      await t.until(() => tab.cur !== before && $('#attempts'));
      await t.wait(400);
      t.ring(['#attempts', '.rsplit']);
      const k = tab.history.findIndex((e) => e.id === tab.cur);
      if (k < 0) return 'There is no earlier attempt to go back to yet. Send once more, then try again.';
      const e = tab.history[k];
      return `Attempt #${attemptNo(tab, k)} is back: ${e.req.method} ${e.req.url.replace(/^[a-z]+:\/\/[^/]+/i, '')} in the editor and its ${e.status == null ? 'error' : e.status} response beside it. Press › or ${MOD_KEY}] to step forward again.`;
    },
  },
  renameTab: {
    run: async (t) => {
      // Names a copy of the order lookup, so the demo's own tabs keep their names.
      let i = R.tabs.findIndex((x) => x.name === 'IDOR test');
      if (i < 0) {
        const o = R.tabs.findIndex((x) => x.name === 'Order lookup');
        if (o < 0) return 'The order lookup experiment is gone; start the demo over to get it back.';
        R.active = o;
        renderBench($('#main'));
        const n = R.tabs.length;
        await t.press($('.rtabs .iconbtn[aria-label="Duplicate this request"]'));
        await t.until(() => R.tabs.length > n && $('.rtab.on'));
        i = R.active;
      } else if (i !== R.active) {
        R.active = i;
        saveBench();
        renderBench($('#main'));
      }
      await t.point($('.rtab.on .nm'));
      renameBenchTab(i);
      const box = await t.until(() => $('.rtab .nmedit'));
      await t.type(box, 'IDOR test');
      await t.until(() => $('.rtab.on .nm') && R.tabs[i].name === 'IDOR test');
      t.ring('.rtab.on');
      return 'This tab is now called IDOR test, and the name stays with the project. Double-click it to change it again.';
    },
  },
  liveEnc: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i < 0) return 'The order lookup experiment is gone; start the demo over to get it back.';
      const tab = R.tabs[i];
      R.active = i;
      tab.panel = 'send';
      if (!/^X-Trace:/m.test(tab.raw)) tab.raw = 'X-Trace: «base64:tour of Plonix»\n' + tab.raw;
      saveBench();
      renderBench($('#main'));
      await t.until(() => $('#bencheditor'));
      t.ring('.rsplit > .rcol:first-child');
      await t.wait(900);
      const before = tab.cur;
      await t.press(await t.until(() => $('.reqbar .btn.primary:not([disabled])')));
      await t.until(() => tab.cur && tab.cur !== before && !$('.reqbar .btn.primary[disabled]'), 8000);
      const ex = tab.cur && tab.cur !== before ? await getExchange(tab.cur).catch(() => null) : null;
      const sent = ex && (ex.req_headers || []).find(([k]) => /^x-trace$/i.test(k));
      if (!sent) return 'The request did not go out. Press Send yourself and look at the X-Trace header in History.';
      return `It went out as X-Trace: ${sent[1]}. The editor still shows «base64:tour of Plonix», so you can keep editing it.`;
    },
    undo: () => {
      const tab = R.tabs.find((x) => x.name === 'Order lookup');
      if (tab && /^X-Trace: «base64:tour of Plonix»\n/.test(tab.raw)) {
        tab.raw = tab.raw.replace(/^X-Trace: «base64:tour of Plonix»\n/, '');
        saveBench();
        if (S.view === 'bench') renderBench($('#main'));
      }
    },
  },
  swap: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Unsigned admin token');
      if (i < 0) return 'The unsigned admin token experiment is gone; start the demo over to get it back.';
      const tab = R.tabs[i];
      R.active = i;
      tab.panel = 'send';
      saveBench();
      renderBench($('#main'));
      await t.until(() => $('#swapbtn'));
      t.ring(['.reqbar', '.rsplit > .rcol:first-child']);
      await t.wait(700);
      if (!usesUrl(tab.method)) await t.press($('#swapbtn'));
      await t.until(() => $('#swapbtn'));
      const before = urlParts(tab.url).query;
      await t.press($('#swapbtn'));
      await t.until(() => !usesUrl(tab.method) && $('#swapbtn'));
      t.ring('.rsplit > .rcol:first-child');
      if (usesUrl(tab.method)) return 'The request did not change. Try ⇄ beside the method yourself.';
      const sent = rawParts(tab.raw).body;
      return `Now ${tab.method} with ${sent || 'an empty body'} as a form body and Content-Type: ${FORM_TYPE}. Press ⇄ GET to put ${before ? '?' + before : 'it'} back in the URL.`;
    },
    undo: () => {
      const tab = R.tabs.find((x) => x.name === 'Unsigned admin token');
      if (tab && tab.swap && tab.swap.back === 'get' && !usesUrl(tab.method)) {
        const r = swapParams(tab, 'get');
        if (!r.error) Object.assign(tab, r.req, { swap: r.swap });
        saveBench();
        if (S.view === 'bench') renderBench($('#main'));
      }
    },
  },
  race: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Redeem gift card');
      if (i < 0) return 'The gift card experiment is gone; start the demo over to get it back.';
      R.active = i;
      R.tabs[i].panel = 'send';
      saveBench();
      renderBench($('#main'));
      await t.until(() => $('#togetherbtn'));
      t.ring('#togetherbtn');
      await t.press($('#togetherbtn'));
      const item = await t.until(() => [...document.querySelectorAll('.racemenu .fbitem')].find((b) => b.textContent.includes('10')));
      await t.wait(400);
      await t.press(item);
      await t.until(() => $('.racetable'), 20000);
      const items = (R.tabs[i].race && R.tabs[i].race.items) || [];
      const ok = items.filter((x) => x.status >= 200 && x.status < 300).length;
      t.ring('.racetable');
      if (ok > 1) return `${ok} of ${items.length} copies redeemed the same 50 EUR card. The check passed before the first one marked it used: a race worth reporting.`;
      return `${ok} of ${items.length} copies succeeded, so this card held. Try again in two minutes, when the demo card is fresh.`;
    },
  },
  smuggling: {
    run: async (t) => {
      const page = await api('/api/traffic?limit=5&q=' + encodeURIComponent('host:www.brightcart.example path:/search'));
      if (!page.items.length) return 'The shop’s search page is gone from Traffic; start the demo over to get it back.';
      await checkSmuggling(await getExchange(page.items[0].id));
      const run = await t.until(() => $('#smrun'));
      t.ring('#smrun');
      await t.wait(500);
      await t.press(run);
      await t.until(() => $('.smverdict'), 60000);
      t.ring('.smtable');
      const flagged = document.querySelectorAll('.smtable tr.smflag').length;
      return flagged ? `${flagged} probes left the shop’s server waiting: its front end reads Content-Length and the server behind it reads chunks (CL.TE). The plain copy answered at once.` : 'Every probe was answered at once: nothing found here.';
    },
  },
  compare: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i < 0 || R.tabs[i].history.length < 2) return 'The order lookup experiment is gone; start the demo over to get it back.';
      R.active = i;
      R.tabs[i].picks = [];
      saveBench();
      renderBench($('#main'));
      await t.until(() => $('.hist .histrows'));
      t.ring('.hist');
      const boxes = [...document.querySelectorAll('.hist .histrows input[type=checkbox]')].slice(0, 2);
      for (const b of boxes) await t.press(b);
      const cmp = await t.until(() => [...document.querySelectorAll('.hist .histhead button')].find((b) => /compare/i.test(b.textContent)));
      await t.press(cmp);
      const view = await t.until(() => $('#cmpslot .cmpview'));
      if (!view) return 'Tick two sends to compare them.';
      view.scrollIntoView({ block: 'start' });
      await t.wait(300);
      t.ring('#cmpslot .cmpview');
      const [a, b] = await Promise.all(R.tabs[i].picks.map(getExchange));
      const who = (ex) => {
        try {
          return JSON.parse(ex.resp_text).customer.name;
        } catch (_) {
          return null;
        }
      };
      const sum = ($('#cmpslot .cmpsum') || {}).textContent || '';
      return `${sum} Same request, one digit apart in the URL, and two different people’s orders: ${andList([who(a), who(b)].filter(Boolean)) || 'two customers'}, with their emails and cards.`;
    },
    undo: () => {
      const tab = R.tabs.find((x) => x.name === 'Order lookup');
      if (tab) tab.picks = [];
      saveBench();
    },
  },
  bench: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i < 0) return 'The order lookup experiment is gone; start the demo over to get it back.';
      R.active = i;
      saveBench();
      renderBench($('#main'));
      const url = await t.until(() => $('#benchurl'));
      t.ring('.reqbar');
      url.value = url.value.replace(/\d+$/, '');
      await t.type(url, '1043', { clear: false, ms: 140 });
      await t.press($('.reqbar .btn.primary'));
      await t.until(() => R.tabs[i].cur && !$('.reqbar .btn.primary[disabled]'));
      await t.wait(300);
      t.ring(['.rsplit > .rcol:last-child', '#main .view']);
      const ex = R.tabs[i].cur ? await getExchange(R.tabs[i].cur).catch(() => null) : null;
      let who = '';
      try {
        const o = JSON.parse(ex.resp_text);
        who = `${o.customer.name}’s order: their name, email and card number`;
      } catch (_) {}
      return `Order 1043 came back with ${who || 'someone else’s order'}, while signed in as Maya. The API never checks whose order it is.`;
    },
  },
  graphql: {
    run: async (t) => {
      const load = await t.until(() => $('#gqlload'));
      if (!load) return 'The GraphQL screen did not open.';
      t.ring('#gqlbar');
      await t.press(load);
      await t.until(() => GQ.tab === 'schema' && $('#gqllist .gqmark.unseen'), 10000);
      const s = GQ.schemas.get(GQ.url);
      if (!s || s.source !== 'server') return 'The demo server did not hand over its schema.';
      const row = $('#gqllist .gqmark.unseen').closest('.gqlrow');
      await t.wait(600);
      await t.press(row);
      t.ring(['#gqldetail .gqlpad', '#gqldetail']);
      const roots = ['query', 'mutation'].map((k) => gqlType(s, gqlRoot(s, k))).filter(Boolean);
      const unseen = roots.flatMap((rt) => rt.fields.filter((f) => !(s.usage || {})[`${rt.name}.${f.name}`]).map((f) => f.name));
      return `Loaded ${plural(roots.reduce((n, rt) => n + rt.fields.length, 0), 'operation')} from the server. Your traffic never used ${andList(unseen.slice(0, 3))}${unseen.length > 3 ? ` and ${unseen.length - 3} more` : ''}: the first ones to try as a customer. Press Build query to open one on the Bench.`;
    },
    undo: async () => {
      if (GQ.url) await api('/api/graphql/schema/forget', { method: 'POST', body: { url: GQ.url } }).catch(() => {});
      GQ.schemas.clear();
      GQ.tab = 'ops';
      GQ.sel = null;
      if (S.view === 'graphql') loadGraphql(true);
    },
  },
  gqlaccess: {
    run: async (t) => {
      const btn = await t.until(() => $('#gqlacrun'));
      if (!btn) return 'The Access tab did not open.';
      const ep = gqlEndpoint();
      const order = ep && ep.operations.find((o) => o.name === 'Order');
      if (!order) return 'The demo’s Order query is gone; start the demo over to get it back.';
      const ac = gqlAc();
      ac.keys = [order.key];
      drawGqlList();
      await t.press($('#gqlacrun'));
      await t.until(() => ac.report && !ac.running && $('#gqldetail .actable'), 15000);
      if (!ac.report) return ac.err || 'The check did not finish.';
      const row = ac.report.rows.find((r) => r.look);
      t.ring(['#gqldetail tr.acnote', '#gqldetail .actable']);
      if (!row) return 'Every answer matched who asked. Try it on your own app.';
      return `${row.notes[0]} Each person sees whichever order they ask for by id. Click a cell to open its answer, or Add to Findings to write it up.`;
    },
    undo: async () => {
      if (GQ.ac) (GQ.ac.keys = []), (GQ.ac.report = undefined);
      if (S.view === 'graphql' && GQ.tab === 'access') (drawGqlList(), drawGqlDetail());
    },
  },
  saml: {
    run: async (t) => {
      const tab = await t.until(() => $('#samltab-checks'));
      if (!tab) return 'The SAML screen did not open.';
      await t.press(tab);
      const input = await t.until(() => $('#samluser'));
      if (!input) return 'The checks did not open.';
      input.value = SA.user = 'ari.chen@brightcart.example';
      t.ring('#samldetail .samlbar');
      await t.wait(500);
      await t.press($('#samlrun'));
      await t.until(() => SA.report && !SA.running && $('#samldetail .samltable'), 20000);
      if (!SA.report) return SA.err || 'The checks did not finish.';
      const took = SA.report.rows.filter((r) => !r.control && !r.still_valid && r.verdict === 'accepted');
      t.ring(['#samldetail tr.samlhit', '#samldetail .samltable']);
      if (!took.length) return 'The shop refused every changed copy. Try it on your own app.';
      return `The shop took ${took.length} of ${SA.report.rows.length - 1} changed copies as Ari, an admin, including ${took[0].label.toLowerCase()}. Anyone could sign in as anyone. Add one to Findings to write it up.`;
    },
    undo: async () => {
      SA.report = null;
      SA.user = '';
      SA.tab = 'message';
      if (S.view === 'saml') drawSamlDetail();
    },
  },
  tokens: {
    run: async (t) => {
      const guess = await t.until(() => $('#tkguess'));
      if (!guess) return 'This token is not signed with a secret. Pick one whose alg starts with HS.';
      await t.press(guess);
      await t.until(() => TK.guessed !== undefined && $('#tktab-checks'));
      t.ring('#tkdetail .samlfacts');
      await t.wait(900);
      await t.press($('#tktab-checks'));
      const input = await t.until(() => $('#tkuser'));
      if (!input) return 'The checks did not open.';
      input.value = TK.user = 'usr_3b91de';
      await t.wait(400);
      await t.press($('#tkrun'));
      await t.until(() => TK.report && !TK.running && $('#tkdetail .samltable'), 20000);
      if (!TK.report) return TK.err || 'The checks did not finish.';
      const took = TK.report.rows.filter((r) => !r.control && r.verdict === 'accepted');
      t.ring(['#tkdetail tr.samlhit', '#tkdetail .samltable']);
      const secret = TK.guessed ? `The secret is “${TK.guessed}”, found in a blink. ` : '';
      if (!took.length) return secret + 'The shop refused every changed token.';
      return `${secret}The shop took ${took.map((r) => r.label.toLowerCase()).join(' and ')}: anyone who knows the secret can sign in as anyone, and old tokens never stop working.`;
    },
    undo: async () => {
      TK.report = null;
      TK.user = '';
      TK.tab = 'token';
      if (S.view === 'tokens') drawTokenDetail();
    },
  },
  libraries: (() => {
    let made = null;
    return {
      run: async (t) => {
        const issue = await t.until(() => $('#lbdetail .lbissue'), 10000);
        if (!issue) return 'No library with known issues here yet. Browse an app that loads scripts and look again.';
        const l = LB.data.libraries.find((x) => lbKey(x) === LB.sel);
        const btn = $('#lbfinding');
        if (btn) {
          await t.press(btn);
          await t.wait(600);
          const fs = await api('/api/findings').catch(() => null);
          const f = fs && (fs.findings || fs).find && (fs.findings || fs).find((x) => x.title === `${lbName(l.name)} ${l.version} with known issues`);
          made = f ? f.id : null;
        }
        t.ring(['#lbdetail .lbissues', '#lbdetail']);
        const others = LB.data.libraries.filter((x) => x.issues.length && lbKey(x) !== LB.sel).map((x) => `${lbName(x.name)} ${x.version}`);
        return `The shop serves ${lbName(l.name)} ${l.version}, with ${plural(l.issues.length, 'known issue')}${others.length ? ', and ' + andList(others) : ''}. It is now in Findings with the script attached.`;
      },
      undo: async () => {
        if (made) await api('/api/findings/' + made, { method: 'DELETE' }).catch(() => {});
        made = null;
        refreshFindingsCount();
        if (S.view === 'libraries') drawLibDetail();
      },
    };
  })(),
  tidy: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => x.name === 'Order lookup');
      if (i < 0) return 'The order lookup experiment is gone; start the demo over to get it back.';
      R.active = i;
      R.tabs[i].panel = 'send';
      store(TIDY_KEY, 'raw');
      saveBench();
      renderBench($('#main'));
      await t.until(() => $('#bencheditor'));
      t.ring('.rsplit > .rcol:first-child');
      const raw = $('#bencheditor').value.split('\n\n')[0].split('\n').length;
      await t.wait(1200);
      await t.press($('#tidybtn'));
      const chip = await t.until(() => [...document.querySelectorAll('#benchtidy .tchip.u')].find((c) => /^JWT/.test(c.textContent)));
      t.ring('.rsplit > .rcol:first-child');
      if (!chip) return 'Tidy is on, but no token in this request belongs to a saved user.';
      await t.wait(900);
      await t.press(chip);
      const pop = await t.until(() => $('.tpop'));
      if (pop) t.ring('.tpop');
      const rows = [...document.querySelectorAll('#benchtidy .tl')];
      const blank = rows.findIndex((r) => !r.textContent.trim());
      const shown = blank < 0 ? rows.length : blank;
      return `The same request: ${raw} header lines in Raw, ${shown} in Tidy. The long token is ${chip.firstChild.nextSibling.textContent}, matched from Users, the browser headers and tracking cookies fold away, and Send still sends every byte.`;
    },
    undo: () => {
      closeTidyPop();
      store(TIDY_KEY, 'tidy');
    },
  },
  run: {
    run: async (t) => {
      const i = R.tabs.findIndex((x) => /run/i.test(x.name || '') && (x.url || '').includes(MARK));
      if (i < 0) return 'The ready-made run is gone; start the demo over to get it back.';
      R.active = i;
      saveBench();
      renderBench($('#main'));
      const start = await t.until(() => $('.runstart:not([disabled])'));
      if (!start) return 'Pick a value to fuzz first.';
      await t.press(start);
      t.ring('#runresults');
      const tab = R.tabs[i];
      await t.until(() => tab.runState && !tab.runState.busy, 20000);
      const rep = tab.runState && tab.runState.report;
      if (!rep) return (tab.runState && tab.runState.error) || 'The run did not finish.';
      const ok = rep.rows.filter((r) => r.status === 200 && r.exchange_id);
      const names = new Set();
      for (const r of ok.slice(0, 10)) {
        try {
          names.add(JSON.parse((await getExchange(r.exchange_id)).resp_text).customer.name);
        } catch (_) {}
      }
      t.ring('#runresults');
      return `Sent ${plural(rep.rows.length, 'request')} in a moment and got ${ok.length} orders back, belonging to ${plural(names.size, 'different customer')}, including ${andList([...names].slice(0, 3))}. That’s the flaw, found with one click.`;
    },
  },
  mylists: (() => {
    let made = null;
    let tab = null;
    let before = null;
    return {
      run: async (t) => {
        const i = R.tabs.findIndex((x) => (x.url || '').includes(MARK));
        if (i < 0) return 'The ready-made run is gone; start the demo over to get it back.';
        R.active = i;
        tab = R.tabs[i];
        renderBench($('#main'));
        const card = await t.until(() => $('.runcard'));
        if (!card) return 'Pick a value to fuzz first.';
        card.scrollIntoView({ block: 'center' });
        t.ring(card.querySelector('.ownbtns') || card);
        await t.wait(900);
        // What a dropped file goes through: read, saved to your lists, picked.
        const file = new File(['1040\n1041\n1042\n1043\n1044\n1099\n'], 'Demo order IDs.txt', { type: 'text/plain' });
        const cfg = runCfg(tab).lists[0];
        before = JSON.parse(JSON.stringify(cfg));
        made = await uploadListFile(file);
        if (!made) return 'The list could not be saved.';
        for (const k of Object.keys(cfg)) delete cfg[k];
        Object.assign(cfg, { kind: 'builtin', id: made });
        moreSet(tab).add(0);
        saveBench();
        renderBench($('#main'));
        const sel = await t.until(() => $('.runcard .listsel'));
        if (sel) sel.closest('.runcard').scrollIntoView({ block: 'center' });
        t.ring(sel ? sel.closest('.runcard') : '.runconf');
        return 'Saved “Demo order IDs” (6 values) to your lists, just as a dropped file would be, and picked it for the order id. Start fuzzing would now send those six. It goes away when you leave this step.';
      },
      undo: () => {
        if (!made) return;
        const id = made;
        made = null;
        if (tab && before) {
          const cfg = runCfg(tab).lists[0];
          if (cfg && cfg.id === id) {
            for (const k of Object.keys(cfg)) delete cfg[k];
            Object.assign(cfg, before);
          }
          saveBench();
        }
        deleteMyList(id).then(() => S.view === 'bench' && renderBench($('#main'))).catch(() => {});
      },
    };
  })(),
  market: (() => {
    const name = 'security-headers';
    let added = false;
    return {
      run: async (t) => {
        await t.until(() => MK.data);
        if (!MK.data) return 'The Market list is still loading; try again in a moment.';
        const card = await t.until(() => [...document.querySelectorAll('.mpkg')].find((c) => (c.querySelector('b') || {}).textContent === name));
        if (card) await t.press(card);
        else showPackage(name);
        const page = await t.until(() => $('#mdetail .mpage .msec'));
        if (!page) return 'The package did not open.';
        await t.wait(300);
        t.ring(['#mdetail', '#main .view']);
        if (!MK.ext[name]) {
          const install = await t.until(() => [...document.querySelectorAll('#mdetail button.primary')].find((b) => /^install/i.test(b.textContent.trim())));
          if (!install) return 'Every package has a page: what it does, who made it, its checksum and how to use it.';
          await t.press(install);
          const m = await t.until(() => $('.modal'));
          if (m) {
            m.classList.add('tourmodal');
            t.ring(m.querySelector('.mcard'));
            await t.wait(1400);
            await t.press([...m.querySelectorAll('button.primary')].pop());
          }
          await t.until(() => MK.ext[name], 10000);
          if (!MK.ext[name]) return 'It did not install; the Market says why.';
          added = true;
          t.ring(['#mdetail', '#main .view']);
        }
        const run = await t.until(() => $('#mdetail .extstate button.primary:not([disabled])'));
        if (!run) return `Installed ${name}. Open its page to run it.`;
        run.scrollIntoView({ block: 'center' });
        await t.press(run);
        const out = await t.until(() => $('#mdetail .extresult:not([hidden])'), 15000);
        if (out) t.ring(out.closest('.extstate') || out);
        const said = out ? out.firstChild.textContent : '';
        return `Installed ${name}, a signed extension from the Market, after showing what it may do, and ran it over the captured traffic. ${said}`;
      },
      undo: () => {
        if (!added) return;
        added = false;
        api('/api/market/remove', { method: 'POST', body: { name } })
          .then(() => (S.view === 'market' ? loadMarket(false) : null))
          .catch(() => {});
      },
    };
  })(),
  shortpath: (() => {
    let was = null;
    return {
      run: async (t) => {
        const seg = await t.until(() => $('#pathseg'));
        if (!seg) return 'Short paths live in Traffic.';
        was = T.shortPath;
        if (T.shortPath) setShortPath(false);
        await t.wait(300);
        await t.press([...$('#pathseg').querySelectorAll('button')].find((b) => /short/i.test(b.textContent)));
        await t.wait(400);
        const cells = [...document.querySelectorAll('#rows td.url.short')].filter((c) => /\{(id|token)\}/.test(c.textContent));
        t.ring(cells[0] ? cells[0].closest('tr') : '#tablewrap');
        await t.wait(500);
        t.ring('#tablewrap');
        const eg = cells[0] ? (cells[0].textContent.match(/\/\S*?\{(?:id|token)\}[^\s?…]*/) || [''])[0] : '';
        return `Short path is on: ${plural(cells.length, 'row')} on screen now read by their shape${eg ? `, such as ${eg}` : ''}, so the same endpoint lines up row after row. Hover a row for its full path.`;
      },
      undo: () => {
        if (was === null) return;
        if (T.shortPath !== was) setShortPath(was);
        was = null;
      },
    };
  })(),
  columns: (() => {
    let was = null;
    return {
      run: async (t) => {
        const head = await t.until(() => $('.ttable thead'));
        if (!head) return 'Columns live in Traffic.';
        was = T.colOn ? T.colOn.slice() : null;
        T.tourColsSaved = true;
        if (colShown('ip')) setColumn('ip', false);
        await t.wait(300);
        const th = $('.ttable thead th[data-col="host"]');
        const r = th.getBoundingClientRect();
        th.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 20, clientY: r.bottom }));
        const item = await t.until(() => [...document.querySelectorAll('.colmenu button')].find((b) => /ip/i.test(b.textContent)));
        if (!item) return 'Right-click a column title to choose columns.';
        await t.press(item);
        await t.wait(400);
        const cells = [...document.querySelectorAll('#rows td.ip')].filter((c) => c.textContent);
        t.ring(cells[0] || '.ttable thead');
        const ips = new Set(cells.map((c) => c.textContent));
        return cells.length
          ? `The IP column is on: ${plural(ips.size, 'server address', 'server addresses')} among the rows on screen. Hosts that share an address are often one server behind different names.`
          : 'The IP column is on. Requests captured from now on fill it in.';
      },
      undo: () => {
        if (!T.tourColsSaved) return;
        T.tourColsSaved = false;
        T.colOn = was;
        was = null;
        redrawColumns();
        saveTrafficColumns();
      },
    };
  })(),
  report: {
    run: async (t) => {
      const btn = await t.until(() => [...document.querySelectorAll('#main .toolbar button')].find((b) => /export/i.test(b.textContent)));
      if (!btn) return 'Findings are still loading; try again in a moment.';
      await t.press(btn);
      const item = await t.until(() => [...document.querySelectorAll('.ctxmenu button')].find((b) => /html/i.test(b.textContent)));
      if (item) {
        item.classList.add('tourpress');
        await t.point(item);
        await t.wait(400);
      }
      closePopover();
      let page;
      try {
        page = await (await fetchReport('html')).blob.text();
      } catch (e) {
        return e.message;
      }
      const frame = h('iframe', { class: 'tourreport', sandbox: '', title: 'The report' });
      frame.srcdoc = page;
      modal('Findings report', [h('p', { class: 'mnote', text: 'The HTML report as you would send it, each finding with its evidence requests. Export saves it as .md, .html or .json.' }), frame], [h('button', { class: 'btn', text: 'Close', onclick: closeModal })]);
      const m = $('.modal');
      m.classList.add('tourmodal');
      t.ring(m.querySelector('.mcard'));
      const n = (await api('/api/findings').catch(() => [])).filter((f) => f.status !== 'false_positive').length;
      return `Exported the report: ${plural(n, 'finding')}, each with its severity, write-up and the requests that prove it, ready to send. False positives are left out.`;
    },
    undo: () => $('.modal.tourmodal') && closeModal(),
  },
  morechecks: (() => {
    let made = [];
    return {
      run: async (t) => {
        if (!toolOn('more-checks')) return 'More checks is off. Switch it on in the Market under Tools.';
        const sug = await t.until(() => SC.suggest, 8000);
        if (!sug) return 'The shop’s search page is gone; start the demo over to get it back.';
        SC.depth = 'thorough';
        SC.picks = new Set(['template-expression', 'markup-reflected', 'sql-error', 'file-path-unix'].filter((id) => sug.recommended.some((x) => x.id === id)));
        drawScans();
        const go = await t.until(() => [...document.querySelectorAll('#scanbody button.btn.primary')].find((b) => /run scan/i.test(b.textContent) && !b.disabled));
        if (!go) return 'The scan could not start.';
        go.scrollIntoView({ block: 'center' });
        await t.press(go);
        await t.until(() => !SC.running && SC.report, 30000);
        const r = SC.report;
        if (!r) return 'The scan did not finish.';
        made = (r.findings || []).map((f) => f.id);
        const card = await t.until(() => $('#scanbody .scanreport'));
        if (card) {
          card.scrollIntoView({ block: 'start' });
          t.ring([card.querySelector('.sechead + .stack'), card]);
        }
        const mine = new Set(sug.recommended.filter((x) => SC.picks.has(x.id)).map((x) => x.title));
        const found = [...new Set(r.findings.map((f) => f.title))].filter((x) => mine.has(x));
        if (!found.length) return `Sent ${plural(r.requests_sent, 'request')} to the search page. Nothing to report.`;
        return `Sent ${plural(r.requests_sent, 'request')} to the search page and recorded ${andList(found.map((x) => '“' + x + '”'))}. The search words go through a template and back into the page unencoded.`;
      },
      undo: () => {
        const ids = made;
        made = [];
        SC.report = null;
        SC.focus = null;
        if (ids.length) Promise.all(ids.map((id) => api('/api/findings/' + id, { method: 'DELETE' }).catch(() => {}))).then(refreshFindingsCount);
      },
    };
  })(),
  scan: (() => {
    let made = [];
    return {
      run: async (t) => {
        const run = await t.until(() => [...document.querySelectorAll('#scanbody button.btn.primary')].find((b) => /run scan/i.test(b.textContent) && !b.disabled), 8000);
        if (!run) return 'Nothing to scan yet: accept a host in Scope first.';
        const depth = [...document.querySelectorAll('#scanbody .segbtn')].find((b) => b.textContent === 'Quick');
        if (depth) {
          await t.press(depth);
          await t.wait(300);
        }
        const go2 = [...document.querySelectorAll('#scanbody button.btn.primary')].find((b) => /run scan/i.test(b.textContent) && !b.disabled);
        go2.scrollIntoView({ block: 'center' });
        await t.press(go2);
        await t.until(() => !SC.running && SC.report, 30000);
        const r = SC.report;
        if (!r) return 'The scan did not finish.';
        made = (r.findings || []).map((f) => f.id);
        const card = await t.until(() => $('#scanbody .scanreport'));
        if (card) {
          card.scrollIntoView({ block: 'start' });
          await t.wait(200);
          t.ring([card.querySelector('.sechead + .stack'), card]);
        }
        const what = (r.findings || []).slice(0, 2).map((f) => f.title);
        return `Ran a Quick scan of ${r.host}: ${plural(r.tactics_run.length, 'check')}, ${plural(r.requests_sent, 'request')} sent, ${r.findings.length ? plural(r.findings.length, 'finding') + ' recorded, such as ' + andList(what) : 'nothing to report'}. Open any request it sent to see exactly what it did.`;
      },
      undo: () => {
        const ids = made;
        made = [];
        if (!ids.length) return;
        Promise.all(ids.map((id) => api('/api/findings/' + id, { method: 'DELETE' }).catch(() => {}))).then(refreshFindingsCount);
        SC.report = null;
      },
    };
  })(),
};

const TOUR = { i: -1, el: null, spot: null, timer: null, keys: null, focus: null, undo: null, saved: null, pos: null, drag: null };

/** Starts the walk at the first step, or at `at`. */
function startTour(at = 0) {
  endTour();
  pstore('plonix.demoTourSeen', true);
  TOUR.spot = h('div', { class: 'tourspot', hidden: true });
  TOUR.el = h('div', { class: 'tourcard', role: 'dialog', 'aria-label': 'Demo walkthrough' });
  document.body.append(TOUR.spot, TOUR.el);
  TOUR.keys = (e) => {
    if ($('.modal:not(.tourmodal), .popover, .ctxmenu')) return;
    if (isTyping()) return;
    const k = { ArrowRight: 1, ArrowLeft: -1, Escape: 0 }[e.key];
    if (k === undefined || e.metaKey || e.ctrlKey || e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    if (k === 0) endTour();
    else tourStep(TOUR.i + k);
  };
  document.addEventListener('keydown', TOUR.keys, true);
  window.addEventListener('resize', placeTour);
  // Screens draw parts of themselves late; keep the ring on its part.
  TOUR.timer = setInterval(placeTour, 300);
  tourStep(at);
}

function endTour() {
  clearInterval(TOUR.timer);
  if (TOUR.keys) document.removeEventListener('keydown', TOUR.keys, true);
  window.removeEventListener('resize', placeTour);
  if (TOUR.el) TOUR.el.remove();
  if (TOUR.spot) TOUR.spot.remove();
  tourUndo();
  Object.assign(TOUR, { i: -1, el: null, spot: null, timer: null, keys: null, focus: null, saved: null, pos: null, drag: null });
}

async function tourStep(i) {
  if (!TOUR.el || i < 0) return;
  if (i >= TOUR_STEPS.length) return endTour();
  tourUndo();
  TOUR.i = i;
  TOUR.focus = null;
  TOUR.drag = null;
  const s = TOUR_STEPS[i];
  const last = i === TOUR_STEPS.length - 1;
  closeModal();
  if (s.prep && s.view !== 'traffic') s.prep();
  if (s.view && (S.view !== s.view || s.view === 'settings' || (s.prep && s.view !== 'traffic'))) go(s.view, true);
  if (s.prep && s.view === 'traffic') await Promise.resolve(s.prep()).catch(() => {});
  if (TOUR.i !== i || !TOUR.el) return;
  const dots = TOUR_STEPS.map((_, n) => h('span', { class: 'tdot' + (n === i ? ' on' : n < i ? ' done' : '') }));
  clear(
    TOUR.el,
    h('div', { class: 'tourhead', title: 'Drag to move', onpointerdown: tourDrag }, h('span', { class: 'tcount', text: i && !last ? `${i} of ${TOUR_STEPS.length - 2}` : 'Demo walkthrough' }), h('button', { class: 'iconbtn', title: 'End the walkthrough  (Esc)', text: '✕', onclick: endTour })),
    h('h4', { text: s.title }),
    h('p', { text: s.text }),
    s.action ? h('button', { class: 'linkbtn taction', text: s.action.label + ' →', onclick: s.action.run }) : null,
    s.test ? tourTestBox(i, TOUR_TESTS[s.test]) : null,
    h(
      'div',
      { class: 'tourfoot' },
      h('span', { class: 'tdots' }, dots),
      i === 0
        ? h('button', { class: 'btn sm', text: 'Not now', onclick: endTour })
        : last
          ? h('button', { class: 'btn sm', text: 'Start over', onclick: () => tourStep(1) })
          : h('button', { class: 'btn sm', text: 'Back', onclick: () => tourStep(i - 1) }),
      h('button', { class: 'btn sm primary', text: i === 0 ? 'Start the tour' : last ? 'Done' : 'Next', onclick: () => tourStep(i + 1) }),
    ),
  );
  TOUR.el.classList.remove('in');
  void TOUR.el.offsetWidth;
  TOUR.el.classList.add('in');
  placeTour();
}

/** Undoes what the last Test now changed on screen, so the next stop starts clean. */
function tourUndo() {
  hideTourMouse(true);
  const undo = TOUR.undo;
  TOUR.undo = null;
  if (undo) {
    try {
      undo();
    } catch (_) {}
  }
}

/** The Test now button, and where the example says what it found. */
function tourTestBox(i, test) {
  if (!test) return null;
  const result = h('div', { class: 'tresult', hidden: true });
  const btn = h('button', { class: 'btn sm ttest', onclick: () => go() }, h('span', { class: 'tico', text: '▶' }), h('span', { text: 'Test now!' }));
  const go = async () => {
    if (btn.disabled) return;
    tourUndo();
    btn.disabled = true;
    btn.classList.add('busy');
    btn.lastChild.textContent = 'Running…';
    result.hidden = true;
    TOUR.undo = test.undo || null;
    let said;
    try {
      said = await test.run(tourKit(i));
    } catch (e) {
      said = e.message;
    }
    if (TOUR.i !== i || !TOUR.el) return;
    setTimeout(() => TOUR.i === i && hideTourMouse(), 1400);
    btn.disabled = false;
    btn.classList.remove('busy');
    btn.lastChild.textContent = 'Test again';
    if (said) {
      clear(result, h('span', { class: 'tok', text: '✓' }), h('span', { text: said }));
      result.hidden = false;
    }
    placeTour();
  };
  return h('div', { class: 'ttestbox' }, btn, result);
}

/** The first of a step's targets that is on screen; a running Test now
 * points the ring at what it is showing instead. */
function tourTarget(s) {
  for (const t of [].concat(TOUR.focus || s.target || [])) {
    // A function finds its part on demand, such as one chip among several.
    const sel = typeof t === 'function' ? t() : t;
    if (!sel) continue;
    if (sel instanceof Element) {
      if (sel.isConnected && sel.getClientRects().length) return sel;
      continue;
    }
    const el = $(sel);
    if (el && el.getClientRects().length) return el;
  }
  return null;
}

/** Rings the step's part of the screen and sets the card beside it, never
 * on it: right, left, below or above, narrower if that is what fits, else
 * wherever it covers the least. The card stays put while its part stays put,
 * glides when the part moves, and stays where the user dragged it. */
function placeTour() {
  if (!TOUR.el || TOUR.i < 0) return;
  const s = TOUR_STEPS[TOUR.i];
  const el = tourTarget(s);
  const vw = innerWidth;
  const vh = innerHeight;
  const pad = 6;
  let r = null;
  if (!el) {
    // A step about the whole app dims it; one whose part isn't on screen doesn't.
    TOUR.spot.hidden = !!s.target;
    TOUR.spot.classList.add('none');
    TOUR.el.classList.toggle('center', !s.target);
  } else {
    TOUR.el.classList.remove('center');
    TOUR.spot.classList.remove('none');
    // A dialog the walk opened moves aside, so the card fits next to it.
    const dialog = el.closest('.modal.tourmodal');
    if (dialog && !dialog.dataset.tourroom) {
      dialog.dataset.tourroom = '1';
      const room = (vw >= 1000 ? 340 : 290) + 28;
      if (vw - room >= 440) dialog.style.paddingRight = room + 'px';
    }
    // Keep the ring inside the window, even around a part that fills it.
    const r0 = el.getBoundingClientRect();
    const edge = pad + 3;
    const c = { left: Math.max(r0.left, edge), top: Math.max(r0.top, edge), right: Math.min(r0.right, vw - edge), bottom: Math.min(r0.bottom, vh - edge) };
    r = { left: c.left - pad, top: c.top - pad, right: c.right + pad, bottom: c.bottom + pad };
    Object.assign(TOUR.spot.style, { left: r.left + 'px', top: r.top + 'px', width: r.right - r.left + 'px', height: r.bottom - r.top + 'px' });
    TOUR.spot.hidden = false;
  }
  const key = [TOUR.i, vw, vh, !!el, !el && s.target ? 1 : 0].join();
  const was = TOUR.pos;
  // Small shifts (a scrollbar, a line of text) are not worth moving the card for.
  const moved = !was || was.key !== key || (r && was.r && ['left', 'top', 'right', 'bottom'].some((k) => Math.abs(r[k] - was.r[k]) > 8)) || (!r) !== !was.r;
  if (TOUR.drag && TOUR.drag.i === TOUR.i) return setTourPos(TOUR.drag.x, TOUR.drag.y, vw, vh);
  if (!moved && Math.abs(TOUR.el.offsetHeight - was.h) < 4) return setTourPos(was.x, was.y, vw, vh);
  const spot = tourSpot(r, vw, vh, was && was.key === key ? was : null);
  TOUR.pos = { key, r, x: spot.x, y: spot.y, w: spot.w, h: TOUR.el.offsetHeight };
  setTourPos(spot.x, spot.y, vw, vh);
}

/** Where the card goes for a ring `r` (null: no part to point at). */
function tourSpot(r, vw, vh, prev) {
  const gap = 14;
  const m = 12;
  const card = TOUR.el;
  if (!r) {
    card.style.width = '';
    const s = TOUR_STEPS[TOUR.i];
    if (!s.target) return { x: (vw - card.offsetWidth) / 2, y: (vh - card.offsetHeight) / 2 };
    return { x: vw - card.offsetWidth - 24, y: vh - card.offsetHeight - 48 };
  }
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(v, hi));
  const cover = (x, y, w, hh) => Math.max(0, Math.min(x + w, r.right) - Math.max(x, r.left)) * Math.max(0, Math.min(y + hh, r.bottom) - Math.max(y, r.top));
  const sides = (w, hh) => {
    const cx = (v) => clamp(v, m, vw - w - m);
    const cy = (v) => clamp(v, m, vh - hh - m);
    return [
      [r.right + gap, cy(r.top)],
      [r.left - gap - w, cy(r.top)],
      [cx(r.left), r.bottom + gap],
      [cx(r.left), r.top - gap - hh],
    ].filter(([x, y]) => x >= m && y >= m && x + w <= vw - m && y + hh <= vh - m);
  };
  // Beside the ring at full width, then narrower.
  for (const w of [null, 290, 250]) {
    card.style.width = w ? w + 'px' : '';
    const cw = card.offsetWidth;
    const ch = card.offsetHeight;
    const free = sides(cw, ch).filter(([x, y]) => !cover(x, y, cw, ch));
    if (free.length) {
      // The side it was on, if that still works, so it does not hop around.
      const keep = prev && prev.w === w && free.find(([x, y]) => Math.abs(x - prev.x) < 2 || Math.abs(y - prev.y) < 2);
      const [x, y] = keep || free[0];
      return { x, y, w };
    }
  }
  // No room beside it: the corner or edge where the card hides the least.
  let best = null;
  for (const w of [null, 290]) {
    card.style.width = w ? w + 'px' : '';
    const cw = card.offsetWidth;
    const ch = card.offsetHeight;
    const xs = [m, (vw - cw) / 2, vw - cw - m];
    const ys = [m, (vh - ch) / 2, vh - ch - m];
    for (const y of ys.slice().reverse()) {
      for (const x of xs.slice().reverse()) {
        // Ties go to where the card already is, so it does not hop.
        const c = cover(x, y, cw, ch) + (prev ? Math.hypot(x - prev.x, y - prev.y) / 100 : 0);
        if (!best || c < best.c * 0.9 - 1) best = { x, y, w, c };
      }
    }
  }
  card.style.width = best.w ? best.w + 'px' : '';
  return { x: best.x, y: best.y, w: best.w };
}

/** Puts the card at x, y, whole inside the window. */
function setTourPos(x, y, vw, vh) {
  const card = TOUR.el;
  x = Math.max(12, Math.min(x, vw - card.offsetWidth - 12));
  y = Math.max(12, Math.min(y, vh - card.offsetHeight - 12));
  card.style.left = Math.round(x) + 'px';
  card.style.top = Math.round(y) + 'px';
}

/** The card's header is a handle: drag the card anywhere, and it stays there for this stop. */
function tourDrag(e) {
  if (e.button !== 0 || e.target.closest('button')) return;
  const card = TOUR.el;
  const r = card.getBoundingClientRect();
  const dx = e.clientX - r.left;
  const dy = e.clientY - r.top;
  e.preventDefault();
  card.classList.add('dragging');
  const move = (ev) => {
    TOUR.drag = { i: TOUR.i, x: ev.clientX - dx, y: ev.clientY - dy };
    setTourPos(TOUR.drag.x, TOUR.drag.y, innerWidth, innerHeight);
  };
  const up = () => {
    card.classList.remove('dragging');
    removeEventListener('pointermove', move);
    removeEventListener('pointerup', up);
  };
  addEventListener('pointermove', move);
  addEventListener('pointerup', up);
}

/* ---------- theme ---------- */

function applyTheme(t) {
  if (t === 'auto') document.documentElement.removeAttribute('data-theme');
  else document.documentElement.setAttribute('data-theme', t);
  S.theme = t;
}

/** Dense (the default) fits more on screen; Roomy gives rows and panels more air. */
function applyDensity(d) {
  document.documentElement.setAttribute('data-density', d === 'roomy' ? 'roomy' : 'dense');
  S.density = d === 'roomy' ? 'roomy' : 'dense';
}

/** Takes the look (style, theme, spacing, text size) chosen in any Plonix
 * window: it is kept with the engine, so every project, the Start screen and
 * the desktop app's icon and zoom follow it. Each window's own storage only avoids a flash. */
async function syncLook() {
  try {
    applyLook(await api('/api/ui/style'));
  } catch (_) {}
}

function applyLook(r) {
  if (!r) return;
  if (r.theme && r.theme !== S.theme) {
    applyTheme(r.theme);
    store('plonix.theme', r.theme);
  }
  if (r.density && r.density !== S.density) {
    applyDensity(r.density);
    store('plonix.density', r.density);
  }
  if (r.style && r.style !== S.style) {
    applyStyle(r.style);
    store('plonix.style', r.style);
  }
  if (r.text != null) showTextSize(r.text);
  const groups = r.nav_more && typeof r.nav_more === 'object' ? r.nav_more : {};
  if (Array.isArray(r.nav) && (r.nav.join() !== (S.navOrder || []).join() || JSON.stringify(groups) !== JSON.stringify(S.navGroups || {}))) {
    S.navOrder = r.nav;
    S.navGroups = groups;
    store('plonix.navOrder', r.nav.length ? r.nav : null);
    store('plonix.navGroups', Object.keys(groups).length ? groups : null);
    if (typeof redrawNav === 'function') redrawNav();
  }
}

/** Studio (the default, the geometric style in studio.css) or Classic. */
function applyStyle(v) {
  if (v === 'classic') document.documentElement.removeAttribute('data-style');
  else document.documentElement.setAttribute('data-style', 'studio');
  S.style = v === 'classic' ? 'classic' : 'studio';
}

function cycleTheme() {
  const next = { auto: 'light', light: 'dark', dark: 'auto' }[S.theme] || 'auto';
  applyTheme(next);
  store('plonix.theme', next);
  api('/api/ui/style', { method: 'PUT', body: { theme: next } }).catch(() => {});
  toast('Theme: ' + next);
}

/* ---------- live updates ---------- */

async function poll() {
  clearTimeout(S.pollTimer);
  try {
    const st = await api('/api/status');
    const prev = S.status || {};
    S.status = st;
    const wasDown = !S.engineUp;
    S.engineUp = true;
    if (wasDown || st.exchanges !== prev.exchanges || st.pending_suggestions !== prev.pending_suggestions || st.scope_rules !== prev.scope_rules) {
      await loadScope();
      loadFacets();
      if (S.view === 'traffic') T.refresh && T.refresh();
      if (S.view === 'scope') renderScopeBody();
      if (S.view === 'map' && st.exchanges !== prev.exchanges) M.dirty = true;
    }
    if (S.view === 'agents' && (Date.now() - (S.agentsAt || 0) > 4000 || st.agent_inbox_unread !== prev.agent_inbox_unread)) loadAgents();
    if (st.intercept && st.intercept.seq !== IC.seq) loadIntercept();
    if ((prev.tools && String(st.tools) !== String(prev.tools)) || (prev.version && (!!st.graphql !== !!prev.graphql || !!st.saml !== !!prev.saml || !!st.tokens !== !!prev.tokens))) redrawNav();
    if (S.view === 'scope' && JSON.stringify(st.extensions) !== JSON.stringify(prev.extensions)) renderScopeBody();
    if (st.callbacks !== prev.callbacks || (S.view === 'callbacks' && CB.data && CB.data.phase === 'starting')) callbacksChanged();
  } catch (e) {
    if (e.code === 'unauthorized') return;
    S.engineUp = false;
  }
  updateChrome();
  S.pollTimer = setTimeout(poll, S.engineUp ? 1200 : 3000);
}

/** What the captured traffic contains; drives the suggested filters and the sidebar. */
async function loadFacets() {
  if (S.facetsBusy) return;
  S.facetsBusy = true;
  try {
    S.facets = await api('/api/traffic/facets');
    if (!S.namedAt || Date.now() - S.namedAt > 15000) {
      S.named = (await api('/api/filters')).filters || [];
      S.namedAt = Date.now();
    }
  } catch (_) {
  } finally {
    S.facetsBusy = false;
  }
  renderRail();
  renderChips();
}

async function loadScope() {
  try {
    S.scope = await api('/api/scope');
  } catch (_) {}
  try {
    S.exclusions = await api('/api/scope/exclusions');
  } catch (_) {}
  updateChrome();
  renderRail();
  if (S.view === 'traffic') renderBanner();
  if (S.view === 'bench') renderScopeHint();
  maybeAskExclusions();
}

/** Same rule as the engine: the most specific matching rule decides. */
function decide(host) {
  host = (host || '').toLowerCase().replace(/^\[|\]$/g, '');
  let best = null;
  let bestSpec = -1;
  for (const r of S.scope.rules || []) {
    const hit = host === r.pattern || (r.include_subdomains && host.endsWith('.' + r.pattern));
    if (!hit) continue;
    const spec = r.pattern.length * 2 + (host === r.pattern && !r.include_subdomains ? 1 : 0);
    if (spec > bestSpec) {
      best = r;
      bestSpec = spec;
    }
  }
  return best ? best.decision : 'unknown';
}

async function decideDomain(action, domain, include_subdomains, quiet) {
  try {
    const rule = await api('/api/scope/' + action, { method: 'POST', body: { domain, include_subdomains: !!include_subdomains } });
    if (!quiet) {
      const label = rule.pattern + (rule.include_subdomains ? ' and subdomains' : '');
      toast(action === 'accept' ? '✓ ' + label + ' is in scope' : '✗ ' + label + ' kept out of scope', action === 'accept' ? 'ok' : '');
    }
    await loadScope();
    return rule;
  } catch (e) {
    toast(e.message, 'err');
    return null;
  }
}

/* ---------- exchange cache & raw rendering ---------- */

const exCache = new Map();
async function getExchange(id) {
  if (exCache.has(id)) return exCache.get(id);
  const ex = await api('/api/traffic/' + id + '?lean=true');
  exCache.set(id, ex);
  if (exCache.size > 300) exCache.delete(exCache.keys().next().value);
  return ex;
}

/** How many bytes the response body has (its bytes may have been left out, see getExchange). */
const respLen = (ex) => (ex.resp_body_len != null ? ex.resp_body_len : b64len(ex.resp_body));

function bodyOf(text, b64, pretty, contentType) {
  if (text == null) {
    const n = b64len(b64);
    return n ? { note: `[binary body, ${fmtSize(n)}]` } : { text: '' };
  }
  if (pretty) {
    const p = prettyBody(text, contentType);
    if (p != null) return { text: p };
  }
  return { text };
}

/** A body laid out for reading: JSON indented, a form one field per line.
 *  Null when it is neither, so the view stays as captured. */
const PRETTY_MEMO = [];
function prettyBody(text, contentType) {
  if (!text) return null;
  // Asked again for the same body on every redraw (and once more to know
  // whether to offer Pretty at all): a big one is laid out once.
  if (text.length < BODY_CHUNKED) return prettyLayout(text, contentType);
  const hit = PRETTY_MEMO.find((m) => m.text === text && m.ct === contentType);
  if (hit) return hit.out;
  const out = prettyLayout(text, contentType);
  PRETTY_MEMO.unshift({ text, ct: contentType, out });
  PRETTY_MEMO.length = Math.min(PRETTY_MEMO.length, 4);
  return out;
}

function prettyLayout(text, contentType) {
  const ct = contentType || '';
  const t = text.trim();
  if (/json/.test(ct) || /^[[{]/.test(t)) {
    const p = jsonLayout(t, 2);
    if (p != null) return p;
  }
  if (/x-www-form-urlencoded/.test(ct) && t.includes('&') && !/\s/.test(t)) return t.split('&').join('\n&');
  return null;
}

/** JSON with its spacing redone (indent 0 packs it onto one line). Only the
 *  whitespace between tokens changes: values are never re-read, so a number
 *  like 12345678901234567890 or 1.0 stays exactly as written. Null when the
 *  text is not JSON. */
function jsonLayout(text, indent) {
  try {
    JSON.parse(text);
  } catch (_) {
    return null;
  }
  let out = '';
  let depth = 0;
  const nl = () => (indent ? '\n' + ' '.repeat(indent * depth) : '');
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"') {
      let j = i + 1;
      while (text[j] !== '"') j += text[j] === '\\' ? 2 : 1;
      out += text.slice(i, j + 1);
      i = j;
    } else if (c === ' ' || c === '\t' || c === '\n' || c === '\r') {
      continue;
    } else if (c === '{' || c === '[') {
      let j = i + 1;
      while (/\s/.test(text[j])) j++;
      if (text[j] === (c === '{' ? '}' : ']')) {
        out += c + text[j];
        i = j;
      } else {
        depth++;
        out += c + nl();
      }
    } else if (c === '}' || c === ']') {
      depth--;
      out += nl() + c;
    } else if (c === ',') out += ',' + nl();
    else if (c === ':') out += indent ? ': ' : ':';
    else out += c;
  }
  return out;
}

/** The view everywhere a request or response is shown: laid out (true) or as captured. */
const PRETTY = { on: store('plonix.pretty') !== false };
function setPretty(on) {
  PRETTY.on = on;
  store('plonix.pretty', on ? null : false);
}

/** The Pretty | Raw switch for a request or response label; `redraw` runs after a change. */
function prettySeg(redraw) {
  return h(
    'span',
    { class: 'seg prettyseg', title: 'Pretty lays out JSON and form bodies for reading; Raw shows them as captured. Applies to requests and responses everywhere.' },
    h('button', { class: PRETTY.on ? 'on' : '', text: 'Pretty', onclick: () => (setPretty(true), redraw()) }),
    h('button', { class: PRETTY.on ? '' : 'on', text: 'Raw', onclick: () => (setPretty(false), redraw()) }),
  );
}
const reqPrettyable = (ex) => ex.req_text != null && prettyBody(ex.req_text, header(ex.req_headers, 'content-type')) != null;
const respPrettyable = (ex) => ex.resp_text != null && prettyBody(ex.resp_text, header(ex.resp_headers, 'content-type')) != null;

/** Says how much of a body was kept, when it was longer than the recording limit. */
function cutTag(truncated, size, b64) {
  if (!truncated) return null;
  const kept = fmtSize(typeof b64 === 'number' ? b64 : b64len(b64));
  return h('span', {
    class: 'decodetag',
    text: size != null ? `first ${kept} of ${fmtSize(size)} kept` : `first ${kept} kept`,
    title: 'This body was longer than Settings > Proxy > Keep bodies up to. It went through in full; Plonix kept the start.',
  });
}

function requestText(ex, pretty = false) {
  const lines = [`${ex.method} ${target(ex)} ${ex.http_version || 'HTTP/1.1'}`, ...ex.req_headers.map(([k, v]) => `${k}: ${v}`)];
  const b = bodyOf(ex.req_text, ex.req_body, pretty, header(ex.req_headers, 'content-type'));
  return { lines, body: b };
}

function responseText(ex, pretty) {
  if (ex.status == null) return { lines: [], body: { note: ex.error ? 'No response: ' + ex.error : 'No response' } };
  const lines = [`${ex.http_version || 'HTTP/1.1'} ${ex.status}`, ...ex.resp_headers.map(([k, v]) => `${k}: ${v}`)];
  return { lines, body: bodyOf(ex.resp_text, ex.resp_body, pretty, header(ex.resp_headers, 'content-type')) };
}

function asPlain({ lines, body }) {
  return lines.join('\n') + (lines.length ? '\n\n' : '') + (body.text != null ? body.text : body.note || '');
}

function rawPre({ lines, body }) {
  const pre = h('pre', { class: 'raw' });
  lines.forEach((line, i) => {
    if (i === 0) pre.append(h('span', { class: 'hl-h', text: line }));
    else {
      const c = line.indexOf(':');
      pre.append(h('span', { class: 'hl-k', text: line.slice(0, c) }), line.slice(c));
    }
    pre.append('\n');
  });
  if (lines.length) pre.append('\n');
  if (body.note) pre.append(h('span', { class: 'hl-note', text: body.note }));
  else appendBody(pre, body.text);
  return pre;
}

/* ---------- long bodies ----------
   A big body, such as a minified script, is one line hundreds of thousands
   of characters long. Laid out whole it takes the view a long moment every
   time it is opened, resized or scrolled. So it goes in as blocks of a few
   KB that the view lays out only when they scroll into sight. The text is
   all there, so selecting, finding and marking still reach all of it. */
const BODY_CHUNK = 4096;
const BODY_CHUNKED = 4 * BODY_CHUNK;

function appendBody(pre, text) {
  if (text.length <= BODY_CHUNKED) return pre.append(text);
  pre.classList.add('chunked');
  const chunks = [];
  for (let i = 0; i < text.length; ) {
    const end = chunkEnd(text, i);
    const chunk = h('span', { class: 'bchunk', text: text.slice(i, end) });
    chunks.push(chunk);
    i = end;
  }
  pre.append(...chunks);
  // Its height until it is first seen, rows worked out from how many
  // characters fit on one, so the scrollbar and jumps to a mark are right.
  requestAnimationFrame(() => {
    if (!pre.isConnected) return;
    const probe = h('span', { text: '0'.repeat(50), style: 'position:absolute;visibility:hidden;white-space:pre' });
    pre.append(probe);
    const w = probe.getBoundingClientRect().width / 50;
    probe.remove();
    const cs = getComputedStyle(pre);
    const room = pre.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    if (!(w > 0 && room > 0)) return;
    const cpl = Math.max(10, Math.floor(room / w));
    for (const c of chunks) {
      let rows = 0;
      for (const line of c.textContent.split('\n')) rows += Math.max(1, Math.ceil(line.length / cpl));
      // A block ending in a line break does not start another row.
      if (c.textContent.endsWith('\n')) rows--;
      c.style.setProperty('--rows', String(rows));
    }
  });
}

/** Where the block starting at `from` ends: after a line break near its
 *  end, or else after a ; , } or space, so a block never ends mid-word. */
function chunkEnd(text, from) {
  let end = from + BODY_CHUNK;
  if (end >= text.length) return text.length;
  for (let j = end; j > from + BODY_CHUNK / 2; j--) if (text[j - 1] === '\n') return j;
  for (let j = end; j > end - 512; j--) {
    const c = text[j - 1];
    if (c === ';' || c === ',' || c === '}' || c === ' ') return j;
  }
  // Never between the two halves of one character.
  const code = text.charCodeAt(end - 1);
  return code >= 0xd800 && code <= 0xdbff ? end - 1 : end;
}

/** The selected text. In a long body the blocks it is drawn in would add a
 *  line break at each block's end, so it is read without them there. */
function selectionText(sel) {
  if (!sel || !sel.rangeCount) return '';
  const range = sel.getRangeAt(0);
  const node = range.commonAncestorContainer;
  const el = node.nodeType === 1 ? node : node.parentElement;
  return el && el.closest && el.closest('.chunked') ? range.cloneContents().textContent : sel.toString();
}
document.addEventListener('copy', (e) => {
  const sel = window.getSelection();
  if (!sel || sel.isCollapsed || !e.clipboardData) return;
  const node = sel.getRangeAt(0).commonAncestorContainer;
  const el = node.nodeType === 1 ? node : node.parentElement;
  if (!el || !el.closest || !el.closest('.chunked')) return;
  e.clipboardData.setData('text/plain', selectionText(sel));
  e.preventDefault();
});
