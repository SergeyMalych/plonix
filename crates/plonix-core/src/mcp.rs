//! `plonix mcp`: an MCP server over stdio that lets an AI agent read the
//! live Plonix project.
//!
//! The server is another client of the engine's local API, like the CLI and
//! the window. It signs in with the agent token (`$PLONIX_HOME/agent-token`),
//! so the engine itself limits it to what agents may do (read-only today, see
//! `plonix_core::access`). Every tool here only reads, except
//! `propose_bench_edit` and `propose_request`, which leave a suggested edit
//! or request on the Bench for the user to review (see
//! `plonix_core::proposal`). No tool applies an edit or changes scope or
//! findings. Only in Yolo mode, which the user turns on, does
//! `send_request` appear: it sends a request to a host accepted into scope
//! (the engine refuses every other host) and returns the response.
//!
//! Transport: JSON-RPC 2.0, one message per line on stdin and stdout.
//! Nothing but protocol messages is written to stdout.

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use crate::paths::Home;
use serde_json::{Value, json};

use crate::client::{Client, encode};
use crate::render;

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
Plonix is the user's local web security workbench. Its engine captures the HTTP and HTTPS traffic of \
the user's browser while they test a web application, learns which domains belong to the target \
(scope), detects technologies and keeps the user's findings.

These tools give you read-only access to that live project: search and read captured requests, see \
hosts, endpoints and detected technologies, review scope and its suggestions, and read findings or export them \
as a report. You cannot send or replay requests, change scope or record, edit or delete findings; suggest those steps to the user instead. \
When the user asks about a request they are editing on the Bench (the question gives a draft id), you can suggest a concrete edited \
request with `propose_bench_edit`: it only shows the user a diff they can apply or discard, and they send it themselves. \
To suggest a new request to try (say, a captured request with another id), use `propose_request`; it waits above the Bench and the user sends it. \
`list_users` names the users the person saved to test as (never their credentials) and `get_access_check` reads their last Access check. \
For GraphQL, `list_graphql_operations` lists the operations seen and who sent them, `get_graphql_schema` reads the schema behind an endpoint \
and `get_graphql_access_check` reads the person's last GraphQL access check. \
For single sign-on, `list_saml_messages` lists the SAML messages seen, `get_saml_message` decodes one with its signatures checked \
and `get_saml_checks` reads the person's last SAML signature checks on it. \
For JSON web tokens, `list_tokens` lists the tokens seen (what each claims, its algorithm and expiry, never the token) \
and `get_token_checks` reads the person's last token checks on a request. \
`get_hidden_inputs` reads the query parameters, body fields, headers and cookies the person's last Hidden inputs search found on a request. \
`list_libraries` names the JavaScript libraries in captured scripts with their versions and the known issues of each. \
`get_smuggling_check` reads the person's last request smuggling check on a request. \
When the person tests a Windows desktop app (the Windows apps tool), `list_windows_apps`, `windows_app_checks`, `windows_app_process`, \
`windows_app_secrets`, `windows_app_activity` and `windows_app_hooks` read what Plonix sees of it; suggest what to look at next. \
For an Active Directory assessment (the Domain tool), `domain_overview`, `domain_me`, `domain_accounts`, `domain_shares`, `domain_rights` and `ldap_query` read the \
domain as the person's own account. \
The user decides what you can see: by default only hosts accepted into scope, and some tools may be switched off. \
If the user turned on Yolo mode, `send_request` is also offered: it sends a request to a host in scope and returns the response, so you can try \
your own ideas directly. Plonix refuses hosts outside scope; keep to what the user asked for, and avoid requests that delete or change their data unless they asked.

The user can install skills: playbooks for a job in Plonix (get to know a host, explain a request, \
review sign-in, check scope, draft a finding). They are offered as prompts, and through `list_skills` and \
`get_skill`. When a request matches a skill, follow it.

Start with `status`, then `search_traffic` (for example `scope:in status:5xx` or `path:/api method:POST`) \
and `get_request` for the full request and response. Captured traffic can contain credentials and \
personal data; it stays on this machine.";

