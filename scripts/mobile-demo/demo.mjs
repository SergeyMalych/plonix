// Runs Plonix's Mobile tool the way a tester does, on a real emulator, and
// saves screenshots: the pinned test app refusing Plonix's certificate, then
// the same app opened with Frida, and its traffic in Plonix.
// Needs: plonix built, an engine started (PLONIX_API, PLONIX_HOME), the APK path.
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const api = process.env.PLONIX_API;
const home = process.env.PLONIX_HOME;
const apk = process.argv[2];
const out = process.argv[3] || 'shots';
fs.mkdirSync(out, { recursive: true });
const token = fs.readFileSync(path.join(home, 'api-token'), 'utf8').trim();
const APP = 'io.plonix.pinned';
const SERIAL = 'emulator-5580';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log('[demo]', ...a);
const ready = (t) => !!(t && t.adb && t.emulator && t.image && t.device);
const deadline = (min, what) => { const end = Date.now() + min * 60000; return () => { if (Date.now() > end) throw new Error(`${what} took over ${min} minutes`); }; };

async function call(p, { method = 'GET', body, raw } = {}) {
  const headers = { Authorization: `Bearer ${token}` };
  if (body !== undefined && !raw) headers['content-type'] = 'application/json';
  const r = await fetch(api + p, { method, headers, body: raw ? body : body === undefined ? undefined : JSON.stringify(body) });
  const t = await r.text();
  if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
  try { return JSON.parse(t); } catch { return t; }
}
async function waitJob(what) {
  const check = deadline(15, what);
  for (;;) {
    check();
    const s = await call('/api/mobile/status');
    const j = s.job;
    if (j && !j.running) {
      for (const st of j.steps) log(`  ${st.state} ${st.title} ${st.detail}`);
      if (j.error) throw new Error(`${what}: ${j.error}`);
      return j;
    }
    await sleep(3000);
  }
}
function adb(...args) {
  const exe = execFileSync('bash', ['-c', `ls "${home}"/tools/android/*/platform-tools/adb "${home}"/tools/android/platform-tools/adb 2>/dev/null | head -1`]).toString().trim();
  return execFileSync(exe, ['-s', SERIAL, ...args], { maxBuffer: 64 << 20 });
}
const phone = (name) => { fs.writeFileSync(path.join(out, name), adb('exec-out', 'screencap', '-p')); log('saved', name); };

// 1. The tool on, Android set up and started, as the buttons do.
await call('/api/market/install', { method: 'POST', body: { name: 'mobile' } });
let s = await call('/api/mobile/status');
if (!ready(s.android.tools)) {
  await call('/api/mobile/setup', { method: 'POST', body: {} });
  const check = deadline(30, 'Android setup');
  for (let i = 0; ; i++) {
    check();
    s = await call('/api/mobile/status');
    const p = s.android.setup;
    if (i % 6 === 0) log('setup:', p.stage, p.step, '/', p.steps);
    if (ready(s.android.tools)) break;
    if (p.stage === 'failed') throw new Error('setup failed: ' + p.error);
    await sleep(5000);
  }
}
log('Android tools ready');
await call('/api/mobile/start', { method: 'POST', body: { platform: 'android', device: SERIAL } });
await waitJob('start');

// 2. Install the pinned app.
await call(`/api/mobile/install?platform=android&device=${SERIAL}&name=pinned.apk`, { method: 'POST', body: fs.readFileSync(apk), raw: true });
const inst = await waitJob('install');
log('installed', inst.result);

// 3. Opened normally: pinning refuses Plonix's certificate.
await call('/api/mobile/app', { method: 'POST', body: { platform: 'android', device: SERIAL, app: APP, action: 'open' } });
await sleep(12000);
phone('1-phone-pinning-blocks.png');

// 4. Opened with Frida: pinning off.
await call('/api/mobile/app', { method: 'POST', body: { platform: 'android', device: SERIAL, app: APP, action: 'frida', options: { unpin: true, root: true } } });
let fr;
for (let i = 0; i < 40; i++) {
  fr = await call('/api/mobile/frida');
  if (fr.events?.some((e) => e.kind === 'ready')) break;
  await sleep(1500);
}
log('frida:', JSON.stringify(fr.events?.map((e) => `${e.kind} ${e.what}`)));
await sleep(12000);
phone('2-phone-pinning-bypassed.png');

// 5. Plonix: the app's traffic, and the Mobile screen.
const browser = await chromium.launch();
for (const [theme, dark] of [['light', false], ['dark', true]]) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2, colorScheme: dark ? 'dark' : 'light' });
  page.on('pageerror', (e) => log('page error', e.message));
  await page.addInitScript((t) => localStorage.setItem('plonix.token', JSON.stringify(t)), token);
  await page.goto(api + '/');
  await sleep(2500);
  await page.evaluate(() => { try { window.endTour?.(); } catch {} try { window.closeModal?.(); } catch {} });
  await page.evaluate(() => window.go('traffic'));
  await sleep(1500);
  await page.evaluate(() => { try { window.closeModal?.(); } catch {} });
  await page.fill('#q', 'host:api.github.com ');
  await page.press('#q', 'Enter');
  await sleep(2000);
  const first = page.locator('#rows tr[data-id]').first();
  if (await first.count()) { await first.click().catch(() => {}); await sleep(1500); }
  await page.screenshot({ path: path.join(out, `3-plonix-traffic-${theme}.png`) });
  await page.evaluate(() => window.go('mobile'));
  await sleep(3000);
  await page.evaluate((a) => { MB.tab = 'frida'; MB.app = ''; mbOpenApp(a); }, APP);
  await sleep(2500);
  await page.screenshot({ path: path.join(out, `4-plonix-mobile-${theme}.png`) });
  await page.evaluate(() => mbTab('checks'));
  await sleep(4000);
  await page.screenshot({ path: path.join(out, `5-plonix-checks-${theme}.png`) });
  await page.close();
}
await browser.close();
const n = execFileSync('bash', ['-c', `"${process.argv[4] || 'plonix'}" search 'host:api.github.com' --json --accept-terms 2>/dev/null | head -c 2000 || true`]).toString();
log('captured:', n.slice(0, 600));
