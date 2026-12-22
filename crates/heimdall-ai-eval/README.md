# heimdall-ai-eval

Two evaluations: entity extraction (below) and the geolocation agent ([`geoint_eval`](#geoint_eval)).

The AI evaluation (08 §6, AI-007; card R23, docs/02 §5.1 layer 6). Port of
`backend/heimdall/ai_eval/` (`corpus.py`, `score.py`, `run.py`); the command, `heimdall ai-eval`,
is in `heimdall-cli` (`src/commands/eval.rs`, port of `ai_eval` in `cli.py`).

It sends every document of the corpus (`backend/tests/ai_eval/corpus/`) to a provider exactly as
`ai_extract` would, through the adapter catalogue (`heimdall_adapters::ai_extract`: its chunk
settings and rate limit from `adapter.toml`, `chunks`, the `extract_entities` prompt, the
`Extraction` output schema, `describe_source`, `locate`, `supports` and `plan`), scores entity and
relation precision and recall per schema and citation validity, and checks the merge gate against
the stored baseline (`backend/tests/ai_eval/baseline.json`, not stored yet).

## API

- `corpus`: `load(dir) -> Vec<Document>` (checked as Python checks it; `CorpusError::Invalid` is
  Python's `CorpusError`, `Unreadable` what Python lets escape), `fingerprint(dir)`, `fold`,
  `validate_line` (`ExpectedDoc.model_validate_json`, with pydantic's `ValidationError` text),
  `corpus_dir()`, `RELATION_ENDS`, `UNDIRECTED`.
- `score`: `score_doc`, `failed_doc`, `totals`, `gate`, `THRESHOLDS`, `MAX_DROP`, `MIN_SUPPORT`,
  `OVERALL`; dicts are kept in Python's insertion order (`Table`, `Ordered`).
- `run`: `RunConfig` (default: `ai_extract`'s settings), `evaluate(provider, docs, config,
  progress)`, `Report` (`to_json` is `json.dumps(asdict(report), indent=2, ensure_ascii=False)`),
  `read_baseline`, `write_baseline`.
- `testing::ScriptedProvider`: answers and errors from a script, records every prompt (also
  used by `heimdall-cli`'s tests).
- `py`: the Python bits the messages rely on (`splitlines`, UTF-8 and `OSError` texts, `pathlib`
  printing).

## geoint_eval

The geolocation evaluation (GEO-021, card MG.11a; docs/13 §10, docs/08 §6.1), run by `heimdall
geoint-eval`. It has no Python reference.

- `corpus`: `load(dir)` reads and checks a corpus and lists every problem; `fingerprint`.
- `recordings`: `Recordings` (the calls recorded for a photo), `of_run` (what a finished run did, read
  from the database), `Replay` (stands in for an adapter and answers from a recording),
  `recordable` (which adapters are recorded: all but `ai` ones and local tools).
- `bench`: `evaluate(BenchParts, items, progress)`. `Bench` holds the scratch database
  (`heimdall_store::testing`), Redis and folder, claims the runs an investigation queues and executes
  them through `heimdall_jobs::execute_run`, each with the registry that fits it. `Part` is what can
  be switched off.
- `score`: `Photo`, `Summary`, `Report`, `gate`, `incomparable`, the baseline file.
- `judge`: the optional reasoning score (`geolocate_judge.v1`).

`geoint_corpus/` is the smoke corpus. A run may take hours on a real corpus; a scratch database older
than an hour is dropped when tests build a new template on the same server, so don't run the
workspace's tests on it meanwhile (`deploy/docker-compose.eval.yml` has a server of its own).

## Checking it against Python

`scripts/rust_parity/ai_eval_fixtures.py` (from `backend/`, `uv run python ...`; `--check` in
`backend.yml`) writes:

- `tests/fixtures/corpus.json`: the repository's corpus as `load` reads it and its fingerprint;
  `fold` on made-up values; 330 `expected.jsonl` lines, valid and broken (mutated fields, bad JSON,
  lone surrogates, NaN), with what pydantic makes of them; 60 small corpora with what `load` says.
- `tests/fixtures/score.json`: 120 answers (oracle answers, mutated, plus random extractions),
  chunked, with their `DocScore`; totals over groups of them; 200 gate cases.
- `tests/fixtures/runs.json`: 40 `evaluate` runs on a scripted provider (answers, retried and
  final errors of every class, chunk settings, prompt versions): prompts sent, waits, progress lines
  and reports.
- `crates/heimdall-cli/tests/fixtures/ai_eval.json`: 30 `heimdall ai-eval` invocations in order on
  a scratch copy of four documents (store, compare, regress, accept, subsets, unknown documents,
  policies, unwritable files, other-corpus and corrupt baselines, the default corpus path).

`--fuzz N --seed S --out DIR` writes N times more cases; `AI_EVAL_PARITY_DIR=DIR cargo test -p
heimdall-ai-eval --test parity` runs on them (an absolute path). Seven seeds at `--fuzz 8` match.
`tests/eval.rs` ports `backend/tests/ai_eval/test_eval.py`.

## Differences from Python

- pydantic parses `expected.jsonl` lines with jiter. Its error messages are serde_json's, with the
  exceptions handled here: the column of a `\u` escape whose digits aren't hex, and the tokens jiter
  reads and serde_json refuses (`NaN`, `Infinity`, `-Infinity`, numbers past f64's range), which
  are blanked out before serde_json looks for the error; a value that starts like `NaN` or
  `Infinity` and isn't is reported as jiter reports a cut-short keyword. 170,000 reviewer-fuzzed
  lines (broken JSON, wide values) match.
- A baseline whose metric or support values aren't numbers: Python reads it and fails later with a
  `TypeError` traceback; here reading fails (exit 1). A `dict()` over a list of pairs is read as
  Python reads it.
- The default corpus is found from the crate's source directory (`CARGO_MANIFEST_DIR`), as Python
  found it from its module file; it moves when card R26 removes `backend/`.

## Reference oddities ported, not fixed

- When nothing at all is proposed, the gate reports both `citation.validity: nothing to measure`
  and, against a baseline, `citation.validity: in the baseline (…) but not measured now`.
- A document whose call fails is scored with `score_doc(doc, [])`, so its expected entities count
  as missed against the recall of their schemata (by design), and the report's provider and model
  come from the last call that answered (None if none did).
- `--doc` names are deduplicated and sorted only in the "unknown documents" message; the run keeps
  the corpus order.
