# 0009 — Content-addressed evidence store on the filesystem

- **Status:** Proposed
- **Date:** 2026-10-03
- **Related requirements:** EVD-001/005/007

## Context
Evidence must be immutable, deduplicated and verifiable. The deployment is one host.

## Decision
Store blobs on a Docker volume at `sha256/<aa>/<bb>/<sha256>`, behind a `BlobStore` interface (`put`, `get`, `exists`, `verify`, `delete`). Metadata lives in Postgres (`evidence.item`). Writes are hash-before-rename and atomic.

## Alternatives considered
- **MinIO / S3-compatible object store:** adds a service. MinIO's licensing and community-edition changes add risk. The `BlobStore` interface keeps an S3 backend possible later.
- **Blobs in Postgres (bytea / large objects):** bloats the database and its backups; poor for multi-GB video.

## Consequences
Simple backups (restic over the directory). The integrity check is a re-hash walk. Path-based dedup is free.