/// One MCP tool: name, description, input schema, and the API call behind it.
struct Tool {
    /// The API route behind it, to hide tools the user switched off.
    route: &'static str,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    schema: fn() -> Value,
    call: fn(&Client, &Value) -> Result<String>,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "status",
        route: "/api/status",
        title: "Engine status",
        description: "Engine status: the project name, how many requests were captured, scope rules, pending scope suggestions and the proxy address.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/status")?)),
    },
    Tool {
        name: "search_traffic",
        route: "/api/traffic",
        title: "Search traffic",
        description: "Search captured HTTP traffic, newest first. Returns one line per request: id, method, status, in/out of scope, response size, content type, URL. \
Query filters (combine with spaces): host:example.com  method:POST  status:404 (or 5xx, none; several: status:4xx,5xx)  path:/api  mime:json  scope:in (or out)  source:proxy (or replay)  \"quoted phrase\"  -negated  free text (matches URL, headers and bodies). An empty query lists recent traffic.",
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query, e.g. `scope:in path:/api status:2xx`" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 30 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Skip this many results (paging)" }
                },
                "additionalProperties": false
            })
        },
        call: search,
    },
    Tool {
        name: "get_request",
        route: "/api/traffic/{id}",
        title: "Read a request",
        description: "One captured request and its response in full: request line, headers, body, status, response headers and body (decoded text; binary bodies are summarized).",
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Request id from search_traffic" },
                    "max_body_chars": { "type": "integer", "minimum": 200, "default": 20000, "description": "Clip each body to this many characters" }
                },
                "required": ["id"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let id = id_arg(a)?;
            let max = a["max_body_chars"].as_u64().unwrap_or(20_000).max(200) as usize;
            Ok(render::exchange(&c.get(&format!("/api/traffic/{id}"))?, max))
        },
    },
    Tool {
        name: "get_insights",
        route: "/api/traffic/{id}/insights",
        title: "What stands out in a request",
        description: "What stands out in one request: tokens that decode (JWT, base64, URL encoding), personal data and secrets, with where they appear and the decoded value.",
        schema: id_only,
        call: |c, a| Ok(pretty(&c.get(&format!("/api/traffic/{}/insights", id_arg(a)?))?)),
    },
    Tool {
        name: "get_messages",
        route: "/api/traffic/{id}/messages",
        title: "WebSocket messages",
        description: "The WebSocket messages sent over the connection a handshake request (status 101) opened, oldest first: direction (↑ client, ↓ server), kind, size and text.",
        schema: id_only,
        call: |c, a| Ok(render::messages(&c.get(&format!("/api/traffic/{}/messages?limit=1000", id_arg(a)?))?, 4000)),
    },
    Tool {
        name: "list_hosts",
        route: "/api/hosts",
        title: "Hosts",
        description: "Every host seen in captured traffic, busiest first, with its request count and scope decision (in, out, or undecided).",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/hosts")?;
            let items = v.as_array().cloned().unwrap_or_default();
            if items.is_empty() {
                return Ok("No hosts captured yet.".into());
            }
            Ok(format!("{:>7}  {:<5}  HOST\n{}", "REQS", "SCOPE", render::hosts(&items)))
        },
    },
    Tool {
        name: "list_endpoints",
        route: "/api/hosts/{host}/endpoints",
        title: "Endpoints on a host",
        description: "The site map of one host: every method and path seen, with hit counts, status codes and parameter names.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "host": { "type": "string", "description": "Host name, e.g. api.example.com" } },
                "required": ["host"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let host = a["host"].as_str().map(str::trim).filter(|h| !h.is_empty()).ok_or_else(|| anyhow!("`host` is required"))?;
            Ok(pretty(&c.get(&format!("/api/hosts/{}/endpoints", encode(host)))?))
        },
    },
    Tool {
        name: "detected_tech",
        route: "/api/tech",
        title: "Detected technologies",
        description: "Technologies detected on each host (frameworks, servers, CDNs, libraries) with version, confidence and the request that shows it. Optionally for one host.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "host": { "type": "string", "description": "Only this host" } },
                "additionalProperties": false
            })
        },
        call: |c, a| match a["host"].as_str().map(str::trim).filter(|h| !h.is_empty()) {
            Some(h) => Ok(pretty(&c.get(&format!("/api/tech/{}", encode(h)))?)),
            None => {
                let v = c.get("/api/tech")?;
                let hosts: Vec<Value> =
                    v.as_array().into_iter().flatten().filter(|h| h["tech"].as_array().is_some_and(|t| !t.is_empty())).cloned().collect();
                if hosts.is_empty() {
                    return Ok("No technologies detected yet.".into());
                }
                Ok(pretty(&Value::Array(hosts)))
            }
        },
    },
    Tool {
        name: "get_scope",
        route: "/api/scope",
        title: "Scope",
        description: "The current scope: domains the user accepted or rejected, plus domains Plonix suggests adding, each with the evidence that links it to the target. Only the user can change scope.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/scope")?)),
    },
    Tool {
        name: "list_findings",
        route: "/api/findings",
        title: "Findings",
        description: "Findings the user recorded: title, severity, status, description and the request ids that prove each one.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/findings")?;
            if v.as_array().is_some_and(Vec::is_empty) {
                return Ok("No findings recorded yet.".into());
            }
            Ok(pretty(&v))
        },
    },    Tool {
        name: "list_skills",
        route: "/api/skills",
        title: "Skills",
        description: "Skills the user installed: step-by-step playbooks for jobs in Plonix, such as getting to know a host or explaining a request. \
Each has a name, what it is for and the arguments it takes. Read one with get_skill and follow it.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/skills")?;
            let skills = v["skills"].as_array().cloned().unwrap_or_default();
            if skills.is_empty() {
                return Ok("No skills are available.".into());
            }
            Ok(skills
                .iter()
                .map(|s| {
                    let args: Vec<String> = s["arguments"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|a| format!("{}{}", a["name"].as_str().unwrap_or(""), if a["required"] == true { "" } else { "?" }))
                        .collect();
                    format!(
                        "{}({}): {}. {}",
                        s["name"].as_str().unwrap_or(""),
                        args.join(", "),
                        s["title"].as_str().unwrap_or(""),
                        s["description"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        },
    },
    Tool {
        name: "get_skill",
        route: "/api/skills/{name}",
        title: "Read a skill",
        description: "The instructions of one skill from list_skills, with its arguments filled in. Follow them step by step with the other Plonix tools.",
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Skill name from list_skills" },
                    "arguments": { "type": "object", "description": "The skill's arguments, such as {\"host\": \"api.example.com\"}", "additionalProperties": { "type": "string" } }
                },
                "required": ["name"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let name = a["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| anyhow!("`name` is required"))?;
            let v = c.get(&skill_path(name, &a["arguments"]))?;
            match v["prompt"].as_str() {
                Some(p) => Ok(p.to_string()),
                None => Ok(format!(
                    "{}\n\n(Not filled in: {}. Call get_skill again with arguments.)\n\n{}",
                    v["skill"]["title"].as_str().unwrap_or(name),
                    v["needs"].as_str().unwrap_or("arguments missing"),
                    v["skill"]["instructions"].as_str().unwrap_or("")
                )),
            }
        },
    },
    Tool {
        name: "findings_report",
        route: "/api/findings/export",
        title: "Findings report",
        description: "The user's findings as a Markdown report, most severe first, each with its evidence requests and responses (bodies clipped). \
By default false positives are left out; pass ids or statuses (open, confirmed, false_positive, fixed) to choose.",
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "ids": { "type": "array", "items": { "type": "integer" }, "description": "Only these finding ids" },
                    "status": { "type": "string", "description": "Comma-separated statuses, e.g. open,confirmed" }
                },
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let ids: Vec<String> = a["ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).map(|i| i.to_string()).collect();
            let status = a["status"].as_str().unwrap_or("");
            c.get_text(&format!("/api/findings/export?format=md&ids={}&status={}", encode(&ids.join(",")), encode(status)))
        },
    },
    Tool {
        name: "list_users",
        route: "/api/users/summary",
        title: "Saved users",
        description: "The users the person saved to test as (for example an admin and a customer): id, name, note, and which headers and cookies \
each one carries, by name only. Credential values are never shared. Use the names when you suggest who to compare in an Access check.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/users/summary")?;
            if v["users"].as_array().is_none_or(Vec::is_empty) {
                return Ok("No saved users yet. The person can add them on the Users screen.".into());
            }
            Ok(pretty(&v))
        },
    },
    Tool {
        name: "get_access_check",
        route: "/api/access-check/last",
        title: "Last Access check",
        description: "The last Access check the person ran: each request replayed as every saved user (and signed out), with status, size and \
the notes Plonix made, such as a customer getting the same answer as an admin. Rows marked public answered everyone the same.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/access-check/last")?;
            if v["report"].is_null() {
                return Ok("No Access check has been run yet. The person runs one from the Users screen (Access tab).".into());
            }
            Ok(pretty(&v["report"]))
        },
    },
    Tool {
        name: "list_graphql_operations",
        route: "/api/graphql",
        title: "GraphQL operations",
        description: "Every GraphQL endpoint in the traffic and the operations seen on each: kind (query or mutation), name, root fields, \
how often, who sent it (saved users or sessions found in traffic), the newest request id, and its query text and variables.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/graphql")?;
            if v["endpoints"].as_array().is_none_or(Vec::is_empty) {
                return Ok("No GraphQL requests in the traffic yet.".into());
            }
            Ok(pretty(&v["endpoints"]))
        },
    },
    Tool {
        name: "get_graphql_schema",
        route: "/api/graphql/schema",
        title: "GraphQL schema",
        description: "The schema behind a GraphQL endpoint: loaded from the server or a file by the person, otherwise pieced together from \
traffic and error hints (`source` says which). Types with their fields, argument types, and `usage`: how often traffic used each Type.field. \
Root fields with no usage were never seen called.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "url": { "type": "string", "description": "The endpoint URL, as list_graphql_operations gives it" } },
                "required": ["url"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let url = a["url"].as_str().map(str::trim).filter(|u| !u.is_empty()).ok_or_else(|| anyhow!("`url` is required"))?;
            Ok(pretty(&c.get(&format!("/api/graphql/schema?url={}", encode(url)))?))
        },
    },
    Tool {
        name: "get_graphql_access_check",
        route: "/api/graphql/access",
        title: "Last GraphQL access check",
        description: "The last GraphQL access check the person ran on an endpoint: each operation sent as every saved user and signed out, \
whether each answer carried data or an error, and Plonix's notes, such as one user getting the same data as another user's own request. \
Rows with `look: true` are worth a look; `public` rows answered everyone the same.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "url": { "type": "string", "description": "The endpoint URL, as list_graphql_operations gives it" } },
                "required": ["url"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let url = a["url"].as_str().map(str::trim).filter(|u| !u.is_empty()).ok_or_else(|| anyhow!("`url` is required"))?;
            let v = c.get(&format!("/api/graphql/access?url={}", encode(url)))?;
            if v["report"].is_null() {
                return Ok("No GraphQL access check has been run on that endpoint. The person runs one from the GraphQL screen (Access tab).".into());
            }
            Ok(pretty(&v["report"]))
        },
    },
    Tool {
        name: "list_saml_messages",
        route: "/api/saml",
        title: "SAML messages",
        description: "Every SAML message in the traffic (SAMLResponse or SAMLRequest, in a query string or a form): the request id, \
host and path, the kind (Response, AuthnRequest…), who it signs in (NameID), the issuer and how many XML signatures it carries.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/saml")?;
            if v["messages"].as_array().is_none_or(Vec::is_empty) {
                return Ok("No SAML messages in the traffic yet.".into());
            }
            Ok(pretty(&v["messages"]))
        },
    },
    Tool {
        name: "get_saml_message",
        route: "/api/saml/message",
        title: "SAML message",
        description: "One SAML message decoded: the XML laid out for reading, and a summary with the issuer, NameID, audience, validity window, \
attributes and each signature: what it covers, its algorithms, whether its digest and value match the certificate the message carries \
(not whether the app trusts it), and that certificate.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "id": { "type": "integer", "description": "The request id, as list_saml_messages gives it" } },
                "required": ["id"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let id = a["id"].as_i64().ok_or_else(|| anyhow!("`id` is required"))?;
            Ok(pretty(&c.get(&format!("/api/saml/message?id={id}"))?))
        },
    },
    Tool {
        name: "get_saml_checks",
        route: "/api/saml/test",
        title: "Last SAML signature checks",
        description: "The last SAML signature checks the person ran on a message: the original sent again, then each changed copy \
(no signature, changed with the signature kept, signed with a new key, a comment in the name, eight ways of wrapping a signed part), \
each answer's status and redirect, and `verdict`: accepted (answered like the original), refused (like a broken signature), different or unclear.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "id": { "type": "integer", "description": "The request id, as list_saml_messages gives it" } },
                "required": ["id"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let id = a["id"].as_i64().ok_or_else(|| anyhow!("`id` is required"))?;
            let v = c.get(&format!("/api/saml/test?id={id}"))?;
            if v["rows"].as_array().is_none_or(Vec::is_empty) {
                return Ok("No SAML checks have been run on that message. The person runs them from the SAML screen (Checks tab).".into());
            }
            Ok(pretty(&v))
        },
    },
    Tool {
        name: "list_tokens",
        route: "/api/tokens",
        title: "JSON web tokens",
        description: "Every JSON web token the captured requests carried, once each: where (header, cookie, query or body, and its name), \
the request id that last carried it, how many requests did, and what it says: alg, kid, who it names, issuer, expiry and whether it is unsigned. \
The token itself is cut short: tokens are the person's credentials.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/tokens")?;
            if v["tokens"].as_array().is_none_or(Vec::is_empty) {
                return Ok("No JSON web tokens in the traffic yet.".into());
            }
            Ok(pretty(&v["tokens"]))
        },
    },
    Tool {
        name: "get_token_checks",
        route: "/api/tokens/test",
        title: "Last token checks",
        description: "The last token checks the person ran on a request: the original sent again, then each changed copy of its token \
(signature removed, alg none, changed with the signature kept, signed with a key in the header, the app's public key used as a secret, \
signed with a guessed secret, expired), each answer's status, and `verdict`: accepted (answered like the original), refused (like a broken signature), different or unclear.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "id": { "type": "integer", "description": "The request id, as list_tokens gives it" } },
                "required": ["id"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let id = a["id"].as_i64().ok_or_else(|| anyhow!("`id` is required"))?;
            let v = c.get(&format!("/api/tokens/test?id={id}"))?;
            if v["rows"].as_array().is_none_or(Vec::is_empty) {
                return Ok("No token checks have been run on that request. The person runs them from the Tokens screen (Checks tab).".into());
            }
            Ok(pretty(&v))
        },
    },
    Tool {
        name: "get_hidden_inputs",
        route: "/api/hidden",
        title: "Hidden inputs found",
        description: "The last Hidden inputs search the person ran on a request: the query parameters, body fields, headers and cookies \
that change its answer although the captured request never sends them, each with `why` (the value came back, another status, \
a header added or dropped, a longer or shorter answer) and the request that showed it.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "id": { "type": "integer", "description": "The request id, as the traffic tools give it" } },
                "required": ["id"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let id = a["id"].as_i64().ok_or_else(|| anyhow!("`id` is required"))?;
            let v = c.get(&format!("/api/hidden?id={id}"))?;
            if v["last"].is_null() {
                return Ok("No Hidden inputs search has been run on that request. The person runs one from Traffic (right-click › Find hidden inputs).".into());
            }
            Ok(pretty(&v))
        },
    },
    Tool {
        name: "list_libraries",
        route: "/api/libraries",
        title: "JavaScript libraries",
        description: "The JavaScript libraries found in captured scripts (from the Retire.js patterns): each library and version, how it was \
recognised, the scripts it was in, and its known issues with severity, summary, CVE or advisory ids and links. Worst first, in-scope first.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/libraries")?;
            if v["libraries"].as_array().is_none_or(Vec::is_empty) {
                return Ok(format!("No known library found in {} captured scripts.", v["scripts"]));
            }
            Ok(pretty(&v))
        },
    },
    Tool {
        name: "get_smuggling_check",
        route: "/api/smuggling",
        title: "Last request smuggling check",
        description: "The last request smuggling check the person ran on a request: how long a plain copy took, then each timing probe (CL.TE or TE.CL, and how Transfer-Encoding was written), whether it was left waiting (no answer in time, or 504/408) and whether a repeat was too. `flagged` probes are worth a closer, careful look by the person.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "id": { "type": "integer", "description": "The request id" } },
                "required": ["id"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let id = a["id"].as_i64().ok_or_else(|| anyhow!("`id` is required"))?;
            let v = c.get(&format!("/api/smuggling?id={id}"))?;
            if v["report"].is_null() {
                return Ok("No smuggling check has been run on that request. The person runs it from Traffic (right-click, Check request smuggling).".into());
            }
            Ok(pretty(&v["report"]))
        },
    },
    Tool {
        name: "list_windows_apps",
        route: "/api/winapps/apps",
        title: "Windows apps",
        description: "The desktop apps running on the person's Windows PC (the Windows apps tool): program name, window title and process ids. \
Use a program name as `app` in the other windows_app tools.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/winapps/apps")?)),
    },
    Tool {
        name: "windows_app_checks",
        route: "/api/winapps/checks",
        title: "Windows app checks",
        description: "Checks for a Windows desktop app: signature, whether the person can write to its folder or the folders of its DLLs, \
services and scheduled tasks that run its files, the account it runs as, ports open beyond this PC, and secrets kept in its files. \
Each says `look` (worth a closer look), `ok` or `unknown`, with the items behind it. Suggest next steps; the person runs them.",
        schema: app_schema,
        call: |c, a| Ok(pretty(&c.get(&format!("/api/winapps/checks?app={}", encode(app_arg(a)?)))?)),
    },
    Tool {
        name: "windows_app_process",
        route: "/api/winapps/process",
        title: "Windows app process",
        description: "What a Windows app is made of: file, publisher, signature, command line, account, modules (those from outside Windows first), \
child processes and listening ports.",
        schema: app_schema,
        call: |c, a| Ok(pretty(&c.get(&format!("/api/winapps/process?app={}", encode(app_arg(a)?)))?)),
    },
    Tool {
        name: "windows_app_secrets",
        route: "/api/winapps/secrets",
        title: "Windows app secrets at rest",
        description: "Secret-looking values a Windows app keeps: in config files in its folder and data folders, its registry keys, and saved \
Windows credentials that name it. Each with where it is, the line, and the value.",
        schema: app_schema,
        call: |c, a| Ok(pretty(&c.get(&format!("/api/winapps/secrets?app={}", encode(app_arg(a)?)))?)),
    },
    Tool {
        name: "windows_app_activity",
        route: "/api/winapps/watch",
        title: "Windows app activity",
        description: "What Watch saw the app do (files, registry keys, connections, processes, grouped with counts), when the person ran Watch.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/winapps/watch")?)),
    },
    Tool {
        name: "windows_app_hooks",
        route: "/api/winapps/hooks",
        title: "Calls hooked inside a Windows app",
        description: "Calls seen inside the app while the person hooks it: TLS plain text before encryption, HTTP requests it builds, connections, \
DPAPI protect and unprotect data, encryption and hashing, programs started, and optionally files, registry and libraries. Data comes as text and hex previews.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/winapps/hooks")?;
            if v["calls"].as_array().is_none_or(Vec::is_empty) {
                return Ok(format!("No hooked calls. Hook state: {}. The person presses Hook on the Process tab of Windows apps.", v["status"]["state"].as_str().unwrap_or("idle")));
            }
            Ok(pretty(&json!({ "status": v["status"], "calls": v["calls"] })))
        },
    },
    Tool {
        name: "list_mobile_devices",
        route: "/api/mobile/status",
        title: "Mobile devices",
        description: "Android devices and iOS simulators the Mobile tool can use: each one's id (`device`), model, Android or iOS version and whether it runs. \
Use `platform` (android or ios) and `device` in the other mobile tools.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/mobile/status")?;
            Ok(pretty(&json!({ "android": v["android"]["devices"], "ios": v["ios"]["state"]["devices"], "frida": { "running": v["frida"]["running"], "app": v["frida"]["app"] } })))
        },
    },
    Tool {
        name: "list_mobile_apps",
        route: "/api/mobile/apps",
        title: "Apps on a mobile device",
        description: "The apps the person installed on an Android device or iOS simulator, with their ids (`app`).",
        schema: mobile_schema,
        call: |c, a| Ok(pretty(&c.get(&format!("/api/mobile/apps?{}", mobile_query(a, false)?))?)),
    },
    Tool {
        name: "mobile_app_checks",
        route: "/api/mobile/checks",
        title: "Mobile app checks",
        description: "What an app's manifest (Android) or Info.plist (iOS) says, as a tester reads it: debuggable, backups, plain HTTP, exported components and \
the permissions they need, links the app opens, and secrets kept in its settings files. Suggest what to test next; the person runs it.",
        schema: mobile_app_schema,
        call: |c, a| Ok(pretty(&c.get(&format!("/api/mobile/checks?{}", mobile_query(a, true)?))?)),
    },
    Tool {
        name: "mobile_app_log",
        route: "/api/mobile/logs",
        title: "Mobile app log",
        description: "The app's recent log lines (logcat on Android, the unified log on the iOS Simulator). Look for tokens, personal data and errors it writes.",
        schema: mobile_app_schema,
        call: |c, a| {
            let v = c.get(&format!("/api/mobile/logs?{}", mobile_query(a, true)?))?;
            let log = v["log"].as_str().unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(400).collect();
            Ok(if tail.is_empty() { "The app has written nothing to its log lately.".into() } else { tail.into_iter().rev().collect::<Vec<_>>().join("\n") })
        },
    },
    Tool {
        name: "mobile_frida",
        route: "/api/mobile/frida",
        title: "Frida inside a mobile app",
        description: "What Plonix's Frida script reported inside the app the person opened with Frida: which pinning and root checks it found and switched off, \
and for which hosts.",
        schema: no_args,
        call: |c, _| {
            let v = c.get("/api/mobile/frida")?;
            if v["events"].as_array().is_none_or(Vec::is_empty) {
                return Ok("Frida is not running in an app. The person opens an app with Frida from the Mobile screen.".into());
            }
            Ok(pretty(&v))
        },
    },
    Tool {
        name: "domain_overview",
        route: "/api/domain/overview",
        title: "Domain overview",
        description: "The Active Directory domain of the person's Windows PC (the Domain tool): domain and forest, domain controllers, trusts, \
password and lockout policy, machine account quota, user and computer counts.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/domain/overview")?)),
    },
    Tool {
        name: "domain_me",
        route: "/api/domain/me",
        title: "Signed-in domain account",
        description: "The person's own domain account: name, SID, DN, every group in its sign-in token (nested included) and its admin-like groups.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/domain/me")?)),
    },
    Tool {
        name: "domain_accounts",
        route: "/api/domain/accounts",
        title: "Domain accounts worth a look",
        description: "Domain accounts worth a look, by kind: user accounts with a service name, no Kerberos pre-authentication, unconstrained, \
constrained and resource-based delegation, admin accounts, passwords that never expire or are not required, passwords in descriptions, \
computers whose LAPS password the person can read. Each with why it matters.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/domain/accounts")?)),
    },
    Tool {
        name: "domain_shares",
        route: "/api/domain/shares",
        title: "Domain shares",
        description: "Shares found by the person's last share sweep in the Domain tool: host, share, whether they can read or write it, and files whose names suggest scripts, configs or credentials.",
        schema: no_args,
        call: |c, _| Ok(pretty(&c.get("/api/domain/shares")?)),
    },
    Tool {
        name: "ldap_query",
        route: "/api/domain/query",
        title: "LDAP search",
        description: "Runs one read-only LDAP search in the person's domain as their own account, and returns the rows. Keep searches narrow.",
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "An LDAP filter, e.g. (&(objectCategory=person)(adminCount=1))" },
                    "attributes": { "type": "array", "items": { "type": "string" }, "description": "Attributes to return, e.g. [\"sAMAccountName\", \"description\"]" },
                    "base": { "type": "string", "description": "Base DN; the domain when empty" },
                    "max": { "type": "integer", "description": "Most rows to return, default 200" }
                },
                "required": ["filter", "attributes"],
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let filter = a["filter"].as_str().map(str::trim).filter(|f| !f.is_empty()).ok_or_else(|| anyhow!("`filter` is required"))?;
            let attrs: Vec<&str> = a["attributes"].as_array().map(|v| v.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let max = a["max"].as_u64().unwrap_or(200).min(2000);
            let base = a["base"].as_str().unwrap_or("");
            Ok(pretty(&c.get(&format!("/api/domain/query?filter={}&attributes={}&base={}&max={max}", encode(filter), encode(&attrs.join(",")), encode(base)))?))
        },
    },
    Tool {
        name: "domain_rights",
        route: "/api/domain/rights",
        title: "Paths to a domain group",
        description: "Who can act on a domain group or account (default Domain Admins) through membership, ownership and permissions, and the \
shortest paths from the person's own account to it. Reads permissions a few steps back; slow on big domains.",
        schema: || {
            json!({
                "type": "object",
                "properties": { "target": { "type": "string", "description": "A group or account name, such as Domain Admins" } },
                "additionalProperties": false
            })
        },
        call: |c, a| {
            let t = a["target"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Domain Admins");
            Ok(pretty(&c.get(&format!("/api/domain/rights?target={}", encode(t)))?))
        },
    },
];

