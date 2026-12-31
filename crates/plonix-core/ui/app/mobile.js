// Plonix window: Mobile: an Android emulator or iOS simulator ready for testing, and the app under test.
// Part of the project window's scripts (see index.html for the load order).
'use strict';

/* ======================================================================
   Mobile
   One button gets a device ready: Plonix downloads what it needs the first
   time, starts the device, sends its traffic through Plonix, trusts the
   Plonix certificate and copies Frida onto it. Then the app: install it,
   open it with Frida (pinning and root checks off), and read its checks,
   files and log. Nothing changes on a device until a button is pressed.
   ====================================================================== */

const MB = { platform: 'android', device: '', app: '', tab: 'checks', st: null, look: null, apps: null, timer: null, opts: { unpin: true, root: true }, file: null, q: '' };

const mbPlural = (n, one) => `${n} ${one}${n === 1 ? '' : 's'}`;

const MB_TABS = [
  ['checks', 'Checks'],
  ['files', 'Files'],
  ['log', 'Log'],
  ['frida', 'Frida'],
];

async function renderMobile(main) {
  MB.platform = pstore('plonix.mobile.platform') || (ON_MAC_UI() ? MB.platform : 'android');
  MB.opts = store('plonix.mobile.opts') || MB.opts;
  clear(
    main,
    h(
      'div',
      { class: 'view waview mbview' },
      h('div', { class: 'toolbar', id: 'mbbar' }),
      h('div', { class: 'wabody mbbody', id: 'mbbody' }, h('div', { class: 'muted waload', text: 'Looking for devices…' })),
    ),
  );
  drawMbBar();
  await mbLoad();
}

/** Whether this window runs on a Mac (the iOS Simulator needs one). */
function ON_MAC_UI() {
  return /Mac/.test(navigator.platform || navigator.userAgent || '');
}

function drawMbBar() {
  const bar = $('#mbbar');
  if (!bar) return;
  clear(
    bar,
    backButton(),
    h('h2', { text: 'Mobile' }),
    h(
      'div',
      { class: 'seg wseg', id: 'mbseg' },
      [
        ['android', 'Android'],
        ['ios', 'iPhone'],
      ].map(([k, label]) => h('button', { id: 'mbp-' + k, class: MB.platform === k ? 'on' : '', text: label, onclick: () => mbPlatform(k) })),
    ),
    h('span', { class: 'grow' }),
    h('button', { class: 'iconbtn', text: '↻', title: 'Look again', 'aria-label': 'Refresh', onclick: () => mbLoad() }),
  );
}

function mbPlatform(k) {
  MB.platform = k;
  MB.device = '';
  MB.app = '';
  MB.apps = null;
  MB.look = null;
  pstore('plonix.mobile.platform', k);
  clear($('#mbbody'));
  drawMbBar();
  mbLoad();
}

/** Reads the devices and redraws; keeps reading while something runs. */
async function mbLoad() {
  clearTimeout(MB.timer);
  try {
    MB.st = await api('/api/mobile/status');
  } catch (e) {
    const body = $('#mbbody');
    if (body) clear(body, h('div', { class: 'rerr', text: e.message }));
    return;
  }
  const devs = mbDevices();
  if (!devs.some((d) => d.id === MB.device)) {
    const live = devs.find((d) => d.live);
    MB.device = live ? live.id : '';
    MB.apps = null;
    MB.look = null;
    MB.app = '';
  }
  if (MB.device && !MB.look) await mbLook();
  if (MB.device && !MB.apps) await mbLoadApps();
  drawMobile();
  if (mbBusy()) MB.timer = setTimeout(() => $('#mbbody') && !isTyping() && mbLoad(), 1500);
}

function mbBusy() {
  const st = MB.st || {};
  const setup = st.android && st.android.setup && st.android.setup.stage;
  return (st.job && st.job.running) || ['looking', 'downloading', 'unpacking', 'verifying'].includes(setup) || (st.frida && st.frida.running);
}

