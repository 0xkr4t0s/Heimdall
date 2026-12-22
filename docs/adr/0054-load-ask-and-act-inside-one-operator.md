# 0054 — Load, ask and act, inside one operator's platform

- **Status:** Accepted (the ten additions were chosen by the owner on 2026-12-22, written into the docs with the cards of section Q)
- **Date:** 2026-12-22
- **Related requirements:** GRAPH-009 to GRAPH-013, CORE-016, CORE-017, INV-011, GEO-030, GEO-031, AI-015 (new); builds on GRAPH-006, GRAPH-008, CORE-008, CORE-011, CORE-013

## Context
Heimdall was compared with Palantir's Gotham and Foundry and with smaller link-analysis tools. It is ahead at collecting, at checking pictures and at proving where a value came from. It is behind in three places:

- **Loading.** Only FollowTheMoney lines come in, through the API, at about 36 seconds for 5,000 entities, and an import can't be undone in one step. An operator's own material is usually a spreadsheet.
- **Asking.** There is an entity list with filters and a graph that expands up to three steps. There is no table with counts, no search for how two things are connected, and what one case knows about a person shows in another only as a notice.
- **Acting.** An alert can be read, and nothing can follow from it without the operator.

Two measurements shaped the plan. A day of ship positions around Denmark, one a minute per ship (2.05 million rows), was loaded into an untuned Postgres 16 on four cores: ships within 2 km of a point in half an hour took 12 ms, every pair of ships within 500 m over the whole day 10 s. The ICIJ Offshore Leaks hold 3.9 million entities, which would take about eight hours through today's import.

## Decision
- **Ten additions, 23 cards, in section Q of [09](../09-roadmap.md)**, each addition useful alone. Loading and finding come first, because the later ones read through them.
- **One typed query** (Q2a) is behind the Explorer, connections, the page for one thing and questions in plain words. A model's answer is then made of the same steps the operator can build by hand, open and change.
- **Cases stay separate.** Everything across cases is computed on read. The operator can state that two entities of different cases are the same; that is a link, and undoing it changes neither case.
- **An import is a batch.** It can be listed and undone, and its values cite a row, not only a file.
- **Large public datasets stay out of the graph**, in tables of their own as W2.11 has them. A record enters a case only when the operator copies it.
- **A rule never widens what may happen without the operator.** It spends within its own limits, asks before outside tools as any run does, and can't start another rule.
- **Postgres is enough.** No graph database and no separate analytics store.

## Alternatives considered
- **A live world dashboard:** free ones exist, and a map of everything answers no question of a case.
- **Teams, roles and access markings:** there is one operator ([00](../00-vision.md)).
- **An app builder or data pipelines:** they pay off when many customers need different screens.
- **Scoring people:** Heimdall shows what is known and who says it, and leaves the judgement to the operator.
- **Waiting for upgrades 5 (claims) and 7 (ask the case):** neither is decided. Dossiers and questions are cut so that they work without them and leave room for them.
- **Entities shared by all cases:** simpler to read, but deleting, exporting or restricting one case would then touch the others.

## Consequences
- Three new platform crates at layer 3 or above for loading and asking (`heimdall-tables`, `heimdall-explore`, `heimdall-ask`), one for place and time (`heimdall-nearby`), and five adapters.
- The query's shape is a contract for four later cards, so Q2a is reviewed with them in mind.
- The owner's accounts are needed for live checks: a NASA FIRMS key, a Global Fishing Watch token and the Copernicus account of W1.8, all free.
- Reserved for the cards: ADR-0055 (imports as batches, Q1a), 0056 (the typed query, Q2a), 0057 (place and time, Q5d), 0058 (rules, Q7a), 0059 (questions as steps, Q8a), 0061 (dossiers, Q9a); migrations 0026 (Q1a), 0027 (Q1b), 0028 (Q2a), 0029 (Q4a), 0030 (Q5d, if needed), 0031 (Q6, if needed), 0032 (Q7a), 0033 (Q8a), 0034 (Q9a).
