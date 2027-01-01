# Hidden inputs

Endpoints often read more than the app sends: a `debug` flag, a `role` field, a header that a proxy in front trusts, a cookie left over from a test. **Hidden inputs** finds the query parameters, body fields, headers and cookies an endpoint reads although no captured request sends them.

Hidden inputs is a tool from the [Market](market.md) (under **Tools**) that comes switched on. Remove it in the Market to hide it.

## Find them

In Traffic, right-click an in-scope request and choose **Find hidden inputs…**. In the Lens, the **Hidden inputs** chip does the same on a request that has a query string or a body.

Pick where to look:

| Place | What is added |
| --- | --- |
| Query | `name=value` pairs after the query string |
| Body | form fields, or keys of a JSON object. Only offered when the body is one of those, or empty |
| Headers | request headers apps and proxies commonly read, such as `X-Forwarded-Host` or `X-Debug` |
| Cookies | more pairs in the `Cookie` header |

With the Saved users tool, **As …** sends every copy as one of your saved users instead of with the request's own cookies and headers. Press **Find**.

## How it decides

1. Two plain copies of the request, and a copy with a batch of made-up names, show how much the answer moves on its own.
2. The names come in batches of 24 (8 for headers). The names this host's traffic already uses go first, then a few hundred common ones. Names the request already sends are skipped.
3. Every name gets a value of its own. A value that comes back in the answer, in the body or a header, names its input at once.
4. A batch that changes the status, adds or drops a response header, or moves the size beyond the noise is halved until one name is left. That name is sent once more on its own, and kept only if the answer changes again.

When plain copies already differ in status or headers, only values that come back are reported, and the result says so.

## The result

Each input it found shows where it goes, its name and what changed. **Bench** opens the request that showed it, with the input in place. **Finding** adds an unconfirmed finding with the requests attached.

The last search on each request is kept, so reopening the dialog shows it. Claude can read it with the `get_hidden_inputs` tool.

## Limits

- Nothing is sent until you press **Find**. Every copy goes through the scope-gated send path and shows in Traffic.
- One search sends at most 400 requests. Untick places to spend them where they matter.
- Values are plain letters and digits. A name that only matters with a particular value, such as `admin=true`, shows only if its presence alone changes the answer; try values for it on the Bench.