/// The route behind `propose_bench_edit`: the one tool that is not a pure
/// read. It stores a suggestion; it cannot send, apply or change anything.
const PROPOSE_ROUTE: &str = "/api/bench/proposals";

const PROPOSE: Tool = Tool {
    name: "propose_bench_edit",
    route: PROPOSE_ROUTE,
    title: "Suggest an edit to a Bench request",
    description: "Suggest a concrete edited version of a request the user is editing on the Plonix Bench. Pass the draft_id from the user's question, \
a short summary of what you changed and why, and the complete edited request: method, url, headers and body (unchanged parts included). \
This sends nothing and changes nothing: Plonix shows the user a diff against their draft with Apply and Discard, and the user sends it \
themselves if they want to. You have no signing key, so a JWT you edit keeps its original signature and is shown as not re-signed.",
    schema: || {
        json!({
            "type": "object",
            "properties": {
                "draft_id": { "type": "string", "description": "The Bench draft id from the user's question" },
                "summary": { "type": "string", "description": "What you changed and why, in a sentence or two" },
                "method": { "type": "string", "description": "HTTP method, e.g. POST" },
                "url": { "type": "string", "description": "Full URL with query string" },
                "headers": {
                    "type": "array",
                    "description": "Every request header, in order",
                    "items": {
                        "type": "object",
                        "properties": { "name": { "type": "string" }, "value": { "type": "string" } },
                        "required": ["name", "value"],
                        "additionalProperties": false
                    }
                },
                "body": { "type": "string", "description": "The request body as text; empty for none" }
            },
            "required": ["draft_id", "method", "url"],
            "additionalProperties": false
        })
    },
    call: |c, a| {
        let p = c.post(PROPOSE_ROUTE, proposal_body(a)?)?;
        Ok(format!(
            "Suggested edit #{} is waiting on the Bench for the user to review as a diff. Nothing was sent: the user decides whether to apply it, and sends it themselves.",
            p["id"]
        ))
    },
};

