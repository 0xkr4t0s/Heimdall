# heimdall-mcp

Heimdall as an MCP server (card W2.6, CORE-014): AI assistants read cases and start adapter and recipe runs through `POST /api/mcp`, with tokens of their own ([ADR-0040](../../docs/adr/0040-an-mcp-server-inside-the-api.md), [06 §12](../../docs/06-security-opsec.md#12-ai-assistants-over-mcp-core-014)). Off by default. Layer 6.

| Module | Holds |
|--------|-------|
| `protocol` | The messages of both protocol generations and their header checks. Pure |
| `endpoint` | `endpoint()`, the HTTP side: who gets in, then the message. Outside the operator's sign-in |
| `access` | The switch and the tokens, rows of `core.setting` |
| `limits` | Calls and runs a minute per token, in Redis |
| `tools` | The list, and `call`: the rate, the tool and its audit entry in one transaction |
| `tools::reads`, `tools::explore`, `tools::runs` | The tools. `explore` is the graph query of `heimdall-explore`, held to the open cases |
| `routes` | `router()`, the operator's side in Settings; `openapi()`, this crate's part of the document (`data/openapi.json`) |

`heimdall-api` builds `McpState::new(&jobs_state)` and mounts `router()` behind the sign-in and `endpoint()` beside it.

## Rules a tool keeps

- It takes the call's connection and never commits. `tools::call` appends the `mcp.call` entry and commits.
- A case comes from `reads::open_to_models`, and anything found by its own id is checked against its case. One that models may not see is refused in the same words as one that doesn't exist.
- What the model can put right is `Failed::Refused`, with a reason it can act on. Everything else is `Failed::Broken`: logged, and the model learns only that it went wrong.
- An answer stays under 80,000 characters (`reads::fitting`) and says how to get the rest.
- What must happen after the commit (telling the workers) is an `After`.

## Adding one

An entry in `data/tools.json` (name, description, closed input schema), its arm in `tools::run`, and its function. Add its arguments to `sample` in the tests and raise the count in `tools::tests`. A tool that changes something also goes into `RUN_TOOLS`.

## Tests

`src/protocol.rs` needs nothing. `tests/server.rs` goes through HTTP on the test Postgres and Redis with the `demo_echo` adapter. No test needs a model or an MCP client.