/** The devices on show for the platform: { id, name, detail, live, plonix }. */
function mbDevices() {
  const st = MB.st || {};
  if (MB.platform === 'ios') {
    return ((st.ios && st.ios.state && st.ios.state.devices) || []).map((d) => ({ id: d.udid, name: d.name, detail: d.runtime, live: d.state === 'Booted', plonix: d.plonix }));
  }
  return ((st.android && st.android.devices) || []).map((d) => ({
    id: d.serial,
    name: d.plonix ? 'Plonix emulator' : d.model || d.serial,
    detail: d.state === 'device' ? `Android ${d.android}` : d.state === 'unauthorized' ? 'Allow USB debugging on the phone' : d.state,
    live: d.state === 'device',
    plonix: d.plonix,
  }));
}

const mbQ = (extra) => {
  const q = new URLSearchParams({ platform: MB.platform, device: MB.device, ...(extra || {}) });
  return q.toString();
};

async function mbLook() {
  try {
    MB.look = await api('/api/mobile/look?' + mbQ());
  } catch (e) {
    MB.look = { error: e.message };
  }
}

async function mbLoadApps() {
  try {
    MB.apps = (await api('/api/mobile/apps?' + mbQ())).apps;
  } catch (e) {
    MB.apps = { error: e.message };
  }
}

function drawMobile() {
  const body = $('#mbbody');
  if (!body) return;
  if (!$('#mbdevbox')) clear(body, h('div', { id: 'mbdevbox' }), h('div', { id: 'mbappsbox' }), mbPhone());
  const dev = mbDevices().find((d) => d.id === MB.device);
  clear($('#mbdevbox'), MB.platform === 'ios' ? mbIos() : mbAndroid());
  const appsBox = $('#mbappsbox');
  if (!dev || !dev.live) return clear(appsBox);
  // The app's panel stays as it is under a refresh; only Frida's tab follows along.
  const panel = $('#mbpanel');
  const keep = panel && panel.dataset.app === MB.app ? panel : null;
  clear(appsBox, mbAppsCard(keep));
  if (MB.app && !keep) mbTab(MB.tab);
  else if (keep && MB.tab === 'frida') mbTab('frida');
}

/* ---- the device card ---- */

function mbStep(c) {
  const icon = { ok: '✓', busy: '', warn: '!', fail: '✕', off: '○' }[c.state] || '○';
  return h(
    'div',
    { class: 'mbstep ' + c.state, id: 'mbstep-' + c.id },
    h('span', { class: 'mbico' + (c.state === 'busy' ? ' spin' : ''), text: icon }),
    h('span', { class: 'mbtitle', text: c.title }),
    c.detail ? h('span', { class: 'mbdetail muted', text: c.detail }) : null,
    c.id === 'proxy' && MB.device && c.state !== 'busy' ? h('button', { class: 'btn sm', text: c.state === 'ok' ? 'Stop' : 'Send through Plonix', onclick: () => mbProxy(c.state !== 'ok') }) : null,
  );
}

function mbJob() {
  const j = MB.st && MB.st.job;
  if (!j) return null;
  if (!j.running && !j.error) return null;
  return h(
    'div',
    { class: 'mbjob' },
    h('div', { class: 'mbjobt', text: j.kind + (j.running ? '…' : '') }),
    h('div', { class: 'mbsteps' }, j.steps.map(mbStep)),
    j.error ? h('div', { class: 'rerr inline', text: j.error }) : null,
  );
}

