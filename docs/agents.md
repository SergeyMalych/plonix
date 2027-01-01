# Agents and MCP

Plonix lets an AI agent work with your live project: the traffic you captured, the map of the target, detected technologies, scope and findings. It does this through MCP, the protocol coding agents such as Claude Code use for tools.

Agents get **read-only** access by default. They can look at everything the project holds and cannot send requests, change scope or record, edit or delete findings. The one thing they can leave behind is a *suggested edit* to a request you are editing on the Bench, which you review and apply yourself (see [Suggested Bench edits](#suggested-bench-edits)). The engine enforces this, not the agent.

When you want Claude to move faster, turn on [Yolo mode](#yolo-mode): Claude runs the Plonix tools without asking, can send requests to hosts in scope itself, and its suggestions open on the Bench by themselves.

## Connect Claude Code

In the Plonix window, open **Agents › Setup** and press **Connect Claude Code**. Plonix adds itself to Claude Code for all your projects; there is nothing to install or put on your PATH first. The button shows when Claude Code is installed on this computer.

From a terminal, the same in one command:

```sh
plonix connect claude
```

The `plonix` command comes with the app: on a Mac choose **Plonix › Install Command Line Tool…** once; on Windows the installer puts it on your PATH (open a new terminal after installing). If you build from source, `cargo install --path crates/plonix-cli` installs it.

```text
Plonix · connect Claude Code

  ✓ Agent token  ~/.plonix/agent-token  (read-only)
  ✓ Claude Code  added MCP server "plonix" for all your projects: /Users/you/.cargo/bin/plonix mcp

What the agent can do (read-only; a Bench edit is only suggested, for you to apply):
  status · search_traffic · get_request · get_insights · get_messages · list_hosts · list_endpoints · detected_tech · get_scope · list_findings · list_users · get_access_check · list_graphql_operations · get_graphql_schema · get_graphql_access_check · list_saml_messages · get_saml_message · get_saml_checks · get_smuggling_check · list_libraries · get_hidden_inputs · list_tokens · get_token_checks · list_skills · get_skill · findings_report · propose_bench_edit · propose_request
Not allowed:
  ✗ Send or replay requests
  ✗ Accept, reject or remove scope rules
  ✗ Record, edit or delete findings
  ✗ Open browsers, sign in to the window or stop the engine
  ✗ Install, update or remove anything from the Market
  ✗ See, edit, forward or drop requests held in Intercept
  ✗ Apply a suggested edit to a Bench draft, or start fuzzing (a payload run)
```

`plonix connect claude` runs `claude mcp add-json` for you. Options:

- `--scope user` (default) makes Plonix available in every project, `--scope local` only in the current directory, `--scope project` writes a shared `.mcp.json` in the current directory.
- `--print` changes nothing and prints the command and the `.mcp.json` entry to add yourself. This is also what you get when the `claude` command isn't installed.

Running it again replaces the earlier entry, so it is safe after moving or upgrading Plonix.

Then start capturing (`plonix open <target>`, or open Plonix.app) and ask Claude Code, for example:

> Use Plonix to find in-scope API endpoints that returned errors, then read the most interesting request and tell me what stands out.

> Using Plonix, list every endpoint on the target that takes an id parameter and group them by host.

> Look at Plonix scope suggestions and explain which ones really belong to the target and why.

The **Agents** screen in the Plonix window (⌘8) shows what each agent reads as it works, and its **Setup** panel lists which agents are connected and what they are allowed to do (see [The Agents screen](#the-agents-screen)).

## Other MCP clients

Any MCP client can run Plonix as a stdio server:

```json
{
  "mcpServers": {
    "plonix": { "type": "stdio", "command": "plonix", "args": ["mcp"] }
  }
}
```

Set `PLONIX_HOME` in the server's environment if your data is not in `~/.plonix`.

## Tools

| Tool | What it returns |
| --- | --- |
| `status` | Project, capture counts, scope rules, pending suggestions, proxy address |
| `search_traffic` | Captured requests matching a query (the same search language as the window and `plonix search`), newest first, with paging |
| `get_request` | One request and its response in full, with decoded bodies (clipped to `max_body_chars`) |
| `get_insights` | What stands out in a request: decodable tokens such as JWTs, personal data, secrets |
| `get_messages` | The WebSocket messages sent over the connection a handshake opened, oldest first |
| `list_hosts` | Every host seen, with request counts and scope decision |
| `list_endpoints` | Methods, paths, statuses and parameter names seen on a host |
| `detected_tech` | Technologies detected per host, with confidence and evidence |
| `get_scope` | Scope rules and suggested domains with their evidence |
| `list_findings` | Findings with severity, status, description and evidence request ids |
| `findings_report` | The findings as a Markdown report with their evidence requests and responses (bodies clipped); false positives left out unless asked for. Evidence on hosts outside scope is left out when agents see in-scope traffic only |
| `list_users` | The users you saved to test as: name, note, and which headers and cookies each carries, by name only. Credential values are never shared |
| `get_access_check` | The last Access check you ran: each request replayed as every saved user and signed out, with status, size and Plonix's notes. Rows on hosts outside scope are left out when agents see in-scope traffic only |
| `list_graphql_operations` | Each GraphQL endpoint in the traffic and its operations: kind, name, how often, who sent it, the newest request id, its query and variables |
| `get_graphql_schema` | The schema behind a GraphQL endpoint (loaded, imported, or pieced together from traffic) and how often traffic used each field |
| `get_graphql_access_check` | The last GraphQL access check on an endpoint: each operation as every saved user and signed out, whether each answer carried data, and Plonix's notes. Endpoints outside scope are left out when agents see in-scope traffic only |
| `list_saml_messages` | Each SAML message in the traffic: the request id, host and path, the kind, who it signs in, the issuer and how many signatures it carries |
| `get_saml_message` | One SAML message decoded, with the issuer, NameID, audience, validity, attributes and each signature checked against the certificate the message carries |
| `get_saml_checks` | The last SAML signature checks on a message: each changed copy, its answer and whether the app took it |
| `list_tokens` | Each JSON web token the captured requests carried: where, the request that last carried it, its algorithm, key id, who it names, issuer and expiry (never the token itself) |
| `get_token_checks` | The last token checks the person ran on a request: each changed token, its answer and whether the app took it |
| `get_hidden_inputs` | The last Hidden inputs search on a request: each query parameter, body field, header or cookie that changed the answer, what changed and the request that showed it |
| `list_libraries` | The JavaScript libraries in captured scripts: each library and version, the scripts it came in and its known issues |
| `get_smuggling_check` | The last request smuggling check on a request: each timing probe, its answer and whether it was left waiting |
| `propose_bench_edit` | Leaves a suggested edit to a Bench draft for you to review: the draft id, a summary and the complete edited request. Sends nothing and changes nothing |
| `propose_request` | Leaves a new request for you to try, such as a captured request with another id: a summary, and a captured request id to start from or the full request. It waits above the Bench with **Open on the Bench** and **Discard**. Sends nothing |
| `send_request` | **Yolo mode only.** Sends a request to a host accepted into scope and returns the response: a summary, and a captured request id to start from or the full request. Hosts outside scope are refused |

Every tool is marked read-only in its MCP annotations, except `propose_bench_edit` and `propose_request`: each stores a suggestion, so it is marked as not read-only, but it is not destructive and never reaches the network. `send_request` reaches the target, so it is marked as neither read-only nor closed-world.

## Suggested Bench edits

When you ask Claude about a request on the Bench, the prompt carries that draft's id and invites Claude to propose a concrete edit with `propose_bench_edit`. The tool takes the draft id, a short summary and the complete edited request (method, URL, headers, body).

- The engine only **stores** the proposal, in memory, for that draft. It checks that it is a request the Bench could hold (an `http`/`https` URL, a valid method and header names, no line breaks in header values, sane sizes) and keeps a few per draft. It never sends it and never touches the draft.
- The Bench shows it as a diff against your draft as it is now, with **Apply to draft** and **Discard** ([bench.md](bench.md#claudes-suggested-edits)). Applying only changes the draft; sending stays your click on **Send**, through the usual scope check.
- JWTs: Claude has no signing key, so an edited token keeps its original signature and is marked unsigned until you re-sign it in the Lens. A signature Claude made up is replaced with the original.
- Agents can only add a proposal (`POST /api/bench/proposals`). Listing, comparing, applying and discarding are yours (those routes are refused to the agent token), and so are sending and runs.
- Claude can also suggest a request of its own with `propose_request` (no draft needed). It shows in a strip above the Bench tabs, *Claude suggests trying*, with the method, URL and why; **Open on the Bench** puts it in a new tab for you to look at and send, **Discard** drops it. An agent that sees in-scope traffic only cannot suggest a request to another host.
- Switch it off in **Settings › AI agents** (*Suggest requests and edits on the Bench*): the tool disappears and the route is refused with `capability_off`.

In the in-app conversation, Claude's proposal shows up as *Suggested an edit to the request*, with **Review on the Bench** once the answer is done. A Claude Code session in a terminal can propose too, as long as you pass it the draft id from the prompt (Copy prompt and Open in Terminal include it).

## Ask Claude Code from the app

![The Ask Claude dialog: a question and the request, response, spotted values and technologies it will share, each with a token count](../site/assets/studio-ask-light.webp)

The Plonix window has an **Ask Claude** button on a request (the Lens), a finding, a host (the Map), a scope suggestion and a request you are editing on the Bench (where Claude can also [suggest an edit](#suggested-bench-edits)). It opens a sheet that:

- writes a question suited to that spot, which you can edit;
- shows exactly what will be shared, split into named parts (request, response, what Plonix spotted, technologies, endpoints, scope evidence), each with its size, and lets you untick any part;
- clips each request and response body, and estimates the total size against your limit;
- warns, and makes you confirm, when the context is larger than your limit, so a huge payload is never sent silently.

**Ask Claude** runs Claude Code on this computer and shows the answer in the sheet as it is written. The run is wired to Plonix's read-only MCP server and nothing else: your other MCP servers are not loaded, and Claude Code's shell, file, web and sub-agent tools are switched off, even if your own Claude Code settings allow them, so text hidden in captured traffic has nothing to act with. The answer is formatted with headings, lists, tables and code blocks you can copy. While it works, a line under the conversation says what Claude is doing (thinking, looking at traffic, writing the answer), how many tokens it has read and written, and how long it has taken. If Claude Code goes quiet, the sheet says so; after two minutes of silence, or five minutes in all, the run is stopped with a message saying why.

**Copy prompt** puts the prompt on your clipboard. **Open in Claude Code** writes the prompt to a private file under `$PLONIX_HOME/claude/` and opens Claude Code in a new Terminal window reading that file, so captured text never goes on a command line. If the Plonix MCP server is connected in that session, Claude Code can follow up with the read-only tools.

## The Agents screen

The Agents screen is where you work with Claude on the project as a whole:

- **Ask box.** Ask about the whole project, such as what to look at next or which hosts belong to the target. Under the box, skills start with one click (a skill that needs a host or a request id asks for it first), and a few starter questions sit next to them.
- **From Claude.** Turn on **Watch my traffic** and Claude keeps an eye on the project while you browse. When new in-scope traffic arrives and then goes quiet for a moment, Claude reads it and leaves a few items here: a short digest of what is new, notes on requests worth a look, and leads, each with one place to act on it (open the request, the Bench, a scan of that host, an access check, or a new finding). **Look now** asks Claude to look right away. Items you dismiss steer it away from suggesting similar ones. Unread items sit at the top, each with a coloured tag for its kind (a red LEAD, a blue NOTE, a green NEW for what is new) and the request it is about. The sidebar shows how many items are unread. Claude only reads: nothing is sent unless you click. Looks stop for the day once they reach the daily token limit you choose (200k by default); the day is your local day. Each pause gets at most one look, at the newest requests, and reopening a project starts watching from then on, so a project never spends tokens on old traffic by itself. The watcher is off until you turn it on.
- **Working or idle.** Next to the screen's title, a dot shows whether an agent is **Working** (Claude is looking at your traffic or answering, or a connected agent is reading the project), **Idle** (with when it was last active), or **Off**.
- **Usage by day.** The button under the inbox opens the tokens Claude used in this project each day: watching and Ask Claude, side by side, for the last 90 days.
- **Open an item.** Click an item to open it in place: the whole note, the request it is about (method, path and status, one click to open it), what to do next, **✦ Ask Claude about this** to talk it through, and everything Claude read on the look that produced it. Click it again to close it.
- **Claude and Traffic.** The right column switches between **✦ Claude**, where you ask and pick up your conversations, and **Traffic**, what agents have read. The dot on Traffic turns green while an outside agent is connected.
- **Conversations.** Every question you ask here, or with **Ask Claude** anywhere in the app, is saved with the project. Open a conversation to read it again, or ask a follow-up: Claude picks up the same session, so it remembers what was said. The newest 60 conversations are kept, and you can delete any of them.
- **Traffic.** Each request an agent makes appears in a feed in plain words, such as "GET /v1/orders/32", "Endpoints on api.example.com" or "Searched traffic for login". Click an entry to open it in Traffic, the Map, Scope or Findings. Requests an Ask Claude conversation makes appear under that conversation's title. Refused requests are marked. The feed is kept while the project is open.
- **Setup** holds the rest: who is connected, the agent settings, how to connect Claude Code or another MCP client, what agents may do, and the skills. It opens on its own when nothing has been set up yet.

Saved conversations, the inbox and the activity feed are for you only. Agents cannot read any of them.

## Settings

**Settings › AI agents** holds these choices, for all projects (stored in `$PLONIX_HOME/agents.json`, so a change made in one window reaches every open project). The Agents screen shows a summary and a link there:

- **On/off.** Turn agent access off and every agent request is refused (`agents_disabled`).
- **What agents can see.** *In-scope hosts only* (the default) limits traffic, hosts, endpoints and technologies to hosts you accepted into scope; *Everything captured* includes out-of-scope and third-party traffic.
- **Tools agents get.** Switch off groups of capabilities (captured requests, insights, the map, scope, findings, scan advice, suggesting Bench edits). A switched-off capability is refused (`capability_off`) and its MCP tools disappear from `tools/list`.
- **Yolo mode.** Off by default. See [Yolo mode](#yolo-mode).
- **Ask Claude.** The context-size limit that triggers the warning, and how far each body is clipped.

Agents can read this policy (to explain a refusal) but can never change it: the settings route is in no mode's capability list.

## How access is enforced

- `plonix mcp` signs in to the engine's local API with its own token, `~/.plonix/agent-token` (mode `0600`). It never reads the full API token.
- The engine checks every request made with the agent token against a fixed list of allowed routes (`crates/plonix-core/src/access.rs`). By default that list contains only reads, plus `POST /api/bench/proposals`, which stores a suggested Bench edit and nothing else; Yolo mode adds `POST /api/send`, and nothing more. Anything else (`/api/send`, `/api/replay`, `/api/scope/*`, `POST /api/findings`, `/api/ui/launch`, `/api/browser/open`, `/api/shutdown`, every `/api/intercept` and `/api/replace` route) is refused with `403 agent_not_allowed`, and the refusal is shown on the Agents screen.
- The API stays loopback-only. Plonix never sends captured traffic anywhere; the agent reads it on your machine.
- The data-scope and capability settings are applied in the same middleware, so an agent sees only what you allow whatever it asks for.

Captured traffic can include passwords, session cookies and API keys. Whatever the agent reads becomes part of its conversation, so connect only agents you trust with that data.

## Yolo mode

Yolo mode lets Claude act for you instead of asking at every step. Turn it on in **Settings › AI agents** (search *yolo*), from **Turn on Yolo mode…** on the Agents screen, or with `plonix yolo on`. It is off until you turn it on, and it asks you to confirm first. While it is on, a yellow **Yolo mode** pill sits in the title bar of every project window; click it to turn it off.

With Yolo mode on:

- **Claude Code stops asking.** Plonix adds the rule `mcp__plonix` to the `allow` list in Claude Code's user settings (`~/.claude/settings.json`, or `$CLAUDE_CONFIG_DIR/settings.json`), so your own Claude Code sessions run every Plonix tool without a permission prompt. Turning Yolo mode off takes the rule away again, unless you had added it yourself. Ask Claude inside Plonix never asks in either mode.
- **Claude can send requests.** The `send_request` tool appears, and the engine accepts `POST /api/send` from the agent token. Every request still goes through scope: a host you have not accepted into scope is refused before anything leaves (`out_of_scope`). What Claude sends shows in Traffic like any Bench send.
- **Suggestions open by themselves.** A request Claude suggests opens in a new Bench tab, and a suggested edit goes straight into the draft with **Undo** to put yours back. Nothing is sent by this: sending a suggestion stays your click.

What stays with you in every mode: changing scope, recording or editing findings, fuzzing (payload runs), Intercept, the Market, the browsers and the engine. Agents never send as a saved user (their cookies and tokens would come back in the request), and Claude's background look at new traffic only reads, even in Yolo mode. The daily token limit for Claude's background look still applies.

Claude Code reads its tool list when a conversation starts, so start a new conversation after turning Yolo mode on or off.

```
plonix yolo            # is it on?
plonix yolo on         # asks first; --yes for scripts
plonix yolo off
```

## Skills

Skills are playbooks for one job in Plonix (get to know a host, explain a request, review a GraphQL API, draft a finding). `plonix mcp` offers them as MCP prompts, so Claude Code lists them as `/mcp__plonix__<name>` commands, and as the `list_skills` and `get_skill` tools. A skill can only use what these settings allow: when a capability it reads is switched off, agents are not offered it. More skills come from the Market. See [market.md](market.md#skills).
