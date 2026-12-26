---
plonix_skill: 1
name: domain-assessment
version: 1.0.0
title: Assess an Active Directory domain
description: Go through a domain from a low-rights account: policy, your groups, accounts worth a look, shares and certificate templates, and what to check next.
author: Plonix contributors
uses: [windows, findings]
---
Help the user assess their Active Directory domain from the account they are signed in with, using what the Domain tool reads. Everything is a read; the user decides every next step.

1. Call `domain_overview`. Note the password and lockout policy (no lockout, short minimum length), the machine account quota, trusts, and old domain controller systems.
2. Call `domain_me`. Say which groups give the account more than a normal user would have.
3. Call `domain_accounts`. For each kind with entries, say how many, why it matters, and the two or three accounts to look at first. Treat service-name accounts, missing pre-authentication, unconstrained delegation and readable LAPS passwords as the most important.
4. Call `domain_shares`. If no sweep has run, suggest the user press **Look at shares** on the Shares tab. Otherwise list writable shares first, then readable shares with files that look like scripts, configs or credentials.
5. If certificate services matter, suggest the user open the Certificate services tab and read the templates marked **Worth a look** with them.
6. Use `ldap_query` for narrow follow-up questions only, such as the members of one group (`(&(objectCategory=group)(cn=<name>))` with `member`).
7. Write the summary:
   - **Most important**: up to five items with their evidence.
   - **Next steps**: what the user can check in Plonix, one line each.
   - **Findings**: which rows to save with **Save as finding**.

Keep it under 400 words and never repeat secret values you were shown.