function mbAndroid() {
  const a = (MB.st && MB.st.android) || {};
  const t = a.tools || {};
  const setup = a.setup || {};
  const devs = mbDevices();
  const dev = devs.find((d) => d.id === MB.device);
  const job = mbJob();
  if (!t.supported) return h('div', { class: 'empty' }, h('h3', { text: 'Android emulator' }), h('p', { text: 'The Android emulator needs a 64-bit Intel or ARM computer. A phone plugged in over USB works anyway.' }));
  const busy = ['looking', 'downloading', 'unpacking', 'verifying'].includes(setup.stage);
  const ready = t.adb && t.emulator && t.image && t.device;
  const plonixUp = devs.some((d) => d.plonix && d.live);
  const head = h(
    'div',
    { class: 'mbcard', id: 'mbdevice' },
    h(
      'div',
      { class: 'mbhead' },
      h('div', { class: 'mbname' }, h('h3', { text: dev ? dev.name : 'Android' }), h('span', { class: 'muted', text: dev ? dev.detail : ready ? 'Ready to start' : 'Not set up yet' })),
      h('span', { class: 'grow' }),
      devs.length > 1 || (devs.length === 1 && !dev)
        ? h(
            'select',
            { class: 'mbpick', title: 'The device to use', onchange: (e) => ((MB.device = e.target.value), (MB.apps = null), (MB.look = null), (MB.app = ''), mbLoad()) },
            h('option', { value: '', text: 'Pick a device', selected: !MB.device }),
            devs.map((d) => h('option', { value: d.id, selected: d.id === MB.device, disabled: !d.live, text: `${d.name} · ${d.detail}` })),
          )
        : null,
      !ready && !busy ? h('button', { class: 'btn primary', id: 'mbsetup', text: 'Set up Android', onclick: mbSetup }) : null,
      ready && !plonixUp && !(job && job.running) ? h('button', { class: 'btn primary', id: 'mbstart', text: 'Start emulator', onclick: () => mbStart() }) : null,
      dev && dev.live && !(job && job.running) ? h('button', { class: 'btn', text: 'Get it ready', title: 'Root, traffic through Plonix, the Plonix certificate and Frida', onclick: mbPrepare }) : null,
      plonixUp && dev && dev.plonix ? h('button', { class: 'btn', text: 'Shut down', onclick: mbStopDevice }) : null,
    ),
    busy || setup.stage === 'failed' ? mbSetupProgress(setup) : null,
    !ready && !busy && setup.stage !== 'failed' ? h('p', { class: 'mbnote muted', text: `Plonix downloads Google's Android tools and a test phone running Android ${axmlName(a.api)} (about 2 GB, once). No Android Studio needed.` }) : null,
    job || (dev && MB.look && MB.look.checks ? h('div', { class: 'mbsteps' }, MB.look.checks.map(mbStep)) : null),
    MB.look && MB.look.error ? h('div', { class: 'rerr inline', text: MB.look.error }) : null,
    a.adb_error ? h('div', { class: 'rerr inline', text: a.adb_error }) : null,
  );
  return head;
}

const axmlName = (api) => ({ 34: '14', 35: '15', 36: '16' })[api] || String(api || '');

function mbSetupProgress(p) {
  const pct = p.total ? Math.round((100 * p.received) / p.total) : 0;
  const words = p.stage === 'failed' ? p.error || 'The download failed.' : `${p.version || 'Looking'}${p.steps ? ` (${p.step} of ${p.steps})` : ''}${p.total ? ` · ${fmtSize(p.received)} of ${fmtSize(p.total)}` : p.stage === 'unpacking' ? ' · unpacking' : ''}`;
  return h(
    'div',
    { class: 'mbprog' },
    h('div', { class: p.stage === 'failed' ? 'rerr inline' : 'muted', text: words }),
    p.stage === 'failed' ? h('button', { class: 'btn sm', text: 'Try again', onclick: mbSetup }) : h('div', { class: 'pbar' + (p.total ? '' : ' busy') }, h('div', { class: 'pbar-fill', style: `width:${pct}%` })),
  );
}

/** Shows Google's licence, then downloads the Android tools. */
async function mbSetup() {
  let plan;
  try {
    plan = await api('/api/mobile/plan');
  } catch (e) {
    return toast(e.message, 'err');
  }
  if (!plan.archives.length) return mbAfterSetup();
  const list = h('ul', { class: 'privlist' }, plan.archives.map((a) => h('li', { text: `${a.title} · ${fmtSize(a.size)}` })));
  const lic = plan.licenses.map(([id, text]) => h('details', { class: 'mblic' }, h('summary', { text: id === 'android-sdk-license' ? 'Android SDK License Agreement' : id.replace(/-/g, ' ') }), h('pre', { class: 'mono', text: text })));
  const m = modal(
    'Set up Android',
    h('div', {}, h('p', { class: 'mnote', text: `Plonix downloads these from Google, ${fmtSize(plan.total)} in all, into its own folder:` }), list, h('p', { class: 'mnote', text: 'Google makes them available under these licences:' }), ...lic),
    [
      h('button', { class: 'btn', text: 'Cancel', onclick: closeModal }),
      h('button', {
        class: 'btn primary',
        text: 'Accept and download',
        onclick: async () => {
          try {
            await api('/api/mobile/setup', { method: 'POST' });
            closeModal();
            mbLoad();
          } catch (e) {
            m.err.textContent = e.message;
          }
        },
      }),
    ],
    true,
  );
}

