// Builds the Frida scripts Plonix runs inside a mobile app under test into
// crates/plonix-core/src/mobile/, where Plonix ships them:
//   npm ci && npm run build
// The Android one carries frida-java-bridge (LGPL-2.0 with the wxWindows
// exception) and buffer (MIT); the iOS one needs no bridge.
import { build } from 'esbuild';
import { readFileSync, writeFileSync } from 'node:fs';

const out = new URL('../../crates/plonix-core/src/mobile/', import.meta.url);
const head = (name) =>
  `// Built by scripts/mobile-agent/build.mjs from scripts/mobile-agent/${name}; do not edit.\n` +
  `// Includes frida-java-bridge (LGPL-2.0 with the wxWindows exception) and buffer (MIT).\n`;

const android = await build({
  entryPoints: [new URL('android.js', import.meta.url).pathname],
  bundle: true,
  format: 'iife',
  platform: 'neutral',
  target: 'es2022',
  minify: true,
  legalComments: 'none',
  write: false,
});
writeFileSync(new URL('agent-android.js', out), head('android.js') + android.outputFiles[0].text);

const ios = readFileSync(new URL('ios.js', import.meta.url), 'utf8');
writeFileSync(new URL('agent-ios.js', out), `// Copied by scripts/mobile-agent/build.mjs from scripts/mobile-agent/ios.js; do not edit.\n` + ios);
console.log('built agent-android.js and agent-ios.js');
