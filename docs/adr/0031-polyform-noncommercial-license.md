# 0031 — PolyForm Noncommercial 1.0.0 as the project license

- **Status:** Accepted, amended by [ADR-0047](0047-no-ai-training-terms.md) (No AI Training terms, SPDX `LicenseRef-PolyForm-Noncommercial-1.0.0-NoAITraining`)
- **Date:** 2026-12-18
- **Related requirements:** none

## Context
The repository had no license file, so by default all rights were reserved but nothing said so. The owner wants a non-permissive, non-commercial license for Heimdall's own code.

## Decision
Heimdall's own code is licensed under the [PolyForm Noncommercial License 1.0.0](../../LICENSE) (SPDX `PolyForm-Noncommercial-1.0.0`).

- `LICENSE` holds the unmodified license text, preceded by one `Required Notice:` line naming the copyright holder.
- `backend/pyproject.toml` sets `license = "PolyForm-Noncommercial-1.0.0"`. `frontend/package.json` and the root entry of `frontend/package-lock.json` set the same identifier.
- The README carries a license badge and a short License section.
- Third-party dependencies, external tools (`deploy/images/tools/`) and container images keep their own licenses. This license covers only code written for Heimdall.

## Alternatives considered
- PolyForm Strict 1.0.0: also noncommercial, but forbids changes and redistribution entirely, which would block forks for personal use.
- CC BY-NC-SA 4.0: noncommercial with share-alike, but Creative Commons licenses are not designed for software and carry no patent grant.
- Business Source License 1.1: converts to an open license after a change date, which the owner did not ask for.
- No license: leaves the terms unstated.

## Consequences
- Commercial use of Heimdall needs a separate written license from the copyright holder.
- Heimdall is source-available, not OSI open source. Contributions are accepted under the same license.
- New dependencies stay compatible as long as they are permissive or weak-copyleft and used unmodified. A strong-copyleft (GPL or AGPL) library imported into Heimdall's own Python or TypeScript code would conflict and should go behind a subprocess or adapter boundary instead.