async function mbAfterSetup() {
  await api('/api/mobile/setup', { method: 'POST' }).catch(() => {});
  mbLoad();
}

async function mbStart(device) {
  try {
    await api('/api/mobile/start', { method: 'POST', body: { platform: MB.platform, device: device || '' } });
  } catch (e) {
    return toast(e.message, 'err');
  }
  MB.look = null;
  MB.apps = null;
  mbLoad();
}

async function mbPrepare() {
  try {
    await api('/api/mobile/prepare', { method: 'POST', body: { platform: MB.platform, device: MB.device } });
  } catch (e) {
    return toast(e.message, 'err');
  }
  MB.look = null;
  mbLoad();
}

async function mbStopDevice() {
  try {
    await api('/api/mobile/stop', { method: 'POST', body: { platform: MB.platform, device: MB.device } });
    toast(MB.platform === 'ios' ? 'The simulator is shutting down.' : 'The emulator is shutting down.');
  } catch (e) {
    return toast(e.message, 'err');
  }
  setTimeout(mbLoad, 2500);
}

async function mbProxy(on) {
  try {
    await api('/api/mobile/proxy', { method: 'POST', body: { platform: MB.platform, device: MB.device, on } });
    toast(on ? 'Traffic goes through Plonix now.' : 'Traffic goes straight out again.');
  } catch (e) {
    return toast(e.message, 'err');
  }
  MB.look = null;
  mbLoad();
}

/* ---- iPhone ---- */

function mbIos() {
  const i = (MB.st && MB.st.ios) || {};
  if (!i.mac) return h('div', { class: 'empty' }, h('h3', { text: 'iPhone' }), h('p', { text: 'The iOS Simulator runs on a Mac with Xcode. A real iPhone can still send its traffic through Plonix: see Phone below.' }));
  if (!i.available) return h('div', { class: 'empty' }, h('h3', { text: 'iPhone' }), h('p', { text: 'Install Xcode from the App Store, open it once, then add iOS in Xcode › Settings › Components.' }));
  const devs = mbDevices();
  const dev = devs.find((d) => d.id === MB.device);
  const job = mbJob();
  const head = h(
    'div',
    { class: 'mbcard', id: 'mbdevice' },
    h(
      'div',
      { class: 'mbhead' },
      h('div', { class: 'mbname' }, h('h3', { text: dev ? dev.name : 'iPhone simulator' }), h('span', { class: 'muted', text: dev ? dev.detail : 'Not running' })),
      h('span', { class: 'grow' }),
      devs.length
        ? h(
            'select',
            { class: 'mbpick', title: 'The simulator to use', onchange: (e) => ((MB.device = e.target.value), (MB.apps = null), (MB.look = null), (MB.app = ''), mbLoad()) },
            h('option', { value: '', text: 'Pick a simulator', selected: !MB.device }),
            devs.map((d) => h('option', { value: d.id, selected: d.id === MB.device, text: `${d.name} · ${d.detail}${d.live ? '' : ' (off)'}` })),
          )
        : null,
      !(job && job.running) && !(dev && dev.live) ? h('button', { class: 'btn primary', id: 'mbstart', text: 'Start simulator', onclick: () => mbStart(dev ? dev.id : '') }) : null,
      dev && dev.live ? h('button', { class: 'btn', text: 'Shut down', onclick: mbStopDevice }) : null,
    ),
    job || (dev && MB.look && MB.look.checks ? h('div', { class: 'mbsteps' }, MB.look.checks.map(mbStep)) : null),
    h('p', { class: 'mbnote muted', text: 'The Simulator runs builds made for it (ask the developers for one), not App Store apps.' }),
  );
  return head;
}

/* ---- a real phone ---- */

