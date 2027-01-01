# SAML

Apps that use single sign-on trust a signed message from a sign-in service to say who you are. If the app checks that signature badly, anyone can be anyone. The **SAML** screen decodes every sign-on message your traffic carried, says whether its signatures hold, and checks how the app verifies them.

SAML is a tool from the [Market](market.md) (under **Tools**) that comes switched on. Its screen waits under **More tools** until a project sees a SAML message, then joins the everyday screens. Remove it in the Market to hide it.

## Messages

Sign in to the app through Plonix. Every `SAMLResponse` and `SAMLRequest`, in a query string (redirect binding, deflated) or a form (POST binding), gets a row. Pick one to see:

- **User**, **From**, **For** and **Until**: the NameID, the issuer, the audience and when it stops being valid.
- Each signature, green when its digest and value match the certificate the message carries. Hover for the certificate, its fingerprint and the algorithms. SHA-1 and an id used more than once are marked.

**Pretty** lays the XML out for reading. **Raw** is the exact message, editable; the signatures are checked again as you type. **Remove signatures** takes them all out. **Sign with a new key** signs each signed part again with a fresh key whose certificate copies the original's names. **Open in Bench** opens the captured request with your message in place, encoded the way it came.

In Traffic, the Lens offers **Open in SAML** on any request that carries one.

## Checks

On a response, **Checks** sends the captured request again, then one changed copy per check. Put another user in **Sign in as** and the copies claim to be them.

| Check | The question |
| --- | --- |
| Broken signature | What a refusal looks like (nothing else changed) |
| No signature | Does the app require a signature? |
| Changed, signature kept | Does it check that the signature matches? |
| Signed with a new key | Does it trust any certificate a message carries? |
| Comment in the name | Does it read only part of a NameID split by a comment? Signatures stay valid |
| Wrapped response 1–2, assertion 3–8 | Can a signed part be moved where a checker finds it, with a changed copy where the app reads? |

Each answer is read against the original's and the broken signature's (status, redirect, cookies set, size): **Taken** answered like the original, **Refused** like the broken one, **Look** like neither. Click a row to open its answer. A taken row can go to the Bench or to Findings.

If the app answers the original and the broken signature the same way, it may refuse a message it has seen before, or the message expired. Sign in again and run the checks on the fresh one.

Nothing is sent until you press **Run checks**, and only to hosts in [scope](scope.md). Plonix reads no DTDs in messages.

## With Claude

Agents can read the messages, one decoded, and your last checks through the `list_saml_messages`, `get_saml_message` and `get_saml_checks` tools ([agents.md](agents.md#tools)).

From a terminal:

```sh
plonix saml                     # the messages in traffic
plonix saml show 42             # one decoded, with its signatures checked
plonix saml check 42 --as admin@example.com
```
