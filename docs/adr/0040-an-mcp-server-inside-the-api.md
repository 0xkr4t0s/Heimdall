# 0040 — Heimdall is an MCP server at one endpoint of its API, with tokens of its own

- **Status:** Accepted (card W2.6)
- **Date:** 2026-12-22
- **Related requirements:** CORE-014, CORE-003, CORE-006, AI-006, AI-008, NFR-008

## Context
Operators already use AI assistants such as Claude Code, and want one to look into a case and start lookups without copying text back and forth. The Model Context Protocol (MCP) is how such programs reach other software. It would be the first way into Heimdall besides the operator's browser session, and what an assistant reads leaves for a model provider that Heimdall doesn't choose.

The protocol changed on 2026-07-28: each request now stands alone, with its version in the message and in headers. Clients in use speak that version, the ones before it, or both.

## Decision
- **One endpoint of the API**, `POST /api/mcp`, in the crate `heimdall-mcp`. It is off until the operator turns it on in Settings.
- **Tokens of its own.** They open this endpoint and nothing else, and the operator's session doesn't open it. The operator makes one per assistant, named, reading only unless they allow it to start jobs, and can revoke it. Tokens and the switch are rows of `core.setting`, with the token as a SHA-256, so there is no migration.
- **Requests with an `Origin` header are refused.** The programs this is for don't send one, web pages do, and this closes DNS rebinding.
- **A fixed set of 23 tools**: 20 that read and three that start or stop a job. Adapters and recipes aren't tools themselves. The assistant looks one up and names it.
- **A run is an ordinary job.** It is made by the code that makes the operator's, with `mcp:<token name>` as its actor, so every existing gate holds. An assistant can cancel only jobs that an assistant started, can't start adapters that ask an AI model (they spend the operator's budget on a second model), and can't answer for the operator when a job waits.
- **Only cases with the AI policy `hosted` exist here.** That policy already says whether case text may go to a hosted model, and the assistant's model is one as far as Heimdall can tell.
- **The audit entry is written in the transaction that does the work.** A call that can't be recorded gets no answer and starts nothing.
- **Our own small protocol layer**, for 2026-07-28 and for 2025-11-25 and 2025-06-18. One JSON answer per request, with no session, event stream or batch. A long job is followed by asking again (`get_job` waits up to 25 s).

## Alternatives considered
- **The `rmcp` crate**: it covers the whole protocol, with sessions, streams and calls back to the client. We need three or four methods of it, and control over what is checked and recorded before an answer goes out. The part we need is about 250 lines.
- **A separate program started by the assistant (stdio)**: it would need its own way into the API or the database, and an install on each computer. The API is already on the operator's computer.
- **One tool per adapter**: about 45 input schemas in every conversation, and a list that changes with each card. Assistants choose worse from long lists.
- **The operator's session or a general API token**: a leak would open everything, Settings included.
- **OAuth**, which MCP describes for servers on the internet: Heimdall has one operator and listens on their own computer. A token the operator makes by hand does the same with less.
- **A switch per case**: the AI policy already is one, and a second one could contradict it.

## Consequences
- Text from evidence reaches an assistant that may have other tools. The server's instructions say to treat it as material, which no server can enforce. [06 §12](../06-security-opsec.md) says what is left to the operator.
- Assistants that run in a browser or on their provider's servers can't connect.
- A new adapter or recipe is offered without a change here. A new kind of case data needs a tool.
- Clients that only speak 2025-03-26 or older are not served as such; `initialize` offers them 2025-11-25.
- The graph query ([ADR-0056](0056-one-typed-query-over-the-graph.md)) runs with the open cases as its scope. It can't use saved sets, because one may be the question of a case that isn't open.
- Making a token takes the operator's session and no fresh authenticator code. Pairing a local helper asks for one ([ADR-0062](0062-coding-agent-behind-a-local-helper.md)); making a token could do the same.
