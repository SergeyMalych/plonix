---
plonix_skill: 1
name: review-graphql
version: 1.0.0
title: Review a GraphQL API
description: Map a GraphQL API from captured traffic and its schema, and list the operations worth testing by hand as each user.
author: Plonix contributors
uses: [traffic, users]
optional_argument: url: Only this GraphQL endpoint
---
Review the GraphQL API the user is testing. Endpoint to focus on: {{url}}.

1. Call `list_graphql_operations`. Pick the endpoint given, else the busiest in-scope one. Note each operation's kind, who sent it, and its variables.
2. Call `get_graphql_schema` for that endpoint. Say where the schema came from (`source`): the server, a file, or only traffic. If only traffic, suggest the user press **Load schema** on the GraphQL screen to see every operation.
3. Call `get_graphql_access_check` for that endpoint, and `list_users` for who the user can test as.
4. Report:
   - **Shape**: queries and mutations seen, with request ids, and how many root fields were never seen called (usage 0).
   - **Who sends what**: operations only one kind of user was seen sending (for example only an admin), from the `users` of each operation.
   - **Objects by id**: operations whose arguments or variables carry an id. For each, the id values seen and whose they were.
   - **Never called**: root fields the traffic never used, sensitive-sounding ones first (roles, admin, payments, other users' data).
   - **Access check**: if one was run, the rows with `look: true` and their notes, plainly. If none was run, say that the Access tab on the GraphQL screen sends each operation as every saved user and signed out.
   - **Try next**: up to five operations to send by hand on the Bench as a specific saved user (for example the customer with the fewest rights), each with the request id to start from and what difference to look for in the answer.

Describe what the traffic shows; do not claim a flaw the user has not confirmed. Do not suggest sending mutations unless the user asks; they change data.
