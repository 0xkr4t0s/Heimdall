"""Postgres full-text search expressions shared by the searchable tables (CORE-007, M2.9).

Every indexed text is parsed twice: with `english` (stems, so "running" finds "run") and with
`simple` (each word as written, which is what Cyrillic, Arabic, names and handles need). A query
matches either. Only the first INDEX_CHARS characters are indexed, which keeps a tsvector well
under Postgres's 1 MB limit for any text.
"""

from __future__ import annotations

CONFIGS = ("english", "simple")
INDEX_CHARS = 200_000
# Every string value of a JSON document (job results), as one JSON array of strings.
JSON_STRINGS = "jsonb_path_query_array({col}, 'strict $.** ? (@.type() == \"string\")')::text"


def tsvector(text_sql: str) -> str:
    """SQL for the index of `text_sql`; used in generated columns, so it must stay immutable."""
    return " || ".join(f"to_tsvector('{c}'::regconfig, left({text_sql}, {INDEX_CHARS}))" for c in CONFIGS)


def tsquery(param_sql: str) -> str:
    """SQL for the query of an operator's words (web-search syntax: "phrase", or, -not)."""
    return " || ".join(f"websearch_to_tsquery('{c}'::regconfig, {param_sql})" for c in CONFIGS)