const PROPOSE_NEW: Tool = Tool {
    name: "propose_request",
    route: PROPOSE_ROUTE,
    title: "Suggest a request to try",
    description: "Suggest a new request for the user to try on the Plonix Bench, such as a captured request with an id or a parameter changed. \
Pass a short summary of what it tests and why, and either base_id (a captured request id: its method, URL, headers and body are used for \
anything you leave out) or the full request. This sends nothing: Plonix shows the suggestion above the Bench with Open and Discard, and the \
user reviews it and sends it themselves.",
    schema: || {
        json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "What the request tests and why, in a sentence or two" },
                "base_id": { "type": "integer", "description": "A captured request id to start from" },
                "method": { "type": "string", "description": "HTTP method, e.g. GET" },
                "url": { "type": "string", "description": "Full URL with query string" },
                "headers": {
                    "type": "array",
                    "description": "Every request header, in order (replaces the base request's headers)",
                    "items": {
                        "type": "object",
                        "properties": { "name": { "type": "string" }, "value": { "type": "string" } },
                        "required": ["name", "value"],
                        "additionalProperties": false
                    }
                },
                "body": { "type": "string", "description": "The request body as text" }
            },
            "required": ["summary"],
            "additionalProperties": false
        })
    },
    call: |c, a| {
        let base = base_request(c, a)?;
        let p = c.post(PROPOSE_ROUTE, new_request_body(a, base.as_ref())?)?;
        Ok(format!(
            "Suggested request #{} is waiting above the Bench for the user to open and review. Nothing was sent: the user decides whether to send it.",
            p["id"]
        ))
    },
};

