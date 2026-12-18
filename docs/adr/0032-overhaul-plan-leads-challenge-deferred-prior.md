# 0032 — Overhaul plan: open-web leads and a challenge pass in MG, the learned prior deferred, matching as a should, the eval corpus outside the repo

- **Status:** Proposed (written into the docs by P0 on 2026-12-18; the owner accepts it by merging)
- **Date:** 2026-12-18
- **Related requirements:** GEO-018, GEO-020, GEO-021, GEO-023, GEO-024 (amends [ADR-0030](0030-agent-in-the-loop-geolocation.md)); new IDs GEO-025…028, MV-017…019, AI-009…011, CORE-013…015, INV-010

## Context
ADR-0030 set the geolocation workbench's design and its work packages MG.0 to MG.12. In December 2026 the owner asked for an overhaul with many more features. An overhaul proposal and a comparison with other OSINT and geolocation tools were reconciled against `main` and outside sources into one plan of 59 work cards (one card is one thread and one pull request). The check found things ADR-0030 did not foresee:

- Published results on strong geolocation systems show that removing image matching barely moves accuracy (one ablation: 23.56% to 23.52% within 1 km), while reverse search, the text of the pages found and confidence gating carry the gain. A top-ranked agent in a public test used satellite tiles and OSM search and no matcher.
- A public test of 2026-10-22 on 52 unpublished photos ranked a GeoCLIP-family model below every frontier model but one. The model adds about 1 GB to the AI worker image.
- `main` has no link from a job to an investigation, nothing starts the next round when tool jobs finish, and the skills registry is not reachable from an adapter run. MG.7 as one package was too big.
- `web_search` was meant to run "through the search-engine browser adapters", but none exist apart from the two reverse image engines.
- Several skills in the operator's private pack name `geo_prior`, and no skill has the `examples/` folder that doc 13 said would feed the eval.
- The repository became public on 2026-12-18. Geolocation skills, the study behind them and eval photos are kept private (ADR-0029).

## Decision
- **Open-web leads join MG as a must (GEO-023).** A new `web_search` adapter (MG.5e) and the reverse image engines run once the operator has allowed outside tools for the investigation, under the same single approval. Place names on fused result pages and in web results are geocoded and added as lead candidates with the page as evidence (MG.7c).
- **A challenge pass runs before the shortlist is shown (GEO-024).** One extra model call gets the top candidate and the accepted clues and must list what contradicts it; the reply is a trail step, adjusts the score and goes into the verification bundle. It uses the case's provider. No second hosted provider for now.
- **The learned prior leaves MG (GEO-018, MG.10 deferred).** Triage's own first guesses enter as low-confidence candidates and stand in for it. The solver keeps a prior slot at weight 0. The agent is offered only tools whose adapter is installed, so skills that name `geo_prior` do no harm; the private pack is cleaned separately (MG.14).
- **Visual matching becomes a should (GEO-020, was could), built after the agent works (MG.12a).** OpenCV SIFT with RANSAC first, with room for ALIKED or DISK with LightGlue; SuperPoint's weights are not used. The geolocation eval decides any promotion to must.
- **The eval harness lives in Heimdall, the corpus outside it (GEO-021).** `heimdall geoint-eval --corpus DIR` replays recorded tool calls and reports distance bands, country accuracy, rounds, tokens, cost per solved image and an optional judged reasoning-chain score. The real corpus of unpublished photos lives in the operator's private skills repository; this repository ships only a small openly licensed smoke corpus.
- **MG.7 splits in three**: the runtime (MG.7a: tool jobs linked to the investigation, scheduling, the outside-tool gate, budget, `ctx.skills`), the agent (MG.7b: prompts and reply schema) and leads plus the challenge pass (MG.7c). MG.8 splits into the workspace worked by hand (MG.8a, which needs only the merged API) and the agent controls with the verification bundle (MG.8b).
- **Spend caps across all AI work (AI-011, MG.13)** sit above each investigation's budget, so a long autopilot run cannot overspend.
- **After MG the rest of M3–M6 is built in three waves**: hand over a finding (W1), who is behind it (W2), watch over time (W3), plus three cards that can run at any time. The wave order is proposed and the owner's to confirm. Migration and ADR numbers are reserved per card in doc 09 so parallel pull requests don't collide.

## Alternatives considered
- **Visual matching as the must-have addition to MG** (as the tool comparison recommended): the cited evidence shows little accuracy gain from matching, and a matcher brings a new heavy dependency. Kept as a should with the eval as judge.
- **Keep the local prior in MG:** costs about 1 GB of image for a signal that frontier models' own guesses beat in a public test.
- **A second hosted model provider for the challenge pass:** an independent model may refute better, but it changes AI-006 and needs its own ADR. Revisit if the eval shows the pass gains from one.
- **Eval photos in this repository:** simple, but the repository is public, and published photos would leak into the very sources the agent searches, which spoils the eval.
- **Keep M3–M6 as milestones:** the overhaul's new features cut across them (provenance, timeline, investigation agent, MCP server), and the owner's priority is handing over a finding first.

## Consequences
- Doc 09 replaces MG.5 to MG.12 with the plan's cards, marks MG.10 deferred and lists the waves with their cards, models and reserved numbers. Doc 01 gains 16 requirements and moves the open M3–M6 requirements to waves W1–W3 or `any`.
- Doc 13's tools table, loop and eval section follow this ADR; open questions 3 and 4 are closed.
- Doc 11 gains rows for the web search engine, historical weather, elevation tiles, satellite embeddings and feature matchers, unverified until their cards check them.
- Reserved numbers: migrations 0011 (MG.13), 0012 (MG.7a, if needed), 0013 (W1.10, if needed), 0014 (W2.11), 0015 (W2.2), 0016 (W2.4, if needed), 0017 (W3.1), 0018 (W3.3), 0019 (W3.8, if needed), 0020 (W3.4, if needed); ADRs 0033 (MG.7a), 0034 (MG.12a), 0035 (MG.6, if needed), 0036 (W1.1), 0037 (W1.11), 0038 (W2.1), 0039 (W2.4), 0040 (W2.6), 0041 (W3.1), 0042 (W3.8). Unused reservations stay as gaps.
- Requires follow-up outside this repository: the private skill pack's tool lists (MG.14) and the private eval corpus (MG.11b, then the owner's photos).