function mbPhone() {
  const port = ((MB.st && MB.st.proxy) || '').split(':').pop() || '8080';
  return h(
    'details',
    { class: 'mbcard mbphone' },
    h('summary', { text: 'Phone' }),
    h(
      'ol',
      { class: 'privlist' },
      h('li', { text: 'Plug an Android phone in with USB debugging on: it shows up above, and gets the same setup if it is rooted.' }),
      h('li', {}, 'Over Wi-Fi: let Plonix listen on your network (', h('a', { href: '#', text: 'Settings › Proxy', onclick: (e) => (e.preventDefault(), go('settings')) }), ', listen address 0.0.0.0), then set the phone’s Wi-Fi proxy to this computer, port ' + port + '.'),
      h('li', { text: 'Open http://plonix/ on the phone and install the certificate. On an iPhone, also turn it on in Settings › General › About › Certificate Trust Settings.' }),
    ),
  );
}

/* ---- apps ---- */

function mbAppsCard(keep) {
  const apps = Array.isArray(MB.apps) ? MB.apps : [];
  const fr = (MB.st && MB.st.frida) || {};
  const accept = MB.platform === 'ios' ? '.ipa,.zip' : '.apk,.apks,.xapk,.apkm';
  const input = h('input', { type: 'file', accept, hidden: true, onchange: (e) => e.target.files[0] && mbInstall(e.target.files[0]) });
  const rows = apps.map((a) => {
    const frida = fr.running && fr.app === a.id && fr.device === MB.device;
    return h(
      'div',
      { class: 'mbapp' + (MB.app === a.id ? ' open' : ''), onclick: (e) => !e.target.closest('button') && mbOpenApp(a.id) },
      h('span', { class: 'mbdot' + (a.running || frida ? ' on' : ''), title: a.running ? 'Running' : '' }),
      h('span', { class: 'mbappn' }, a.name && a.name !== a.id ? h('b', { text: a.name + ' ' }) : null, h('span', { class: 'mono', text: a.id })),
      frida ? h('span', { class: 'tag in', text: 'Frida' }) : null,
      h('span', { class: 'grow' }),
      h('button', { class: 'btn sm primary', text: 'Open with Frida', title: 'Opens the app with certificate pinning' + (MB.platform === 'android' ? ' and root checks' : '') + ' switched off', onclick: () => mbAct(a.id, 'frida') }),
      h('button', { class: 'btn sm', text: 'Open', onclick: () => mbAct(a.id, 'open') }),
      h('button', { class: 'iconbtn', text: '⋯', title: 'More', 'aria-label': 'More', onclick: (e) => mbMore(e, a.id) }),
    );
  });
  return h(
    'div',
    { class: 'mbcard', id: 'mbapps' },
    h(
      'div',
      { class: 'mbhead' },
      h('h3', { text: 'Apps' }),
      h('span', { class: 'grow' }),
      h('label', { class: 'wachk', title: 'Frida switches certificate pinning off inside the app' }, h('input', { type: 'checkbox', checked: MB.opts.unpin, onchange: (e) => mbOpt('unpin', e.target.checked) }), 'Pinning off'),
      MB.platform === 'android' ? h('label', { class: 'wachk', title: 'Frida hides root from the app' }, h('input', { type: 'checkbox', checked: MB.opts.root, onchange: (e) => mbOpt('root', e.target.checked) }), 'Hide root') : null,
      input,
      h('button', { class: 'btn', id: 'mbinstall', text: 'Install app…', onclick: () => input.click() }),
    ),
    MB.apps && MB.apps.error ? h('div', { class: 'rerr inline', text: MB.apps.error }) : null,
    apps.length ? h('div', { class: 'mbapps' }, rows) : h('div', { class: 'muted wanone', text: MB.platform === 'ios' ? 'No apps of yours on this simulator yet. Install a simulator build (.ipa or zipped .app).' : 'No apps of yours on this device yet. Install the app under test from its APK.' }),
    MB.app ? keep || mbAppPanel() : null,
  );
}

function mbOpt(k, v) {
  MB.opts[k] = v;
  store('plonix.mobile.opts', MB.opts);
}

async function mbInstall(file) {
  try {
    const resp = await fetch('/api/mobile/install?' + mbQ({ name: file.name }), { method: 'POST', headers: { Authorization: 'Bearer ' + S.token, 'X-Plonix-Client': 'gui' }, body: file });
    const d = await resp.json().catch(() => ({}));
    if (!resp.ok) throw new Error(d.error || resp.statusText);
  } catch (e) {
    return toast(e.message, 'err');
  }
  toast('Installing ' + file.name + '…');
  mbWaitJob(() => ((MB.apps = null), mbLoad()));
}