/// The route behind `send_request`, offered only in Yolo mode.
const SEND_ROUTE: &str = "/api/send";

const SEND: Tool = Tool {
    name: "send_request",
    route: SEND_ROUTE,
    title: "Send a request (Yolo mode)",
    description: "Send an HTTP request to a host the user accepted into scope, and read the response. Offered only while the user has Yolo mode on. \
Pass a short summary of what it tests, and either base_id (a captured request id: its method, URL, headers and body are used for anything \
you leave out) or the full request. Plonix refuses hosts outside scope, and the request shows in the user's Traffic as sent by you. \
Keep to what the user asked for, and do not send requests that delete or change data unless they asked for that.",
    schema: || {
        json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "What the request tests and why, in a sentence" },
                "base_id": { "type": "integer", "description": "A captured request id to start from" },
                "method": { "type": "string", "description": "HTTP method, e.g. GET" },
                "url": { "type": "string", "description": "Full URL with query string; the host must be in scope" },
                "headers": {
                    "type": "array",
                    "description": "Every request header, in order (replaces the base request's headers)",
                    "items": {
                        "type": "object",
                        "properties": { "name": { "type": "string" }, "value": { "type": "string" } },
                        "required": ["name", "value"],
                        "additionalProperties": false
                    }
                },
                "body": { "type": "string", "description": "The request body as text" },
                "max_body_chars": { "type": "integer", "minimum": 200, "default": 20000, "description": "Clip the response body to this many characters" }
            },
            "required": ["summary"],
            "additionalProperties": false
        })
    },
    call: |c, a| {
        let mut args = a.clone();
        if let Some(o) = args.as_object_mut() {
            o.remove("max_body_chars");
        }
        let base = base_request(c, &args)?;
        let p = new_request_body(&args, base.as_ref())?;
        let ex = c.post(SEND_ROUTE, json!({ "method": p["method"], "url": p["url"], "headers": p["headers"], "body": p["body"] }))?;
        let max = a["max_body_chars"].as_u64().unwrap_or(20_000).max(200) as usize;
        Ok(render::exchange(&ex, max))
    },
};

