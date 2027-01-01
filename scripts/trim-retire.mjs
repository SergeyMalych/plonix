// Trims a Retire.js jsrepository.json to what the Libraries tool reads and
// writes store/libraries/retire.json. Usage: node scripts/trim-retire.mjs <file>
import { readFileSync, writeFileSync } from 'node:fs';

const src = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const out = {};
for (const [name, v] of Object.entries(src)) {
  if (name === 'retire-example') continue;
  const ex = v.extractors || {};
  const e = {};
  for (const k of ['uri', 'filename', 'filecontent']) if (ex[k] && ex[k].length) e[k] = ex[k];
  if (!Object.keys(e).length) continue;
  const vulns = (v.vulnerabilities || []).map((x) => {
    const i = x.identifiers || {};
    const r = { below: x.below };
    if (x.atOrAbove) r.atOrAbove = x.atOrAbove;
    r.severity = x.severity || 'medium';
    const sum = (i.summary || '').trim().replace(/\s+/g, ' ');
    r.summary = sum.length > 300 ? sum.slice(0, 300).replace(/\s+\S*$/, '') + '…' : sum;
    const ids = [...(i.CVE || []), ...(i.githubID ? [i.githubID] : [])];
    if (ids.length) r.ids = ids;
    if (x.info && x.info.length) r.info = x.info.slice(0, 2);
    return r;
  });
  out[name] = { extractors: e, vulnerabilities: vulns };
}
writeFileSync(new URL('../store/libraries/retire.json', import.meta.url), JSON.stringify(out));
console.log(`${Object.keys(out).length} libraries`);