/** Polls until the running job ends, then runs `then`. */
function mbWaitJob(then) {
  const tick = async () => {
    try {
      MB.st = await api('/api/mobile/status');
    } catch (_) {}
    drawMobile();
    const j = MB.st && MB.st.job;
    if (j && j.running) return setTimeout(tick, 1200);
    if (j && j.error) toast(j.error, 'err');
    else if (j && j.result) {
      toast('Installed ' + j.result);
      MB.app = j.result;
    }
    then();
  };
  setTimeout(tick, 800);
}

async function mbAct(id, action, extra) {
  try {
    await api('/api/mobile/app', { method: 'POST', body: { platform: MB.platform, device: MB.device, app: id, action, options: MB.opts, ...(extra || {}) } });
  } catch (e) {
    return toast(e.message, 'err');
  }
  if (action === 'frida') {
    MB.app = id;
    MB.tab = 'frida';
    toast('Opening ' + id + ' with Frida…');
  }
  if (action === 'uninstall') {
    MB.app = '';
    MB.apps = null;
  }
  if (action === 'clear') toast('Its data is gone; it starts fresh.');
  setTimeout(() => ((MB.apps = null), mbLoad()), 700);
}

function mbMore(e, id) {
  const item = (label, run) => h('button', { role: 'menuitem', text: label, onclick: () => (closePopover(), run()) });
  const menu = h(
    'div',
    { class: 'ctxmenu', role: 'menu' },
    item('Stop', () => mbAct(id, 'stop')),
    MB.platform === 'android' ? item('Clear data', () => mbAct(id, 'clear')) : null,
    h('div', { class: 'msep' }),
    item('Uninstall', () => mbAct(id, 'uninstall')),
  );
  showPopover(menu, e.target.getBoundingClientRect());
}

function mbOpenApp(id) {
  MB.app = MB.app === id ? '' : id;
  MB.file = null;
  drawMobile();
  if (MB.app) mbTab(MB.tab);
}

/* ---- one app: checks, files, log, Frida ---- */

function mbAppPanel() {
  return h(
    'div',
    { class: 'mbpanel', id: 'mbpanel', 'data-app': MB.app },
    h('div', { class: 'seg wseg sm' }, MB_TABS.map(([k, label]) => h('button', { id: 'mbtab-' + k, class: MB.tab === k ? 'on' : '', text: label, onclick: () => mbTab(k) }))),
    h('div', { class: 'mbtabbody', id: 'mbtab' }, h('div', { class: 'muted waload', text: 'Reading…' })),
  );
}

async function mbTab(k) {
  MB.tab = k;
  for (const b of document.querySelectorAll('#mbpanel .wseg button')) b.classList.toggle('on', b.id === 'mbtab-' + k);
  const box = $('#mbtab');
  if (!box) return;
  clear(box, h('div', { class: 'muted waload', text: 'Reading…' }));
  try {
    if (k === 'checks') return mbChecks(box, await api('/api/mobile/checks?' + mbQ({ app: MB.app })));
    if (k === 'files') return mbFiles(box, await api('/api/mobile/files?' + mbQ({ app: MB.app })));
    if (k === 'log') return mbLog(box, await api('/api/mobile/logs?' + mbQ({ app: MB.app })));
    if (k === 'frida') return mbFrida(box);
  } catch (e) {
    clear(box, h('div', { class: 'rerr', text: e.message }));
  }
}

function mbFinding(f) {
  return h('div', { class: 'mbfind ' + f.level }, h('span', { class: 'mbico', text: f.level === 'warn' ? '!' : 'i' }), h('div', {}, h('b', { text: f.title }), h('div', { class: 'muted', text: f.detail })));
}