/// The captured request `base_id` names, if any.
fn base_request(c: &Client, a: &Value) -> Result<Option<Value>> {
    match a.get("base_id").filter(|v| !v.is_null()) {
        Some(v) => {
            let id = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim_start_matches('#').parse().ok()));
            let id = id.ok_or_else(|| anyhow!("`base_id` must be a request id number"))?;
            Ok(Some(c.get(&format!("/api/traffic/{id}"))?))
        }
        None => Ok(None),
    }
}

/// The draft id the Bench reads suggested new requests from.
const NEW_DRAFT: &str = "new";

/// A suggested new request: the tool's arguments over the base request.
fn new_request_body(a: &Value, base: Option<&Value>) -> Result<Value> {
    let summary = a["summary"].as_str().map(str::trim).unwrap_or("");
    if summary.is_empty() {
        return Err(anyhow!("`summary` is required: say what the request tests"));
    }
    let mut args = a.clone();
    args["draft_id"] = json!(NEW_DRAFT);
    if let Some(b) = base {
        for (k, from) in [("method", "method"), ("url", "url")] {
            if args[k].as_str().is_none_or(|v| v.trim().is_empty()) {
                args[k] = b[from].clone();
            }
        }
        if args["headers"].is_null() {
            args["headers"] = b["req_headers"].clone();
        }
        if args["body"].is_null() {
            args["body"] = json!(b["req_text"].as_str().unwrap_or(""));
        }
    }
    let body = proposal_body(&args)?;
    if body["method"].as_str().is_none_or(str::is_empty) || body["url"].as_str().is_none_or(str::is_empty) {
        return Err(anyhow!("give a method and url, or a base_id to start from"));
    }
    Ok(body)
}

/// The engine's proposal body from the tool's arguments. Headers may come as
/// `{name, value}` objects or `[name, value]` pairs.
fn proposal_body(a: &Value) -> Result<Value> {
    let s = |k: &str| a[k].as_str().map(str::trim).unwrap_or("").to_string();
    let draft = s("draft_id");
    if draft.is_empty() {
        return Err(anyhow!("`draft_id` is required: use the draft id from the user's question"));
    }
    let mut headers = vec![];
    for h in a["headers"].as_array().into_iter().flatten() {
        let pair = match h {
            Value::Object(o) => (o.get("name").and_then(Value::as_str), o.get("value").and_then(Value::as_str)),
            Value::Array(v) if v.len() == 2 => (v[0].as_str(), v[1].as_str()),
            _ => (None, None),
        };
        match pair {
            (Some(k), Some(v)) => headers.push(json!([k, v])),
            _ => return Err(anyhow!("each header needs a name and a value")),
        }
    }
    Ok(json!({ "draft": draft, "summary": s("summary"), "method": s("method"), "url": s("url"), "headers": headers, "body": a["body"].as_str().unwrap_or("") }))
}

fn all_tools() -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().chain([&PROPOSE, &PROPOSE_NEW, &SEND])
}

/// The API path that reads a skill with its arguments filled in.
fn skill_path(name: &str, args: &Value) -> String {
    let mut path = format!("/api/skills/{}", encode(name));
    let pairs: Vec<String> = args
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let v = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            Some(format!("{}={}", encode(k), encode(&v)))
        })
        .collect();
    if !pairs.is_empty() {
        path.push('?');
        path.push_str(&pairs.join("&"));
    }
    path
}

fn app_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "app": { "type": "string", "description": "The app's program name, as list_windows_apps gives it, e.g. acme.exe" } },
        "required": ["app"],
        "additionalProperties": false
    })
}

fn app_arg(a: &Value) -> Result<&str> {
    a["app"].as_str().map(str::trim).filter(|u| !u.is_empty()).ok_or_else(|| anyhow!("`app` is required"))
}

fn mobile_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "platform": { "type": "string", "enum": ["android", "ios"] },
            "device": { "type": "string", "description": "The device id from list_mobile_devices: an adb serial or a simulator udid" }
        },
        "required": ["platform", "device"],
        "additionalProperties": false
    })
}

