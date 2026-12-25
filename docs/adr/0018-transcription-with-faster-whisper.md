# 0018 — Transcription with faster-whisper, a baked-in model, in its own process

- **Status:** Proposed; [ADR-0077](0077-speech-models-by-language-downloaded-on-request.md) adds models that are downloaded on request
- **Date:** 2026-10-10
- **Related requirements:** AI-005, EVD-008, NFR-012; follows [ADR-0010](0010-llm-provider-abstraction.md) (transcription runs locally)

## Context
AI-005 asks for local speech-to-text of audio and video evidence, with timestamps, so transcripts can be searched (CORE-007) and fed to extraction (AI-001). [11](../11-data-sources.md) named two Whisper-family engines: faster-whisper and whisper.cpp. The worker containers run on CPU, have a read-only root filesystem, and every outbound connection has to go through `core.egress` (06 §2). 04 §1 listed transcription under the `ai` kind, whose queue has no worker yet.

## Decision
- **faster-whisper** (Whisper on CTranslate2), pinned in `uv.lock`, int8 on CPU. It is a Python wheel, so there is nothing to compile into the image; whisper.cpp would need a build stage per architecture for similar CPU speed.
- **The model is baked into the image** (`/models/whisper/<name>`, `small` by default, build args `WHISPER_MODEL` and `WHISPER_MODEL_REVISION`). The engine loads it with `local_files_only` and `HF_HUB_OFFLINE=1`, so a run never downloads anything and needs no egress route. Each transcript's `transform` records the model name and the SHA-256 of its weights (NFR-012).
- **A tool adapter on the `media` queue**, `media_transcribe`, not an `ai` adapter: no LLM and no provider policy are involved, and it is the same shape as `media_ocr` (04 §6). ffmpeg (`-protocol_whitelist file,pipe`) decodes the first audio track to 16 kHz mono WAV in scratch; `engine.py` runs Whisper in its own process (`python -I`, `tool_env`), printing JSON lines that drive progress, so cancellation kills it like any other tool. It reads the WAV with the stdlib, so PyAV never parses case media.
- **WebVTT** is the derived evidence: timestamps and text in one readable file that a browser can also play as captions under the video. The `Transcript` result carries the same segments with Whisper's confidence signals (`avg_logprob`, `no_speech_prob`).
- Silero VAD (bundled with faster-whisper) is on by default, so silence and music don't turn into invented words. `task=translate` gives English text of any language.

## Alternatives considered
- **whisper.cpp:** fast and dependency-free at run time, but a compiled binary to build and pin, and its JSON output only appears at the end, so no progress.
- **openai-whisper (PyTorch):** the reference, but PyTorch adds about 1 GB and runs slower on CPU.
- **Download the model on first use:** smaller image, but the worker would need an egress route to Hugging Face and the first run would stall; a missing model now fails clearly instead.

## Consequences
- The image grows by the model (`small` ≈ 0.5 GB) plus CTranslate2 and onnxruntime. Another size is a rebuild with `WHISPER_MODEL` and `HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__MODEL` (10 §4).
- CPU time: `small` runs at a few times real time on 4 threads, so one transcription runs at a time per media worker (`concurrency = 1`) and the run timeout is 2 h.
- CI downloads the `tiny` model once (cached) and runs the real-engine tests on it; locally they skip without `HEIMDALL_TEST_WHISPER_MODEL`.
