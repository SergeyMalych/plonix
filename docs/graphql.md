# GraphQL

Many applications put most of their data behind one GraphQL endpoint, so a single URL can hold hundreds of operations. The **GraphQL** screen lists every query and mutation your traffic carried and shows the schema behind them. It marks where to look first, and opens any operation on the Bench as a ready request.

GraphQL is a tool from the [Market](market.md) (under **Tools**) that comes switched on. Its screen waits under **More tools** until a project sees GraphQL traffic, then joins the everyday screens. Remove it in the Market to hide it.

## Operations

Browse the application as usual. Every request to a GraphQL endpoint (a path such as `/graphql`, or a body that carries a query) is read, and each operation gets one row:

- **Q**, **M** or **S** for query, mutation or subscription, its name and the fields it asks for.
- How many requests carried it, and who sent them: a [saved user](users.md), or a session Plonix found in the traffic.
- A batch (several operations in one request) is split into its operations. A request that sends only a stored query id is listed as a **stored query**.

Pick a row to read the query and its variables. **Open in Bench** opens the newest request that carried it.

In Traffic, the Lens offers **Open in GraphQL** on any GraphQL request.

## The schema

The **Schema** tab shows the types and fields behind the endpoint. It comes from one of three places, and the tag in the toolbar says which:

- **Schema from the server.** **Load schema** sends one read-only schema request (introspection) with the endpoint's captured headers, so it is asked as you. It goes through the same scope-gated path as the Bench, and only when you press the button. Many production servers refuse it; then nothing changes.
- **Schema from a file.** **Import schema…** reads a `.graphql` file or an introspection answer in JSON. It sends nothing.
- **Schema from traffic.** Until then, Plonix pieces the schema together from the requests and responses you captured. It also learns fields from error messages that suggest them ("Did you mean …?").

Each operation in the schema is marked when it is worth trying first:

| Mark | What it means | What to try |
| --- | --- | --- |
| **never seen** | Nobody was seen calling it. Operations an app never uses are often meant for other roles. | Send it as the user with the fewest rights. |
| **takes an id** | It picks one object by its id. | Send it with an id that belongs to another user. |
| **sensitive** | Its name suggests personal data, rights or money. | Check who can read or change it. |
| **from an error** | An error message revealed it. | It exists even though the schema is not public. |

**Build query** writes a complete operation for the field you picked, with its arguments as variables (filled with values seen in your traffic where there are any), and opens it on the Bench with the endpoint's headers.

## On the Bench

A GraphQL request opens on the Bench in the **GraphQL** view: the query and its variables side by side. The query suggests fields and arguments from the schema as you type, or with ⌃Space (Ctrl+Space on Windows). **Format** lays the query out one field per line. The request underneath stays the request: **Tidy** and **Raw** show every header and byte, and Send sends exactly that.

To compare users, pick one in the **As…** menu and send again, or use the **Access** tab below.

## Who may run what

The **Access** tab sends the operations from your traffic again as each [saved user](users.md) and once signed out, and lines the answers up in a grid. GraphQL answers 200 to almost everyone and puts a refusal in `errors`, so each cell says what the answer carried: **data**, or the error message.

- **Each operation** is sent once per person. Identical data for two people, or data while signed out, gets a note.
- **Each person's own request.** An operation that takes an id (a variable typed `ID`, or named like `id` or `orderId`) is sent once per person who sent it in your traffic, with their own id, as everyone else. When Dana's order lookup hands Maya the same data it hands Dana, the row says so. Their own cell has an outline.
- **Operations nobody was seen calling**, from a loaded or imported schema, are tried once as the user with the fewest rights (not named like an admin, and the one who sent the fewest operations; you can pick another). Arguments the field requires are filled from values seen in your traffic; one with no value is left out and listed.

Rows worth a look come first, with **Add to Findings** to write one up with its requests attached. Click any cell to open that answer. To check one operation, open it and press **Check access**.

Only queries are sent unless you tick **Mutations too**: a mutation changes data, and is sent once per user. Requests Plonix sent earlier (from the Bench, or an earlier check) are never treated as someone's own.

From a terminal:

```sh
plonix access --graphql                      # every operation on the busiest endpoint
plonix access --op Order,Me --users maya,dana
plonix access --graphql https://api.example.com/graphql --mutations
```

## Scan checks

When a GraphQL endpoint shows up in your traffic, [Scans](scanning.md) offers read-only GraphQL checks for its host. Each sends one request to `/graphql` that cannot change data, and raises a finding only when the answer shows it:

| Check | What it shows |
|---|---|
| Schema is enumerable | The endpoint answers a schema query |
| Suggests field names in errors | "Did you mean" hints name real fields, even with the schema query off |
| Accepts batches of operations | One request can carry many operations, which can slip past rate limits counted per request |
| Answers queries sent over GET | Check that mutations are refused the same way |
| Accepts form-encoded requests | A plain HTML form from another site could send it, with the visitor's cookies |
| Runs deeply nested queries | No depth limit at nine levels |
| Errors carry debug details | Stack traces, exception details or tracing data in error answers |
| Console page is open | An interactive GraphQL console is served |

## With Claude

Agents can read the operations, the schema and your last GraphQL access check through the `list_graphql_operations`, `get_graphql_schema` and `get_graphql_access_check` tools ([agents.md](agents.md#tools)). The **Review a GraphQL API** skill (`/mcp__plonix__review-graphql` in Claude Code) maps the API and lists the operations worth trying by hand as each of your users. It suggests; you send.

From a terminal:

```sh
plonix graphql                         # the operations on each endpoint, with who sent them
plonix graphql schema --load           # ask the server for its schema, then list the root fields
plonix graphql schema --import api.graphql
```

## Safe by default

- Reading the traffic, building the schema and importing a file send nothing.
- **Load schema** sends one request, only to an in-scope host, only when you press it.
- The **Access** check sends only when you press it, only to in-scope hosts, and only queries unless you tick mutations.
- A followed [program](programs.md)'s rules apply to every send, as anywhere in Plonix.