fn mobile_app_schema() -> Value {
    let mut s = mobile_schema();
    s["properties"]["app"] = json!({ "type": "string", "description": "The app id from list_mobile_apps, e.g. com.example.shop" });
    s["required"] = json!(["platform", "device", "app"]);
    s
}

fn mobile_query(a: &Value, app: bool) -> Result<String> {
    let get = |k: &str| a[k].as_str().map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| anyhow!("`{k}` is required"));
    let mut q = format!("platform={}&device={}", encode(get("platform")?), encode(get("device")?));
    if app {
        q.push_str(&format!("&app={}", encode(get("app")?)));
    }
    Ok(q)
}

fn no_args() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn id_only() -> Value {
    json!({
        "type": "object",
        "properties": { "id": { "type": "integer", "description": "Request id from search_traffic" } },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn id_arg(a: &Value) -> Result<i64> {
    a["id"]
        .as_i64()
        .or_else(|| a["id"].as_str().and_then(|s| s.trim_start_matches('#').parse().ok()))
        .ok_or_else(|| anyhow!("`id` must be a request id number"))
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn search(c: &Client, a: &Value) -> Result<String> {
    let q = a["query"].as_str().unwrap_or("").trim();
    let limit = a["limit"].as_u64().unwrap_or(30).clamp(1, 200);
    let offset = a["offset"].as_u64().unwrap_or(0);
    let v = c.get(&format!("/api/traffic?q={}&limit={limit}&offset={offset}", encode(q)))?;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    let total = v["total"].as_u64().unwrap_or(0);
    if items.is_empty() {
        return Ok(if q.is_empty() { "Nothing captured yet.".into() } else { format!("No traffic matches `{q}`.") });
    }
    let shown = offset + items.len() as u64;
    let more = if shown < total { format!("; next page: offset {shown}") } else { String::new() };
    Ok(format!(
        "{:>6}  {:<7} {:>3}  {}  {:>8}  {:<16} URL\n{}\n{} of {total} match(es){more}. Read one with get_request.",
        "ID",
        "METHOD",
        "ST",
        "SCP",
        "SIZE",
        "TYPE",
        render::traffic_table(&items).trim_end(),
        items.len()
    ))
}

/// The tool names, for `plonix connect` output and tests.
pub fn tool_names() -> Vec<&'static str> {
    all_tools().map(|t| t.name).collect()
}

/// Set by Plonix for the MCP server of an Ask Claude run inside the app:
/// the name the server reports itself under, whatever the client says.
pub const CLIENT_ENV: &str = "PLONIX_MCP_CLIENT";
/// The client name of Ask Claude runs inside the app, before `/<run id>`.
pub const ASK_CLIENT: &str = "plonix-ask";
/// The client name of the background watcher's runs, before `/<run id>`.
pub const WATCH_CLIENT: &str = "plonix-watch";
/// The client name of runs that make a Bench list, before `/<run id>`.
pub const LISTS_CLIENT: &str = "plonix-lists";

/// The name this server starts under: [`CLIENT_ENV`] when set.
fn fixed_name() -> Option<String> {
    std::env::var(CLIENT_ENV).ok().map(|n| n.trim().chars().take(64).collect::<String>()).filter(|n| !n.is_empty())
}

struct Server {
    home: Home,
    /// The connected client's name, sent to the engine so the Agents screen
    /// can show who is connected.
    client_name: Arc<Mutex<String>>,
}

impl Server {
    fn client(&self) -> Result<Client> {
        let name = self.client_name.lock().unwrap().clone();
        Client::connect_agent(&self.home, &name)
    }

    /// Tools the user has not switched off in Settings › AI agents, and
    /// `send_request` only in Yolo mode. With no engine to ask, every tool
    /// but `send_request` is listed; the engine still refuses calls.
    fn available(&self) -> impl Iterator<Item = &'static Tool> {
        let routes: Option<Vec<String>> = self.client().and_then(|c| c.get("/api/agents")).ok().map(|v| {
            v["capabilities"].as_array().into_iter().flatten().filter_map(|c| c["path"].as_str().map(String::from)).collect()
        });
        all_tools().filter(move |t| match &routes {
            Some(r) => r.iter().any(|p| p == t.route),
            None => t.route != SEND_ROUTE,
        })
    }

    fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        // Notifications (no id) get no response.
        let id = match id {
            Some(id) if !id.is_null() => id,
            _ => {
                if method == "notifications/initialized" {
                    // Say hello so the Agents screen shows the connection right away.
                    let _ = self.client().and_then(|c| c.get("/api/agents"));
                }
                return None;
            }
        };
        let result = match method {
            "initialize" => Ok(self.initialize(&msg["params"])),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.available().map(tool_json).collect::<Vec<_>>() })),
            "tools/call" => self.call(&msg["params"]),
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": self.prompts() })),
            "prompts/get" => self.prompt(&msg["params"]),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        if let Some(name) = params["clientInfo"]["name"].as_str().filter(|n| !n.trim().is_empty() && fixed_name().is_none()) {
            *self.client_name.lock().unwrap() = name.trim().chars().take(32).collect();
        }
        let asked = params["protocolVersion"].as_str().unwrap_or("");
        let version = if PROTOCOL_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSIONS[0] };
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false }, "prompts": { "listChanged": false } },
            "serverInfo": { "name": "plonix", "title": "Plonix", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    /// Skills the agent may use, as MCP prompts. With no engine, none.
    fn prompts(&self) -> Vec<Value> {
        let Ok(v) = self.client().and_then(|c| c.get("/api/skills")) else { return vec![] };
        v["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                let args: Vec<Value> = s["arguments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| json!({ "name": a["name"], "description": a["description"], "required": a["required"] }))
                    .collect();
                json!({ "name": s["name"], "title": s["title"], "description": s["description"], "arguments": args })
            })
            .collect()
    }

    fn prompt(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params["name"].as_str().unwrap_or("").trim();
        if name.is_empty() {
            return Err((-32602, "`name` is required".into()));
        }
        let v = self.client().and_then(|c| c.get(&skill_path(name, &params["arguments"]))).map_err(|e| (-32602, format!("{e:#}")))?;
        let Some(text) = v["prompt"].as_str() else {
            return Err((-32602, v["needs"].as_str().unwrap_or("missing arguments").to_string()));
        };
        Ok(json!({
            "description": v["skill"]["description"],
            "messages": [{ "role": "user", "content": { "type": "text", "text": text } }],
        }))
    }

    fn call(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params["name"].as_str().unwrap_or("");
        let Some(tool) = all_tools().find(|t| t.name == name) else {
            return Err((-32602, format!("unknown tool: {name}. Plonix tools only read (and suggest requests on the Bench): {}", tool_names().join(", "))));
        };
        let args = if params["arguments"].is_object() { params["arguments"].clone() } else { json!({}) };
        let out = self.client().and_then(|c| (tool.call)(&c, &args));
        Ok(match out {
            Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
            Err(e) => {
                json!({ "content": [{ "type": "text", "text": format!("{e:#}") }], "isError": true })
            }
        })
    }
}

