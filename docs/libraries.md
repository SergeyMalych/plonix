# Libraries

Apps often ship old copies of JavaScript libraries, and an old version can carry a known flaw that is easy to reach. The **Libraries** screen names the libraries in the scripts you captured, with their versions, and lists the known issues of each version.

Libraries is a tool from the [Market](market.md) (under **Tools**) that comes switched on. Its screen is under **More tools**. Remove it in the Market to hide it.

## The screen

Browse the app through Plonix so its scripts are captured. Each library and version found gets a row, in-scope first and worst known issues first. The number on a row is how many known issues that version has, coloured by the worst one; ✓ means none are known.

Pick a row to see:

- how the version was recognised: by the script's address, its file name or its content;
- each known issue: severity, a summary, its CVE or advisory ids, the versions it affects and a link to read more;
- the scripts it came in. Click one to open it in Traffic.

**Add to Findings** writes a finding with the issues listed and the scripts attached.

## Where the data comes from

Libraries and their issues are recognised with the patterns and issue list of [Retire.js](https://github.com/RetireJS/retire.js), licensed under the Apache License 2.0. A copy ships with Plonix (`store/libraries/`), so nothing is downloaded and nothing is sent. Newer issues reach Plonix with its updates.

A version only tells you the library is affected. Whether the app uses the affected part is for you to check.

Claude can read the same list with the `list_libraries` tool.
