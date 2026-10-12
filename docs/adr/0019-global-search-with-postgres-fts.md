# 0019 — Global search with Postgres full-text search

- **Status:** Accepted
- **Date:** 2026-10-11
- **Related requirements:** CORE-007, MV-016, AI-005

## Context
CORE-007 asks for one search over notes, evidence text (OCR, extracted) and job results, filterable by case; entities join once the statements store exists (M2.2). The roadmap names Postgres FTS (M2.9), and ADR-0004 keeps Postgres as the system of record. The text is mixed: English notes, OCR in English, Russian and Arabic (MV-016), Whisper transcripts in any language (AI-005), page captures in HTML, and adapter results as JSON. Evidence blobs are immutable (05), so any text taken from them is metadata.

## Decision
- **Generated tsvector columns with GIN indexes**, one per searchable table: `core.note.search_tsv` (from `body_md`), `evidence.item.text_extracted` (from the new `text_content`) and `jobs.run_result.search_tsv` (every string value in `payload`). Postgres keeps them current on every write; no trigger or job to forget.
- **Two parsers per text**: `english` (stemmed, so "run" finds "running") and `simple` (each word as written, which Cyrillic, Arabic, names and handles need). A query is `websearch_to_tsquery` with both configs, OR'd, so the operator can type `"a phrase"`, `or` and `-word`.
- **Evidence text is taken at capture** (`heimdall.evidence.text`): plain text as it is, WebVTT without header and timings, HTML as its visible text (no scripts or styles; image alt text kept), up to 2 MiB of source. It is stored in `evidence.item.text_content`, so snippets need no blob reads; `heimdall search reindex` fills it for older evidence.
- **Results already captured as text evidence** (`OcrText`, `Transcript`) are not indexed again, so each OCR or transcript hit appears once, as evidence.
- Only the first 200,000 characters of a text are indexed, which keeps any tsvector well under Postgres's 1 MB limit.
- Ranking is `ts_rank_cd` normalised to 0..1 (`rank / (rank + 1)`) so kinds share one list; `ts_headline` snippets are computed for the returned page only and leave the API as plain and matched runs, never markup.

## Alternatives considered
- A separate search engine (Meilisearch, OpenSearch) — one more service to run, back up and keep in sync, for a one-operator corpus that Postgres handles.
- One `simple` config only — no stemming for English, which is most of the operator's own writing.
- Per-language configs chosen from detected language — OCR and transcripts mix scripts in one text, and Postgres ships no Arabic stemmer; `simple` covers them.
- Reading blobs at query time for snippets — slow for large captures and touches the evidence store on every search.
- A trigger-maintained search table across kinds — more moving parts than generated columns, and it duplicates note and result text.

## Consequences
- New searchable text needs no code path of its own: notes and results are indexed on write, evidence on capture.
- Substring search inside a word (part of a hash or a URL path) is not covered; `pg_trgm` can add it later.
- Entity search adds a fourth source to the same union (M2.13: `graph.statement.search_tsv`, migration `0007`; an entity ranks by its best live statement). Matching is per statement: a query whose words are spread over several of an entity's values finds nothing, and `-word` only rules out the values holding it, not the entity. Matching over an aggregated per-entity text can lift this later.
- `text_content` doubles the storage of text evidence in the database (capped at 2 MiB each).
