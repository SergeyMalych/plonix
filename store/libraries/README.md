# Known JavaScript library issues

`retire.json` is a trimmed copy of the vulnerability repository of
[Retire.js](https://github.com/RetireJS/retire.js) (`repository/jsrepository.json`),
taken 2026-12-31. Retire.js is licensed under the Apache License 2.0; its
license is in `LICENSE-retire.md`. Kept from each entry (summaries cut at 300 characters): the address, file name
and file content patterns that find a library and its version, and each known
issue's version range, severity, summary, identifiers and first links.

Plonix's Libraries tool reads it to name the libraries in captured scripts and
the known issues of the versions it sees. To refresh it, download the file
again and run `node scripts/trim-retire.mjs <jsrepository.json>`.
