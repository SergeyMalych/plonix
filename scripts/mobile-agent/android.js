// What Plonix runs inside an Android app under test, through Frida.
//
// It does two things a tester asks for on almost every app, each one
// switchable from the Mobile screen:
//   unpin  certificate pinning stops refusing Plonix's certificate, so the
//          app's HTTPS shows up in Traffic like any other.
//   root   the app stops seeing that the device is rooted.
// Every hook is in a try block: a class the app does not have is skipped,
// never a crash in the app. Each hook says once that it is in place, and
// once per host the first time it changes what the app does.
//
// Plonix puts `globalThis.PLONIX = { unpin, root }` in front of the built
// script. Build with `npm ci && npm run build` (see build.mjs).

import Java from 'frida-java-bridge';

const C = globalThis.PLONIX || { unpin: true, root: true };
const told = new Set();

/** One line for Plonix, sent once per kind, what and detail. */
function tell(kind, what, detail) {
  const key = `${kind}|${what}|${detail || ''}`;
  if (told.has(key)) return;
  told.add(key);
  send({ plonix: 1, kind, what, detail: detail || '' });
}

const ready = (what) => tell('ready', what);
const used = (what, host) => tell('used', what, host ? String(host) : '');

/** A class by name from any class loader the app has, or null. */
function find(name) {
  try {
    return Java.use(name);
  } catch (_) {}
  let found = null;
  try {
    Java.enumerateClassLoadersSync().some((loader) => {
      try {
        loader.loadClass(name);
        found = Java.ClassFactory.get(loader).use(name);
        return true;
      } catch (_) {
        return false;
      }
    });
  } catch (_) {}
  return found;
}

/** Replaces every overload of a method; `impl(original, args)` runs instead. */
function every(cls, method, impl) {
  if (!cls || !cls[method]) return false;
  cls[method].overloads.forEach((o) => {
    o.implementation = function () {
      return impl.call(this, o, arguments);
    };
  });
  return true;
}

const done = new Set();
/** Runs a hook once it can find what it needs; returns whether it is in. */
function once(name, fn) {
  if (done.has(name)) return true;
  try {
    if (fn()) {
      done.add(name);
      ready(name);
      return true;
    }
  } catch (e) {
    tell('skipped', name, String(e).slice(0, 200));
    done.add(name);
  }
  return false;
}

function unpin() {
  // Pins in the app's network security config (res/xml): the pin-set check.
  once('Pins in the network security config', () =>
    every(find('android.security.net.config.NetworkSecurityTrustManager'), 'checkPins', function () {
      used('Pins in the network security config');
    }),
  );

  // Trust anchors limited to the app's own certificates, and any other trust
  // check Android's TLS stack makes: the chain is taken as it came.
  once('Android trust check', () =>
    every(find('com.android.org.conscrypt.TrustManagerImpl'), 'verifyChain', function (o, a) {
      used('Android trust check', a[2]);
      return a[0];
    }),
  );

  // OkHttp's CertificatePinner (OkHttp 3 and 4, and 2 under its old name).
  for (const name of ['okhttp3.CertificatePinner', 'com.squareup.okhttp.CertificatePinner']) {
    once(`OkHttp pins (${name})`, () => {
      const cls = find(name);
      if (!cls) return false;
      let any = false;
      for (const m of ['check', 'check$okhttp']) {
        any =
          every(cls, m, function (o, a) {
            used('OkHttp pins', a[0]);
            return o.returnType.name === 'boolean' ? true : undefined;
          }) || any;
      }
      return any;
    });
  }

  // An app's own trust manager, handed to SSLContext.init: Android's own
  // takes its place, which trusts the certificates installed on the device.
  once('Own trust managers', () => {
    const SSLContext = find('javax.net.ssl.SSLContext');
    const TMF = find('javax.net.ssl.TrustManagerFactory');
    if (!SSLContext || !TMF) return false;
    let system = null;
    const systemManagers = () => {
      if (!system) {
        const f = TMF.getInstance(TMF.getDefaultAlgorithm());
        f.init.overload('java.security.KeyStore').call(f, null);
        system = f.getTrustManagers();
      }
      return system;
    };
    const init = SSLContext.init.overload('[Ljavax.net.ssl.KeyManager;', '[Ljavax.net.ssl.TrustManager;', 'java.security.SecureRandom');
    init.implementation = function (km, tm, rnd) {
      let own = false;
      if (tm) {
        for (let i = 0; i < tm.length; i++) {
          const n = tm[i] ? tm[i].$className || String(tm[i].getClass().getName()) : '';
          if (n && !/^(android\.security\.net\.config\.|com\.android\.org\.conscrypt\.)/.test(n)) own = true;
        }
      }
      if (own) {
        used('Own trust managers');
        return init.call(this, km, systemManagers(), rnd);
      }
      return init.call(this, km, tm, rnd);
    };
    return true;
  });

  // TrustKit.
  once('TrustKit pins', () => {
    const tm = every(find('com.datatheorem.android.trustkit.pinning.PinningTrustManager'), 'checkServerTrusted', function () {
      used('TrustKit pins');
    });
    const hv = every(find('com.datatheorem.android.trustkit.pinning.OkHostnameVerifier'), 'verify', function (o, a) {
      used('TrustKit pins', a[0]);
      return true;
    });
    return tm || hv;
  });

  // Web pages inside the app: a certificate error goes on instead of stopping.
  once('WebView certificate errors', () =>
    every(find('android.webkit.WebViewClient'), 'onReceivedSslError', function (o, a) {
      used('WebView certificate errors');
      a[1].proceed();
    }),
  );
}

