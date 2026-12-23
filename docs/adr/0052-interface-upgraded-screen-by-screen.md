# 0052 — The interface is upgraded screen by screen, starting with checking

- **Status:** Accepted (the first six cards were chosen by the owner on 2026-12-22, written into the docs with the cards of section V; the other nine on 2026-12-23)
- **Date:** 2026-12-22
- **Related requirements:** UI-007, UI-008, UI-009 (new); GEO-012, AI-002

## Context
The screens were built around tools and jobs. The agent now works on its own to a shortlist (GEO-011), so what is left for the operator is mostly checking, and the screens make that the hard part. Opened at 1440 × 900 with a sample case:

- A finished investigation shows outside its own screen only as "Waiting for you" beside a link on the case's Map tab. The case list, the overview, the rail and the page title say nothing.
- The photo covers 4% of the Geolocate workspace.
- **Confirm location** works with no clue judged and no reference chosen, and the dialog offers crops of the subject itself as the reference.
- The best candidate's score bar is always full, because bars are drawn relative to the best score.
- The router has no error component, so an error while drawing one screen replaces the whole app.

Two full redesigns were drawn in December 2026. Both rebuild the shell and every screen at once, while new screens keep landing on today's layout.

## Decision
- **Upgrade today's screens one card at a time** instead of building either redesign as one project. Routes, case tabs, typefaces and the cobalt accent stay.
- **Checking comes first.** The first block (section V of [09](../09-roadmap.md)) is what misleads, one mark per state, a screen for what waits, and a screen for checking a location.
- **Look before reading the agent's reasoning.** The check screen keeps the reasoning closed, one click away. It isn't locked and opening it isn't recorded. In a [study with 199 people](https://arxiv.org/abs/2102.09692), making them think first cut over-reliance on AI advice, and they liked those designs least, so the block goes no further than this.
- **Amber means "needs you" and red means failed.** Dashed is not checked, solid is checked by the operator, struck through is ruled out. Words and shape carry the state as well.
- **"Can't tell" is a full answer.** It lets the operator confirm, and the bundle records it.

## Alternatives considered
- **Build the redesign as one project:** it falls further behind with every screen that lands, and its main idea, a case organised by claims, depends on a feature that hasn't been decided.
- **Lock the reasoning until every clue is marked:** the operator may need it to know where to look.
- **Only fix the small faults:** leaves a finished agent unnoticed and the comparison small.

## Consequences
- Each card ships alone, and the app stays usable between them.
- For a while some screens show the new marks and layouts beside older ones. V2 is early so that this is short.
- Claims as the unit of a case, a different set of case tabs and a handover screen stay open. Nothing in this block blocks them.
- Reserved for the cards: migration 0025 (the marks of a check, V4b).
- **2026-12-23:** the owner chose the other nine cards (V5 to V12 in section V) and small steps on today's screens over both full redesigns. PR 73 is closed and its branch, `design/case-review`, stays. V11 is the screen of a case investigation (W2.3). The new cards reserve migration 0040 and ADR-0071 (V9) and ADR-0072 (V6a), each only if needed.