function mbChecks(box, r) {
  const m = r.manifest || r;
  const finds = [...(m.checks || []), ...(r.data || [])];
  const facts = [m.package || m.id, m.version ? 'version ' + m.version : '', m.min_sdk ? `Android ${axmlName(m.min_sdk) || m.min_sdk}+` : m.min_os ? `iOS ${m.min_os}+` : ''].filter(Boolean).join(' · ');
  const links = m.links || [];
  clear(
    box,
    h('div', { class: 'wafacts muted', text: facts }),
    r.manifest_error ? h('div', { class: 'rerr inline', text: r.manifest_error }) : null,
    finds.length ? h('div', { class: 'mbfinds' }, finds.map(mbFinding)) : h('div', { class: 'muted wanone', text: 'Nothing stands out in its manifest.' }),
    m.exported && m.exported.length
      ? waSection(
          'Open to other apps',
          m.exported.length,
          waTable(
            ['Kind', 'Name', 'Needs permission'],
            m.exported.map((c) => [c.kind, h('span', { class: 'mono', text: c.name + (c.authorities ? ` (${c.authorities})` : '') }), c.permission || '—']),
            'mbexp',
          ),
        )
      : null,
    links.length
      ? waSection(
          'Links it opens',
          links.length,
          h(
            'div',
            { class: 'mblinks' },
            links.map((l) => h('div', { class: 'mblink' }, h('span', { class: 'mono', text: l }), h('button', { class: 'btn sm', text: 'Open', title: 'Opens this link in the app, as a web page or another app would', onclick: () => mbLink(l) }))),
          ),
        )
      : null,
    m.permissions && m.permissions.length ? waSection('Permissions', m.permissions.length, h('div', { class: 'watags' }, m.permissions.map((p) => h('span', { class: 'tag out', text: p.replace(/^android\.permission\./, '') })))) : null,
  );
}

function mbLink(template) {
  const input = h('input', { class: 'mono', value: template.replace(/\*$/, ''), style: 'width:100%' });
  const m = modal('Open a link in the app', h('div', {}, h('p', { class: 'mnote', text: 'Change the link the way a web page or another app could, then open it.' }), input), [
    h('button', { class: 'btn', text: 'Cancel', onclick: closeModal }),
    h('button', {
      class: 'btn primary',
      text: 'Open',
      onclick: async () => {
        try {
          await api('/api/mobile/app', { method: 'POST', body: { platform: MB.platform, device: MB.device, app: MB.app, action: 'link', link: input.value.trim() } });
          closeModal();
          toast('Opened in the app.');
        } catch (e) {
          m.err.textContent = e.message;
        }
      },
    }),
  ]);
}

function mbFiles(box, d) {
  const files = d.files || [];
  const root = d.root || '';
  const list = h(
    'div',
    { class: 'mbfiles' },
    files.length
      ? files.map((f) =>
          h(
            'div',
            { class: 'mbfile' + (MB.file === f.path ? ' open' : ''), onclick: () => mbOpenFile(f.path) },
            h('span', { class: 'tag out', text: { database: 'db', prefs: 'prefs', text: 'text', file: 'file' }[f.kind] }),
            h('span', { class: 'mono ell', text: f.path.startsWith(root) ? f.path.slice(root.length + 1) || f.path : f.path, title: f.path }),
            h('span', { class: 'muted', text: fmtSize(f.size) }),
          ),
        )
      : h('div', { class: 'muted wanone', text: 'The app keeps no files yet. Use it for a while, then look again.' }),
  );
  clear(box, h('div', { class: 'mbsplit' }, list, h('div', { class: 'mbview', id: 'mbfileview' }, h('div', { class: 'muted wanone', text: files.length ? 'Pick a file. Databases open as tables, settings as text.' : '' }))));
}

async function mbOpenFile(path) {
  MB.file = path;
  for (const el of document.querySelectorAll('.mbfile')) el.classList.toggle('open', el.querySelector('.mono').title === path);
  const v = $('#mbfileview');
  if (!v) return;
  clear(v, h('div', { class: 'muted waload', text: 'Reading…' }));
  let d;
  try {
    d = await api('/api/mobile/file?' + mbQ({ app: MB.app, path }));
  } catch (e) {
    return clear(v, h('div', { class: 'rerr', text: e.message }));
  }
  const head = h('div', { class: 'wafacts muted', text: `${path.split('/').pop()} · ${fmtSize(d.size)}` });
  if (d.database)
    return clear(
      v,
      head,
      d.database.length ? d.database.map(mbTable) : waNone('No tables.'),
    );
  if (d.error) return clear(v, head, h('div', { class: 'rerr inline', text: d.error }));
  clear(v, head, h('pre', { class: 'mono mbtext', text: d.text != null ? d.text : d.hex }));
}

