# heimdall-adapter-media-transcribe

The adapter `media_transcribe` (M2.8, AI-005, EVD-008; card A11), port of
`backend/heimdall/adapters/media_transcribe/`. ffprobe checks for an audio track, ffmpeg decodes
the first one to 16 kHz mono 16-bit WAV in scratch (`-protocol_whitelist file,pipe`), and
`heimdall-transcribe` (faster-whisper on a model baked into the image; `tools/py/transcribe/`,
card R24) transcribes it with VAD, optionally translating to English. The transcript is captured
as WebVTT evidence derived from the media, with tool, version, model, model digest and parameters
as its transform, and reported as a `Transcript` result with its timed segments. All three tools
run through the SDK's tool kit; nothing leaves the host.

A second adapter, `media_transcribe_language` (AI-019,
[ADR-0077](../../docs/adr/0077-speech-models-by-language-downloaded-on-request.md)), downloads the
speech model of one language and transcribes with it. `media_transcribe` uses a model that is there,
and otherwise offers it in its result (`own_model`, `likely_languages`, `language_models`). To add a
language, measure its model against the general one, then give it an entry in `MODELS`.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `language.toml`, `src/language.rs` | `media_transcribe_language`: its manifest, its input and its run |
| `src/models.rs` | The list of models by language, and the download |
| `src/parse.rs` | The three argument lists, ffprobe's answer, the engine's JSON lines, progress lines, `timestamp`, `_clock` (integers of any size), WebVTT, Python's `float()` of JSON values; ffprobe's answer and the engine's lines are read with the SDK's `pyjson::loads_str` |
| `src/lib.rs` | The input (pydantic's verdicts and schema), the run, Python's `int()`/`str()`/`_flag` of config values, `PurePosixPath` joining of the model directory |
| `tests/adapter.rs` | The Python tests on the real ffmpeg with a stand-in engine (the audio and video are copies of the reference's), and the real-Whisper test, which runs when `HEIMDALL_TEST_WHISPER_MODEL` names a model |
| `tests/language.rs` | The models by language, with small ones from a scripted server |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_transcribe_fixtures.py` wrote from the Python adapter |

## Parity

The generator (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) runs the Python
adapter against `fake_tool.sh`, installed as `ffprobe`, `ffmpeg` and `heimdall-transcribe` in a case
directory. It replays the version line, ffprobe's answer, ffmpeg's progress lines and whether it
writes the WAV, the engine's lines, stderr and exit codes, and logs every call with its arguments,
plus the engine's environment and working directory. Neither side depends on the installed
ffmpeg or on Whisper. It writes pydantic's verdict on 252 inputs, the pure functions on made-up
arguments (62 engine lines, 48 ffprobe answers, 111 times through `timestamp` and `_clock`) and 157
runs, compared on results, progress, captures (bytes included), the tools' calls, the engine's
environment and the summary or error. `--fuzz N --seed S --out DIR` writes a bigger set;
`MEDIA_TRANSCRIBE_PARITY_DIR=DIR cargo test -p heimdall-adapter-media-transcribe --test parity`
runs on it (checked on two seeds of 8 times the cases).

## Where it differs from the reference

- The engine is started as `heimdall-transcribe` (on `PATH` in the tools image), where the
  reference starts `python -I engine.py`; the arguments after the program are the same, so are the
  environment (`HF_HUB_OFFLINE`, `HF_HUB_DISABLE_TELEMETRY`, `OMP_NUM_THREADS`) and the working
  directory. `MediaTranscribe::with_engine` starts another program (the tests' stand-ins). The
  manifest is unchanged, so the config and its hash stay the reference's. The version and "not
  installed" messages name `heimdall-transcribe` where the reference names its Python.
- The engine gets `--own-model` for each language with a model of its own, unless it translates. The
  parity test takes that argument out before it compares. A result has the fields for it only when
  they say something.
- Where the reference raises an exception it doesn't catch (`OverflowError` from `float()` of a
  huge int in an engine line or a progress line, `ValueError`/`OverflowError` from `_clock` or
  `round` of a NaN or infinite time, `AttributeError`/`TypeError` on an ffprobe answer of the wrong
  shape, `KeyError`/`ValueError` from config values), the Python runner records a crash; this port
  fails the run as `ParseError` with a text naming the exception. A missing ffprobe or ffmpeg is
  `SourceUnavailable` (the SDK's `run_tool`), a crash in Python. The parity test checks only that
  the run fails, and that what came before the failure is the same.
- Config ints (`threads`, `beam_size`) are `i64`: one beyond 64 bits is refused.
- NaN and infinite floats in a result or a transform are `null`, as `serde_json` writes them;
  pydantic's JSON dump writes `null` for the result too, the Python test kit keeps the raw float in
  the transform.
- A `RecursionError` comes at the SDK's `pyjson::MAX_DEPTH` (1,000 levels), CPython's at about 8,000; it ends the run on both sides.
- A lone surrogate in an engine line's text (`"\ud800"`) becomes U+FFFD; Python keeps it in the
  string and then can't encode the WebVTT (not in the fixtures).
- The engine's version and the model's digest are kept per adapter value rather than per process;
  the catalogue holds one adapter per process, so they are asked as often.

## What looked wrong in the reference (ported as it is)

- ffprobe or ffmpeg missing crashes the run (`run_tool` doesn't catch `FileNotFoundError`), while a
  missing engine is `SourceUnavailable` from `tool_version`.
- The config is read before the evidence: a bad `threads` or `beam_size` fails even a run on a
  missing item, and with an exception rather than a typed error.
- A float in an engine line too big for a float (`"start": 1e999` reads as infinity, but an int of
  400 digits) is an `OverflowError` that ends the run, though the callback skips `ValueError`,
  `TypeError` and `KeyError` lines.
- An infinite or NaN segment end crashes the run in `_clock` while it reports progress, before the
  transcript is written; a NaN start crashes later in `timestamp`.
- The mime check is case-sensitive (`Audio/ogg` is refused) and takes `audio/` and `video/` only.
- `str()` of a non-string `language`, `text`, `kind` or `message` is used as is: `"language": 12`
  is reported as language `12`, a list as its Python `repr`.
- An error line anywhere wins over a successful run (a late `error` after all segments fails it),
  and the last error line wins over earlier ones.
- The engine's `info` line may come after segments; progress then uses ffprobe's duration until it
  arrives. A zero `duration` in `info` also falls back to ffprobe's.
- A relative `models_dir` is resolved against the worker's working directory, and a `model` given
  as an absolute path replaces `models_dir` (`PurePosixPath` joining).