fn tool_json(t: &Tool) -> Value {
    // Suggesting a Bench edit or a request stores something, so it is not
    // marked read-only, but it never reaches the network or changes the
    // project. Sending (Yolo mode only) reaches the in-scope target.
    let reads = t.route != PROPOSE_ROUTE && t.route != SEND_ROUTE;
    json!({
        "name": t.name,
        "title": t.title,
        "description": t.description,
        "inputSchema": (t.schema)(),
        "annotations": { "title": t.title, "readOnlyHint": reads, "destructiveHint": false, "idempotentHint": reads, "openWorldHint": t.route == SEND_ROUTE },
    })
}

/// Answers one MCP message, as [`serve`] does for each line it reads.
pub fn handle_message(home: &Home, msg: &Value) -> Option<Value> {
    Server { home: home.clone(), client_name: Arc::new(Mutex::new("mcp".into())) }.handle(msg)
}

/// Serves MCP on stdin/stdout until stdin closes.
pub fn serve(home: Home) -> Result<()> {
    crate::usage::init(&home, false);
    crate::usage::record("mcp_session");
    crate::usage::flush();
    let server = Server { home, client_name: Arc::new(Mutex::new(fixed_name().unwrap_or_else(|| "mcp".into()))) };

    // Keep the Agents screen's "connected" status fresh while the agent is idle.
    let (home, name) = (server.home.clone(), server.client_name.clone());
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(20));
            let n = name.lock().unwrap().clone();
            let _ = Client::connect_agent(&home, &n).and_then(|c| c.get("/api/agents"));
        }
    });

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let out: Vec<Value> = batch.iter().filter_map(|m| server.handle(m)).collect();
                (!out.is_empty()).then_some(Value::Array(out))
            }
            Ok(msg) => server.handle(&msg),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
        };
        if let Some(r) = reply {
            writeln!(stdout, "{r}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let home = Home { root: std::env::temp_dir().join("plonix-mcp-test-no-engine") };
        Server { home, client_name: Arc::new(Mutex::new("mcp".into())) }
    }

    #[test]
    fn initialize_negotiates_version_and_names_client() {
        let s = server();
        let r = s
            .handle(
                &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","clientInfo":{"name":"test-agent"}}}),
            )
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(r["result"]["serverInfo"]["name"], "plonix");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert_eq!(*s.client_name.lock().unwrap(), "test-agent");
        let r = s.handle(&json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn every_tool_reads_except_the_bench_suggestion() {
        let r = server().handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        // Without an engine to say Yolo mode is on, nothing that sends is offered.
        assert_eq!(tools.len(), TOOLS.len() + 2);
        for t in tools {
            let suggests = t["name"].as_str().unwrap().starts_with("propose_");
            assert_eq!(t["annotations"]["readOnlyHint"], !suggests, "{}", t["name"]);
            assert_eq!(t["annotations"]["destructiveHint"], false, "{}", t["name"]);
            assert_eq!(t["annotations"]["openWorldHint"], false, "{}", t["name"]);
            assert_eq!(t["inputSchema"]["type"], "object");
        }
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for forbidden in ["send", "replay", "accept", "reject", "add_finding", "install", "apply", "run"] {
            assert!(!names.iter().any(|n| n.contains(forbidden)), "{forbidden}");
        }
        // Every tool's route is one agents may call. Read-only mode allows
        // every one but send_request, which only Yolo mode allows.
        use crate::access::{AgentMode, allowed};
        for t in all_tools() {
            let method = if t.route == PROPOSE_ROUTE || t.route == SEND_ROUTE { "POST" } else { "GET" };
            assert!(allowed(AgentMode::Yolo, method, t.route), "{}", t.name);
            assert_eq!(allowed(AgentMode::ReadOnly, method, t.route), t.route != SEND_ROUTE, "{}", t.name);
            assert!(!["/api/replay", "/api/run", "/api/scan", "/api/crawl"].contains(&t.route), "{}", t.name);
        }
    }

    #[test]
    fn proposal_arguments_become_an_engine_request() {
        let body = proposal_body(&json!({
            "draft_id": " d1 ", "summary": "admin role", "method": "post", "url": "https://a.test/x",
            "headers": [{ "name": "Accept", "value": "*/*" }, ["X-A", "1"]], "body": "{}"
        }))
        .unwrap();
        assert_eq!(body["draft"], "d1");
        assert_eq!(body["headers"], json!([["Accept", "*/*"], ["X-A", "1"]]));
        assert_eq!(body["body"], "{}");
        assert!(proposal_body(&json!({ "method": "GET", "url": "https://a.test/" })).is_err());
        assert!(proposal_body(&json!({ "draft_id": "d1", "headers": [{ "name": "X" }] })).is_err());
    }

    #[test]
    fn a_suggested_request_fills_gaps_from_its_base() {
        let base = json!({ "method": "GET", "url": "https://a.test/api/orders/7", "req_headers": [["Accept", "*/*"]], "req_text": "" });
        let body = new_request_body(&json!({ "summary": "another order", "url": "https://a.test/api/orders/8" }), Some(&base)).unwrap();
        assert_eq!(body["draft"], NEW_DRAFT);
        assert_eq!((body["method"].as_str(), body["url"].as_str()), (Some("GET"), Some("https://a.test/api/orders/8")));
        assert_eq!(body["headers"], json!([["Accept", "*/*"]]));
        assert!(new_request_body(&json!({ "url": "https://a.test/" }), Some(&base)).is_err());
        assert!(new_request_body(&json!({ "summary": "x" }), None).is_err());
    }

    #[test]
    fn proposing_without_an_engine_reports_an_error() {
        let r = server()
            .handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"propose_bench_edit","arguments":{"draft_id":"d1","method":"GET","url":"https://a.test/"}}}))
            .unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("not running"));
    }

    #[test]
    fn unknown_tools_and_methods_are_errors() {
        let s = server();
        let r = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"replay","arguments":{}}})).unwrap();
        assert_eq!(r["error"]["code"], -32602);
        let r = s.handle(&json!({"jsonrpc":"2.0","id":2,"method":"nope"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert!(s.handle(&json!({"jsonrpc":"2.0","method":"notifications/cancelled"})).is_none());
    }

    #[test]
    fn tool_errors_are_reported_in_the_result() {
        let r = server().handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"status"}})).unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("not running"));
    }
}