/** One table of a database: its first rows, secret-looking columns marked. */
function mbTable(t) {
  if (!t.columns.length) return waSection(t.name, t.rows, waNone('No columns.'));
  const rows = t.sample.map((r) => r.map((c, i) => h('span', { class: 'ell' + (looksSecret(t.columns[i]) ? ' mbsecret' : ''), text: c, title: c })));
  return waSection(t.name, t.rows, waTable(t.columns, rows, 'mbdb'));
}

const looksSecret = (name) => /pass|secret|token|api_?key|auth|session|jwt|bearer|cred/i.test(name || '');

function mbLog(box, d) {
  const lines = (d.log || '').split('\n').filter(Boolean);
  const find = h('input', { class: 'wafind', type: 'search', placeholder: 'Find in the log', oninput: (e) => paint(e.target.value) });
  const pre = h('pre', { class: 'mono mbtext mblog' });
  const paint = (q) => {
    const shown = q ? lines.filter((l) => l.toLowerCase().includes(q.toLowerCase())) : lines;
    pre.textContent = shown.length ? shown.join('\n') : q ? 'No line matches.' : 'The app has written nothing to its log lately. Open it and use it, then look again.';
  };
  paint('');
  clear(box, h('div', { class: 'wactl' }, find, h('button', { class: 'btn sm', text: 'Read again', onclick: () => mbTab('log') })), pre);
  pre.scrollTop = pre.scrollHeight;
}

function mbFrida(box) {
  const f = (MB.st && MB.st.frida) || {};
  const here = f.app === MB.app && f.device === MB.device;
  if (!here || !f.events) {
    return clear(
      box,
      h(
        'div',
        { class: 'empty' },
        h('h3', { text: 'Frida' }),
        h('p', { text: 'Open with Frida starts the app with Plonix’s script inside it: it switches certificate pinning' + (MB.platform === 'android' ? ' and root checks' : '') + ' off, and lists here what it found.' }),
        h('button', { class: 'btn primary', text: 'Open with Frida', onclick: () => mbAct(MB.app, 'frida') }),
      ),
    );
  }
  const ev = f.events;
  const used = ev.filter((e) => e.kind === 'used');
  const ready = ev.filter((e) => e.kind === 'ready');
  const notes = ev.filter((e) => ['note', 'error', 'log', 'skipped'].includes(e.kind));
  const say = f.running
    ? used.length
      ? `Switched off ${mbPlural(new Set(used.map((u) => u.what)).size, 'check')} the app used${used.some((u) => u.detail) ? ', for ' + [...new Set(used.map((u) => u.detail).filter(Boolean))].slice(0, 4).join(', ') : ''}.`
      : ready.length
        ? `${mbPlural(ready.length, 'hook')} in place. Use the app; what it trips shows up here.`
        : 'Starting the app with Frida…'
    : f.ended || 'Stopped';
  clear(
    box,
    h('div', { class: 'wactl' }, h('span', { class: 'mbdot' + (f.running ? ' on' : '') }), h('b', { text: say }), h('span', { class: 'grow' }), f.running ? h('button', { class: 'btn sm', text: 'Stop Frida', onclick: mbFridaStop }) : h('button', { class: 'btn sm primary', text: 'Open with Frida again', onclick: () => mbAct(MB.app, 'frida') })),
    used.length ? waSection('Switched off', used.length, waTable(['Check', 'Host or detail'], used.map((u) => [u.what, u.detail]), 'mbfr')) : null,
    ready.length ? waSection('Hooks in place', ready.length, h('div', { class: 'watags' }, ready.map((r) => h('span', { class: 'tag out', text: r.what })))) : null,
    notes.length ? waSection('Notes', notes.length, h('pre', { class: 'mono mbtext', text: notes.map((n) => n.what + (n.detail ? ' · ' + n.detail : '')).join('\n') })) : null,
  );
}

async function mbFridaStop() {
  try {
    await api('/api/mobile/frida/stop', { method: 'POST' });
  } catch (e) {
    return toast(e.message, 'err');
  }
  mbLoad().then(() => MB.app && MB.tab === 'frida' && mbTab('frida'));
}
