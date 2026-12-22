# heimdall-sanctions

Sanctions and PEP screening (card W2.11, INV-006): OpenSanctions' `sanctions` and `peps` collections in Postgres, kept current, and a matcher that scores the people and organisations of a case against them. The rules are in [docs/03 §10](../../docs/03-data-model.md#10-sanctions-and-pep-screening); the first load is in [docs/10 §2](../../docs/10-runbook.md#2-first-time-setup).

It is a platform crate and not an adapter because no request is about a case: the lists are fetched whole, on a schedule, and matched here.

| Module | Holds |
|--------|-------|
| `source` | `Source`: a collection's index, and the download of its file (continued after a break, checked against size and SHA-1), through the configured egress route |
| `load` | `refresh(db, settings, which, say)`: reads the file twice (entities, then the designations of those kept), compares by `content_hash` and writes the differences in one transaction per collection. An advisory lock keeps two refreshes apart. `Which::Configured` is the command line, `Which::Due` the nightly job, which touches only what was loaded once |
| `names` | `Name`: a name as comparable words, and the keys candidates are looked up by. Pure |
| `score` | `fit`: two `Profile`s compared, with every number of the score as a constant at the top. Pure |
| `screen` | `screen_entity`, `screen_case`: candidates from Postgres, scored; `datasets`, what is loaded |
| `routes` | `router()`: `/entities/{entity_id}/sanctions` and `/cases/{case_id}/sanctions`, mounted by `heimdall-api`; `openapi()`, their part of the document (`data/openapi.json`) |

Callers: `heimdall-worker` (cron `cron:refresh_sanctions`), `heimdall-cli` (`datasets refresh opensanctions`, `datasets status`), `heimdall-api`.

**Changing how rows or keys are derived** (`EntityRow`, `ListingRow`, `Name::keys`) needs a higher `load::LAYOUT`: the next refresh then writes every row again. Changing only the score doesn't.

**Another collection** of OpenSanctions is one more name in `HEIMDALL_SANCTIONS__DATASETS`. All but `sanctions` are refreshed weekly.

## Tests

- Unit tests in `names` and `score`: spellings, scripts, what must stay under the default score.
- `tests/screening.rs`: loading, refreshing, failing and screening on the test Postgres, with a loopback stand-in for OpenSanctions; answers are held to `data/openapi.json`. Every name is invented.
- `cargo test -p heimdall-sanctions -- --ignored live` reads the two real indexes, not the files.
