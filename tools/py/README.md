# tools/py: the Python that remains

Card R24 ([ADR-0043](../../docs/adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)). The Rust backend keeps Python only where no Rust equivalent exists, and only as separate programs: an adapter starts them through the adapter SDK's tool kit (`heimdall_adapter_sdk::tool_kit::run_tool`, [04 §6](../../docs/04-adapter-spec.md)) with a scrubbed environment, and reads their output as JSON or lines. Nothing here imports Heimdall, and Heimdall imports nothing from here.

| Tool | Adapter | Started as (in the tools image) | Output read |
|------|---------|----------------------------------|-------------|
| `yt-dlp/` yt-dlp with deno and curl_cffi | `media_ingest` (A10) | `yt-dlp` | its info JSON file |
| `maigret/` Maigret | `inv_username` (A17), [ADR-0027](../../docs/adr/0027-username-tools-in-their-own-venvs-recursion-in-the-adapter.md) | `maigret` | its JSON report |
| `sherlock/` Sherlock | `inv_username` (A17) | `sherlock` | its text lines |
| `transcribe/` the transcription CLI around faster-whisper | `media_transcribe` (A11), [ADR-0018](../../docs/adr/0018-transcription-with-faster-whisper.md) | `heimdall-transcribe` | one JSON object per line |

Each tool has its own environment, locked with hashes: `requirements.in` names the pin and `requirements.txt` is compiled from it (`uv pip compile --universal --generate-hashes`, Python 3.12). `scripts/update_tools.sh <tool> [version]` bumps or relocks one. Until gate G3 the frozen Python backend runs yt-dlp and faster-whisper from its own `uv.lock`, so `yt-dlp/` and `transcribe/` are compiled against it and `test_pins.py` fails if any shared package drifts; the Rust worker then calls the very versions the reference called.

## The tools image

`deploy/images/tools.Dockerfile` installs each environment into `/opt/tools/<tool>` and links the commands into `/usr/local/bin`, with Debian's ffmpeg, ExifTool and Tesseract held as the backend image holds them, and the Whisper model under `/models/whisper/<size>` (target `tools`; `tools-nomodel` leaves the model out). The Rust image (card R26) is built `FROM` it.

```
docker build -f deploy/images/tools.Dockerfile --target tools -t heimdall-tools .
```

## The transcription CLI

`transcribe/heimdall_transcribe.py` is `backend/heimdall/adapters/media_transcribe/engine.py` as it is: same arguments, same output, same exit codes.

```
heimdall-transcribe --model DIR [--language xx] [--task transcribe|translate] [--compute-type int8]
                    [--threads 4] [--beam-size 5] [--vad on|off] AUDIO.wav
heimdall-transcribe --version
```

It reads a 16 kHz mono 16-bit WAV and prints `{"type": "info", "language", "language_probability", "duration"}`, then one `{"type": "segment", "start", "end", "text", "avg_logprob", "no_speech_prob"}` per piece of speech, or `{"type": "error", "kind": "language"|"audio", "message"}` with exit code 2. A usage error exits 2 with argparse's message on stderr; a failure inside faster-whisper (a missing model, say) exits 1 with a traceback on stderr and nothing on stdout. It loads the model from DIR only; the adapter also sets `HF_HUB_OFFLINE=1`, `HF_HUB_DISABLE_TELEMETRY=1` and `OMP_NUM_THREADS`.

## Tests

```
uv run --no-project --python 3.12 --with pytest --with numpy==2.5.3 pytest tools/py
uv run --no-project --python 3.12 --with numpy==2.5.3 python scripts/rust_parity/transcribe_fixtures.py --check
```

- `transcribe/test_transcribe.py`: the CLI on the 26 cases of `stub_whisper.py` prints, exits and drives faster-whisper exactly as the Python engine did (`fixtures/engine_cases.json`, written by `scripts/rust_parity/transcribe_fixtures.py` from the reference). A stand-in library records the model's options, the transcription's options and the audio handed over, so the comparison covers both sides. On the real locked environment it also checks `--version`, that errors come before any model loads, that an empty model directory fails without a download and, given `HEIMDALL_TEST_WHISPER_MODEL`, a real transcription.
- `test_pins.py`: every lock is hashed and follows its `requirements.in`; `yt-dlp/` and `transcribe/` agree with `backend/uv.lock` (skipped once `backend/` is gone).

CI (`.github/workflows/tools-py.yml`): ruff, the fixture check and the tests; each lock installed with its hashes and the tool started (the CLI's tests on Whisper tiny); the image built without the model and each tool started in it.

## What looked wrong in the reference (ported as it is)

- An empty or truncated WAV is an `audio` error with an empty `message` (`EOFError` carries none).
- A failure while loading the model or transcribing isn't caught: it exits 1 with a Python traceback instead of an `error` line, so the adapter sees an exit code and a stderr tail, not a typed error.
- The language check uses faster-whisper's private `_LANGUAGE_CODES`.
