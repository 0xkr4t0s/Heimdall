# 0004 — PostgreSQL (+PostGIS, TimescaleDB) as the single system of record

- **Status:** Proposed
- **Date:** 2026-10-03
- **Related requirements:** GRAPH-002/005, GEO-001/002, CORE-006

## Context
Heimdall needs relational data (cases, jobs, evidence metadata, audit), a property graph with statement-level provenance, geospatial queries, and high-volume time series (ADS-B/AIS positions).

## Decision
Use **one PostgreSQL 16 instance** with PostGIS (geometry) and TimescaleDB (hypertables for positions). The entity graph is stored as statements plus a derived edge view, queried with recursive CTEs. Full-text search uses Postgres FTS (tsvector + pg_trgm).

## Alternatives considered
- **Neo4j (or another graph DB) alongside Postgres:** better graph traversal, but two systems of record to keep in sync, plus more ops for one person. Case graphs are small (thousands to tens of thousands of nodes), well within what recursive CTEs handle.
- **Apache AGE (Cypher in Postgres):** promising; can be added later without a migration of record if traversal needs grow.
- **Elasticsearch/OpenSearch for search:** heavy. Postgres FTS is enough for one operator; revisit if search quality becomes a problem.

## Consequences
One backup, one migration tool, one connection pool. If graph queries become slow, add AGE or a read-only graph projection; this ADR would then be superseded.