const ROOT_PATHS = /(\/su$|\/su\/|superuser|magisk|busybox|daemonsu|\/xbin\/which$)/i;

function hideRoot() {
  once('Root files hidden', () =>
    every(find('java.io.File'), 'exists', function (o, a) {
      const p = String(this.getAbsolutePath());
      if (ROOT_PATHS.test(p)) {
        used('Root files hidden', p);
        return false;
      }
      return o.call(this);
    }),
  );
  once('su commands refused', () =>
    every(find('java.lang.Runtime'), 'exec', function (o, a) {
      const first = a[0];
      const cmd = first && first.length !== undefined && typeof first !== 'string' ? String(first[0] || '') : String(first || '');
      if (/(^|\/|\s)su(\s|$)|which su/.test(cmd)) {
        used('su commands refused', cmd);
        const args = Array.prototype.slice.call(a);
        args[0] = typeof first === 'string' ? 'plonix-no-su' : Java.array('java.lang.String', ['plonix-no-su']);
        return o.apply(this, args);
      }
      return o.apply(this, a);
    }),
  );
  once('Build looks like a release', () => {
    const Build = find('android.os.Build');
    if (!Build) return false;
    if (String(Build.TAGS.value).indexOf('test-keys') >= 0) Build.TAGS.value = 'release-keys';
    return true;
  });
  once('RootBeer says not rooted', () => {
    const cls = find('com.scottyab.rootbeer.RootBeer');
    if (!cls) return false;
    let any = false;
    for (const m of ['isRooted', 'isRootedWithoutBusyBoxCheck', 'isRootedWithBusyBoxCheck']) {
      any =
        every(cls, m, function () {
          used('RootBeer says not rooted');
          return false;
        }) || any;
    }
    return any;
  });
}

function notes() {
  if (Process.findModuleByName('libflutter.so')) {
    tell('note', 'Flutter app', 'Flutter makes its own connections: it ignores the proxy and the certificates installed on the device, so its HTTPS may not show up in Traffic.');
  }
}

function all() {
  if (C.unpin) unpin();
  if (C.root) hideRoot();
  notes();
}

Java.perform(() => {
  all();
  tell('started', Java.androidVersion ? `Android ${Java.androidVersion}` : 'Android');
});

// Classes from code the app loads later (split APKs, plugins): look again.
for (const wait of [1500, 4000, 10000, 25000]) {
  setTimeout(() => Java.perform(all), wait);
}
