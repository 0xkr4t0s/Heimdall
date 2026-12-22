# heimdall-sanctions

Sanctions and PEP screening (card W2.11, INV-006): OpenSanctions' `sanctions` and `peps` collections in Postgres, kept current, and a matcher that scores the people and organisations of a case against them. The rules are in [docs/03 §11](../../docs/03-data-model.md#11-sanctions-and-pep-screening); the first load is in [docs/10 §2](../../docs/10-runbook.md#2-first-time-setup).

The reference shelf (card Q6, INV-011) keeps whole public datasets the same way, first the ICIJ Offshore Leaks, and copies single records into a case ([docs/03 §12](../../docs/03-data-model.md#12-reference-shelf)).

It is a platform crate and not an adapter because no request is about a case: the lists are fetched whole, on a schedule, and matched here.

| Module | Holds |
|--------|-------|
| `source` | `Source`: a collection's index, and the download of its file (continued after a break, checked against size and SHA-1), through the configured egress route |
| `load` | `refresh(db, settings, which, say)`: reads the file twice (entities, then the designations of those kept), compares by `content_hash` and writes the differences in one transaction per collection. An advisory lock keeps two refreshes apart. `Which::Configured` is the command line, `Which::Due` the nightly job, which touches only what was loaded once |
| `names` | `Name`: a name as comparable words, and the keys candidates are looked up by. Pure |
| `score` | `fit`: two `Profile`s compared, with every number of the score as a constant at the top. Pure |
| `screen` | `screen_entity`, `screen_case`: candidates from Postgres, scored; `datasets`, what is loaded |
| `routes` | `router()`: `/entities/{entity_id}/sanctions` and `/cases/{case_id}/sanctions`, mounted by `heimdall-api`; `openapi()`, their part of the document (`data/openapi.json`) |
| `reference` | The shelf: `load` (`refresh`), `find` (`find_for_entity`, `find_for_case`, with the candidates of `screen` and the score of `score`), `add` (`add_record`: a record and its links as evidence and as an import), `routes` |

Callers: `heimdall-worker` (cron `cron:refresh_sanctions`), `heimdall-cli` (`datasets refresh opensanctions|reference`, `datasets status`), `heimdall-api`.

**Changing how rows or keys are derived** (`EntityRow`, `ListingRow`, `Name::keys`) needs a higher `load::LAYOUT`, and `Name::keys` also a higher `reference::load::LAYOUT`: the next refresh then writes every row again. Changing only the score doesn't.

**Another collection** of OpenSanctions is one more name in `HEIMDALL_SANCTIONS__DATASETS`. All but `sanctions` are refreshed weekly.

## Tests

- Unit tests in `names` and `score`: spellings, scripts, what must stay under the default score.
- `tests/screening.rs`: loading, refreshing, failing and screening on the test Postgres, with a loopback stand-in for OpenSanctions; answers are held to `data/openapi.json`. Every name is invented.
- `tests/reference.rs`: the same for the shelf, and adding a record and undoing it.
- `cargo test -p heimdall-sanctions -- --ignored live` reads the real indexes, not the files.
