---
plonix_skill: 1
name: desktop-app-test
version: 1.0.0
title: Test a Windows desktop app
description: Walk through a Windows desktop app the way a tester does: checks first, then secrets at rest, its traffic, and what hooks show inside it.
author: Plonix contributors
uses: [windows, findings]
argument: app: The app's program name, such as acme.exe
---
Help the user test {{app}} on this Windows PC with what the Windows apps tool reads. You read; the user runs anything that changes the PC.

1. Call `windows_app_checks` for {{app}}. List the checks marked `look` first, each with one sentence on why it matters to an attacker on the same PC, and the items behind it.
2. Call `windows_app_process` for {{app}}. Point out modules loaded from outside Windows that sit in folders a normal user can write to, child processes it starts, and ports it listens on.
3. Call `windows_app_secrets` for {{app}}. Group what was found by place. Say which values look real (not placeholders) and where they are, without repeating full secret values in your answer.
4. Call `windows_app_hooks`. If there are no calls, suggest the user press **Hook** on the Process tab with TLS, HTTP and DPAPI on, use the app's main features, and ask you again. If there are calls, summarize: hosts it talks to, requests it builds, data it protects with DPAPI, programs it starts.
5. Call `windows_app_activity` for what Watch saw, if anything: files and registry keys it writes, especially under folders a normal user controls.
6. Write a short plan:
   - **Worth a closer look**: up to five items, each with the evidence and the next step the user can take in Plonix.
   - **Traffic**: if no app traffic is in Plonix yet, suggest **Send to Plonix** and **Trust Plonix certificate** on the Process tab, then `search_traffic` once they used the app.
   - **Findings**: for each confirmed issue, suggest the user press **Save as finding** on its row.

Keep it under 350 words.
