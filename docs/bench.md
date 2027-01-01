# The Bench

The Bench is where you work on one request at a time and where you fuzz it with
many values at once. Each tab is an experiment. The switch at the top of a tab
picks one of two modes:

- **Send once** — edit a request, send it, branch it, and compare responses.
- **Fuzz** — mark positions in the request and feed lists of values through them:
  paths to find hidden endpoints, ids to walk, words, numbers. To start, pick
  **Fuzz on the Bench…** on a Traffic row, or switch an open tab to **Fuzz**.

Everything the Bench sends goes through the engine's single send path, so it can
only ever reach a host that is **accepted into scope**, exactly like a manual
send. When the host has a [client certificate](projects.md#client-certificates),
the Bench presents it and marks the response **cert · CN=…**.

![The Bench: a request on the left, its JSON response on the right, and the send history below with Restore, Branch and Finding buttons](../site/assets/studio-bench-light.webp)

## Tidy and Raw

The request editor has two views. **Tidy**, the default, reads the request for
you:

- A sign-in token shows whose it is, such as **JWT of Maya · 52 min left** or
  **session of Maya**. Plonix matches it against your [saved users](users.md)
  and the sessions it found in traffic; a token nobody owns shows who its claims
  name, or a short preview.
- A Base64 JSON value shows decoded, such as `{cart: "c_51d0", items: 2, …}`.
- The headers every browser adds (User-Agent, Accept-Language, sec-ch-ua,
  Sec-Fetch and the like) fold into one **browser headers** line, and analytics
  and consent cookies fold into one **tracking cookies** chip. **Show** opens them.

Click a token for its claims and its full value, with **Edit claims**, **Use
Dana's** (another saved user's value for the same header or cookie), **Show raw
here** and **Copy**. Tidy stays editable: type anywhere, and type over a token to
replace it. **Raw** is the editor as it always was, every byte. Both send the
same request, with the real values.

## GET ⇄ POST

The **⇄** button beside the method moves the request's parameters between the
URL and the body in one click, to see whether the server reads them from both
places:

- On a GET, **⇄ POST** turns `GET /search?q=shoes&limit=20` into a POST with
  `q=shoes&limit=20` as the body and `Content-Type: application/x-www-form-urlencoded`.
  The fields move byte for byte, as they were written.
- On a POST, PUT or PATCH, **⇄ GET** moves a form, JSON or multipart body into
  the query string and drops the body headers. JSON nests as `user[name]=…` and
  lists repeat their name; file fields of a multipart body are left out.
- **▾** picks the format: a form body, a JSON body (`{"q":"shoes","limit":"20"}`)
  or, with the **Body formats** tool from the Market (on by default), an XML body
  (`<root><q>shoes</q><limit>20</limit></root>`). Your pick is remembered, and on
  a POST it converts the body between the three in place. XML keeps its root
  element's name and nests `user[name]` as `<user><name>…</name></user>`.

Press **⇄** again, or ⇧⌘M, and the request is back exactly as it was, JSON
numbers and header order included. If you edited it in between, the parameters
move over as they now are. Each switch you send shows up in Attempts as `POST`
or `GET`, and the Fuzz panel's • marks move with their values.

## Encode on send

With the **Live encodings** tool from the Market (on by default), part of a
request can be encoded only as it goes out. Select the text, click **Encode ▾**
and pick an encoding under **Encode on send**: the text is wrapped in a mark
such as `«base64:admin»`, stays readable in the editor, and is sent as
`YWRtaW4=`.

| Mark | Sends |
| --- | --- |
| `«url:…»`, `«url-all:…»`, `«url2:…»` | URL-encoded: reserved characters, every character, or twice |
| `«base64:…»`, `«base64url:…»` | Base64, or its URL-safe form without padding |
| `«html:…»`, `«html-all:…»` | HTML entities: the five special characters, or every character |
| `«hex:…»`, `«unicode:…»`, `«js:…»` | Hex bytes, `\uXXXX` escapes, JavaScript string escapes |
| `«upper:…»`, `«lower:…»` | The text in upper or lower case |
| `«sha1:…»`, `«sha256:…»` | The hash of the text, in hex |

Marks nest and the inner one runs first: `«url:«base64:a&b»»` sends
`YSZi`, URL-encoded. They work in the URL, headers and body, and in every
request of a Fuzz run, so a payload placed between • marks inside a mark is
encoded the same way each time. A « that is not followed by one of these names
is sent as typed. A mark that is never closed stops the send with a note.
History shows what really went out.

## Send together

With the **Send together** tool (on by default, in the Market under Tools),
**⇉** beside Send sends 5, 10, 20 or 30 copies of the request so they reach the
server at the same moment. Each copy opens its own connection and sends all but
its last byte; then every last byte leaves at once. That finds limits that are
checked before they are stored: a gift card or coupon used twice, one vote
counted twice, a balance spent twice.

