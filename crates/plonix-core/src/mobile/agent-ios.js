// Copied by scripts/mobile-agent/build.mjs from scripts/mobile-agent/ios.js; do not edit.
// What Plonix runs inside an iOS app under test (in the iOS Simulator),
// through Frida: certificate pinning stops refusing Plonix's certificate.
//
// Pinning on iOS ends in a few system calls whichever library the app uses
// (URLSession delegates, Alamofire, AFNetworking, TrustKit): the trust
// evaluation in Security, and the custom verify callback Network.framework
// gives BoringSSL. Those are hooked natively, so no bridge is needed.
// Every hook is in a try block; each says once that it is in place.

const C = globalThis.PLONIX || { unpin: true };
const told = new Set();

function tell(kind, what, detail) {
  const key = `${kind}|${what}|${detail || ''}`;
  if (told.has(key)) return;
  told.add(key);
  send({ plonix: 1, kind, what, detail: detail || '' });
}

const done = new Set();

function exp(module, name) {
  try {
    if (module) {
      const m = Process.findModuleByName(module);
      return m ? m.findExportByName(name) : null;
    }
    return Module.findGlobalExportByName(name);
  } catch (_) {
    return null;
  }
}

function once(name, fn) {
  if (done.has(name)) return;
  try {
    if (fn()) {
      done.add(name);
      tell('ready', name);
    }
  } catch (e) {
    done.add(name);
    tell('skipped', name, String(e).slice(0, 200));
  }
}

function unpin() {
  once('Trust evaluation', () => {
    const f = exp(null, 'SecTrustEvaluateWithError');
    if (!f) return false;
    Interceptor.replace(
      f,
      new NativeCallback(
        (trust, error) => {
          tell('used', 'Trust evaluation');
          if (!error.isNull()) error.writePointer(NULL);
          return 1;
        },
        'bool',
        ['pointer', 'pointer'],
      ),
    );
    return true;
  });

  once('Old trust evaluation', () => {
    const f = exp(null, 'SecTrustEvaluate');
    if (!f) return false;
    Interceptor.replace(
      f,
      new NativeCallback(
        (trust, result) => {
          tell('used', 'Old trust evaluation');
          if (!result.isNull()) result.writeU32(1); // kSecTrustResultProceed
          return 0;
        },
        'int',
        ['pointer', 'pointer'],
      ),
    );
    return true;
  });

  // Network.framework's TLS: BoringSSL asks a callback whether the chain is good.
  const verifyOk = new NativeCallback(
    () => {
      tell('used', 'TLS verify callback');
      return 0; // ssl_verify_ok
    },
    'int',
    ['pointer', 'pointer'],
  );
  for (const name of ['SSL_set_custom_verify', 'SSL_CTX_set_custom_verify']) {
    once(`TLS verify callback (${name})`, () => {
      const f = exp('libboringssl.dylib', name);
      if (!f) return false;
      const orig = new NativeFunction(f, 'void', ['pointer', 'int', 'pointer']);
      Interceptor.replace(
        f,
        new NativeCallback(
          (ssl, mode, cb) => {
            orig(ssl, mode, verifyOk);
          },
          'void',
          ['pointer', 'int', 'pointer'],
        ),
      );
      return true;
    });
  }
}

function notes() {
  if (Process.findModuleByName('Flutter')) {
    tell('note', 'Flutter app', 'Flutter makes its own connections: it ignores the proxy and the certificates installed on the device, so its HTTPS may not show up in Traffic.');
  }
}

function all() {
  if (C.unpin) unpin();
  notes();
}

all();
tell('started', 'iOS');
for (const wait of [1000, 4000, 10000]) setTimeout(all, wait);
