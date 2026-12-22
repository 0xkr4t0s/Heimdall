# heimdall-adapter-ai-investigate

The adapter `ai_investigate` (card U1d; AI-009, GEO-026, AI-012): the agent of a case investigation, which
starts from a goal or a post in place of a picture. The agent runtime (`heimdall-agent`) starts it with
`{investigation_id, round}`, and each run carries the investigation's one conversation on until it waits for
jobs, for the operator, or is done. How it works and why:
[docs/13 §4.8](../../docs/13-geolocation.md), [ADR-0064](../../docs/adr/0064-a-case-investigation-runs-within-one-approved-plan.md).

This crate is only how the conversation opens: the prompt, the goal, the operator's notes, and where to
start. The plan and its approval, the tools, the writes and the budget are the runtime's
(`crates/heimdall-agent/src/session/case.rs`), so an agent can't go round them.

No text from outside goes into the opening. A post is named by its label, and the model reads it with
`evidence_read`, which hands it quotes ([docs/06 §10](../../docs/06-security-opsec.md)).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest and the limits of a run |
| `src/lib.rs` | `adapter()`, the run, and the opening |
| `src/input.rs` | `RoundInput` |
| `tests/adapter.rs` | The manifest, the prompt, and what it refuses |

The prompt is `investigate_session.v1.md` in `crates/heimdall-ai/prompts/`. A changed prompt is a new version
file; `HEIMDALL_ADAPTER__AI_INVESTIGATE__SESSION_VERSION` picks an older one.

It needs a hosted model: one that can't hold a conversation with tools (a `local_only` case) is refused.
There is no Python adapter of this name, so it is listed in `heimdall_adapters::WITHOUT_REFERENCE`.