The answers come back grouped by status and size, so one odd answer stands out.
Each copy is kept in the tab's history and in Traffic. Copies go only to hosts
in scope, over HTTP/1.1, and never to a program that asks for paced requests.
In the demo project, the **Redeem gift card** tab pays out more than once.

## Attempts

Every send in a tab is an attempt. The **Attempts** row above the request lists
them oldest first, each with its number, status and what it changed from the one
before (`…/1042`, `POST`, `Authorization ✎`), so you can go back without
hunting through History. Click an attempt, or press ‹ and › (⌘[ and ⌘]), and
its request comes back into the editor with its response beside it. If the
editor held changes you had not sent, they wait under **Unsent edit** until you
click it. Shift-click two attempts to compare them. ⇧⌘[ and ⇧⌘] move between
the experiment tabs; each tab shows how many sends it has and a dot for the
last status.

**Show in browser** above a response opens it as a page in the capture
browser, at its own address (see [Show in browser](traffic.md#show-in-browser)).

## Comparing sends

Every send in a tab is kept in its **History**. Tick two sends and press
**Compare** (with nothing ticked, it compares the latest two). The two show side
by side, older on the left, with each one's status, time and size. Lines that
differ are marked, and unchanged stretches fold into "… N unchanged lines", so a
changed email, total or token stands out even in a long JSON body. **Response**
and **Request** switch what is compared, and **Close** hides it.

Typical uses: the same record read by two users, ids one apart, a header added
or removed, or a send before and after a change. **Branch** opens any earlier
send in a new tab, and **Restore** puts it back in the editor.

To try a variation without touching the request you have, press **⌘B** (Ctrl+B
on Windows) or **⧉** next to the tabs: the open request, edits and all, opens in
a new tab with an empty history. Anywhere else, ⌘B sends the selected request to
the Bench.

Tabs are named after their request. To give one a name of your own, like
`IDOR test`, double-click it or press **F2**, type, and press Enter (Esc keeps
the old name). Right-click a tab to rename, duplicate or close it. Names are
kept with the project.

![Compare view on the Bench: two order lookups side by side, with the changed lines highlighted](../site/assets/studio-compare-light.webp)

## Claude's suggested edits

Under the request on the Send panel, **Ask about this request** (or **✦ Ask
Claude** on selected text, or on a value the Lens spotted) asks Claude Code
about the draft you are editing, before it is sent.

Besides answering, Claude can propose a concrete edited request: say, the same
call with a different id, an extra header, a changed JSON field or a JWT with a
raised role. The proposal appears above the request as a card:

- a one-line **summary** of what Claude changed and why;
- a **diff against your draft as it is now**: the request line, headers that
  were added, removed or changed, and the body line by line. Query strings and
  form bodies are compared field by field with their values decoded, JSON
  bodies are compared pretty-printed, and a JWT is compared as its decoded
  header and claims;
- **Apply to draft** and **Discard**.

Nothing changes until you press **Apply to draft**, and applying only rewrites
the draft: the request is not sent. Read it over, edit it further if you like,
and press **Send** yourself. Right after applying, **Undo** puts your previous
draft back. If you keep editing while a proposal is open, its diff follows
your edits. A proposal Claude makes while you are on another screen, or from a
Claude Code session in a terminal, shows up when you come back to the tab.

JWTs follow the same rule as editing one in the Lens. Claude has no signing
key, so a token whose header or claims it changed **keeps its original
signature** and is marked **unsigned**: that is how you test whether the
server checks signatures. If Claude made up a signature, Plonix puts the
original one back and says so. A token Claude deliberately left without a
signature, or with `alg: none`, is kept as proposed. To send a validly signed
token, apply the edit and re-sign the token in the Lens with the key.

Claude can also suggest a request of its own, not tied to a draft: say, an
order id it saw in another user's traffic. It waits in a strip above the Bench
tabs, **Claude suggests trying**, with the method, URL and why. **Open on the
Bench** puts it in a new tab (named with a ✦) for you to read, edit and send;
**Discard** drops it.

Claude can only *propose*. It cannot apply a proposal, send it, or start
fuzzing; see [agents.md](agents.md#suggested-bench-edits).

## Fuzz

Fuzzing (a *payload run*) sends a batch of requests built from one base request. You mark the
spots that should change (the *positions*) and point one or more *lists* of
values at them.

### Marking positions

Select the part of the URL or the request you want to vary and press **•** (in
the URL) or **+ Mark position** (in the request body/headers). The selection is
wrapped in `•…•`. You can mark several positions. From the command line, type
the markers yourself:

```
plonix bench run 'https://host/api?id=•1•' --list range:1-100
```

The Fuzz panel shows the request with each marked position highlighted, so it is
always clear where the values go. Below it, each position gets a card naming
what it is (a number, an identifier, a path segment, a username, a JWT, and so
on) and where it sits, with its own list picker when a mode needs one.

### Modes

- **One at a time** (single-position) — one position changes per request while
  the others keep their base value. One list is reused for every position. Good
  for walking a single parameter through a list.
- **Lockstep** (multi-position) — every position changes together, each stepping
  through its own list by index. The run stops at the shortest list. Good for
  paired values, like a username and its matching token.
- **All combinations** (multi-position) — every combination of values across the
  positions. Each position gets its own list.

### Lists

For each position, pick a list, a **number range**, or **type your own** values.
Every picker shows a live preview of the first values and how many there are, so
you can see what a list holds before you run it. Plonix also **suggests** lists
that suit each position — identifier formats for a numeric id, path lists for a
path segment, usernames for a sign-in field — as one-click chips.

The built-in lists ship with Plonix:

```
plonix bench lists
```

More lists can be installed from the Market.

### Your own lists

Bring your own wordlist, or have Claude make one. Your lists are kept on this
computer (in `~/.plonix/my-lists/`), so every project can use them, and they
come first under **From a list**.

- **⇪ Upload** on a position's card takes a text file with one value per line,
  or drop the file on the card. It is saved to your lists under the file's name
  and picked for that position. Empty lines are skipped; a list holds up to
  50,000 values, and a longer file keeps its first 50,000.
- **Type my own**, then **Save as a list**, keeps the values you typed under a
  name.
- **✦ Make with Claude**: say what the list should hold ("API paths a Rails
  shop might have", "usernames for an HR app") and Claude Code writes it,
  fitted to the request you are running. It can glance at the project's hosts,
  endpoints and detected technology to make the list fit. The values land in an
  editable box: check them, change what you like, then **Start fuzzing** or **Save
  as a list**. Claude only writes the list; you start fuzzing. It uses Claude
  Code on this computer, like Ask Claude, and needs agent access on in
  Settings › AI agents.

Pick one of your lists to **Rename**, **Download** or **Delete** it right
there. Built-in and Market lists can be **Removed** the same way when you don't
use them; **Settings › Payload lists** shows every list, takes uploads, removes
list packs installed from the Market, and **Restores** removed lists.

From the command line:

```
plonix bench save-list "Rails paths" rails-paths.txt   # or - for stdin
plonix bench lists                                     # yours come first
plonix bench run 'https://host/•admin•' --list list:my-rails-paths
plonix bench rename-list my-rails-paths "Old Rails paths"
plonix bench delete-list my-rails-paths
plonix bench delete-list digits        # removes a built-in list from the picker
plonix bench restore-lists             # brings removed lists back
```

### Running

Every request is a scope-gated send, recorded in Traffic like any other (search
`source:replay`). A run is bounded by a **request budget** (default 1000, with a
hard ceiling) and paced by a small **delay** between requests. Tick **Send
the original first, as a baseline** to include an unmodified baseline to compare against. In the
results table, sort by status, length or time to spot the response that stands
out, open a row to read its response, and turn any row into a finding.

Fuzzing never starts on its own, and AI agents cannot start it — the run route is
in no agent mode's capabilities.

### Finding hidden endpoints

1. Open a request to the host on the Bench and switch it to **Fuzz** (or pick
   **Fuzz on the Bench…** on its row in Traffic).
2. Click the last path segment in the request. It becomes a position, and Plonix
   picks **Common paths** for it.
3. For a bigger search, open **More options › Type my own** and paste a wordlist,
   one path per line, with no leading slash.
4. Open **Options**, tick **Send the original first, as a baseline**, and press
   **Start fuzzing** (⌘↵). Sort the results by status or length: the rows that
   differ from the baseline are the paths worth a look.

### From the command line

```
# single-position sweep over a range, with a baseline
# (plonix bench fuzz is the same command)
plonix bench run 'https://host/item?id=•1•' --list range:1-5 --base

# all combinations of two lists, with a header position and a body
plonix bench run 'https://host/q?a=•x•' -X POST \
  -H 'X-Mode: •m•' --body 'q=test' \
  --mode matrix --list values:1,2 --list builtin:http-methods
```

Lists are given as `list:<id>` (any list `plonix bench lists` shows; `builtin:<id>` works too), `range:A-B[:step]`, `values:a,b,c`, `@file`
(one value per line) or `-` for stdin. `builtin:<id>` names any list in the
library — built-in or installed from the Market.

## List packs

Payload lists are shared through the [Market](market.md) as *list packs*, the
same signed-and-checked path as rule packs and filter packs. A list pack is a
JSON file:

```json
{
  "plonix_lists": 1,
  "name": "extra-wordlists",
  "version": "1.0.0",
  "description": "More starting-point lists for the Bench.",
  "author": "you",
  "lists": [
    { "id": "id-formats", "title": "Identifier formats", "values": ["0", "-1", "00000000-0000-0000-0000-000000000000"] }
  ]
}
```

Each list has a lowercase `id` (how the Bench and `--list builtin:<id>` name it),
a `title`, an optional `description`, and its `values`. A pack is data only — it
supplies values you then choose to send through the scope-gated send path; it
cannot run code, send anything, or change scope. Install one with
`plonix market install <name>`, or in the Market screen, and its lists appear in
the Bench list picker alongside the built-in ones. The lists that ship with
Plonix are the built-in `starter-lists` pack.
