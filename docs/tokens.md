# Tokens

Many apps keep you signed in with a JSON web token: claims about you, signed so the app can tell it made them. If the app checks that signature badly, or signs with a secret anyone can guess, anyone can be anyone. The **Tokens** screen decodes every token your traffic carried, lets you sign changed copies, and checks how the app verifies them.

Tokens is a tool from the [Market](market.md) (under **Tools**) that comes switched on. Its screen waits under **More tools** until a project sees a token, then joins the everyday screens. Remove it in the Market to hide it.

## Tokens in your traffic

Each token gets one row, however many requests carried it, whether in a header, a cookie, the URL or a body. Pick one to see **User**, **Alg**, **Key id**, **From** (the issuer) and when it expires.

The **Header** and **Claims** are editable. Pick how to **Sign** and press **Make token**:

| Sign | Makes |
| --- | --- |
| Keep its signature | Your claims with the old signature, which no longer matches |
| No signature | Your claims and an empty signature |
| alg none | `alg` set to `none` and an empty signature |
| Sign with a secret | An HMAC signature with the secret you type (HS256, or the token's own HS size) |
| New key, in the header | An RS256 signature with a fresh key, its public half in the header as `jwk` |

**Open in Bench** opens the request that carried the token, with the new one in its place.

On a token signed with a secret (alg HS…), **Guess the secret** tries a list of common secrets, and words from the host's name, against it. It runs on your computer and sends nothing. A secret it finds is shown in red: anyone who knows it can make tokens the app trusts.

In Traffic, the Lens offers **Open in Tokens** on any request that carries one.

## Checks

**Checks** sends the request again as it was captured, then once with each changed token. Put a user id or email in **Claim to be** and the changed tokens claim to be them; leave it empty and the claims change in a way that keeps their meaning but breaks the signature.

| Check | The question |
| --- | --- |
| Broken signature | What a refusal looks like (nothing else changed) |
| Signature removed | Does the app require a signature? |
| alg none, None, NONE | Does it let the token choose not to be signed? |
| Changed, signature kept | Does it check that the signature matches? |
| Signed with a key in the header | Does it trust a key the token brings? |
| Public key as secret | Does it let the token pick HS256, with the app's own public key as the secret? Shown when the app published an RSA key (a key set or PEM) in traffic Plonix saw |
| Signed with the secret | With a guessed secret: can anyone sign in as anyone? |
| Expired an hour ago | With a guessed secret: does the app check when tokens run out? |

Each answer is read against the original's and the broken signature's (status, redirect, cookies set, size): **Taken** answered like the original, **Refused** like the broken one, **Look** like neither. Click a row to open its answer. A taken row can go to the Bench or to Findings.

If the app answers the original and the broken signature the same way, the token may have expired, or this request may not need it. Pick a request that fails without its token.

Nothing is sent until you press **Run checks**, and only to hosts in [scope](scope.md).

## With Claude

Agents can list the tokens seen and read your last checks through the `list_tokens` and `get_token_checks` tools ([agents.md](agents.md#tools)). They see what each token says, never the token itself.
