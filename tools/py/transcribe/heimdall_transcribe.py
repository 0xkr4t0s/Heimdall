"""The transcription CLI around faster-whisper (card R24, ADR-0043): media_transcribe's Whisper side,
run as its own process (04 §6) so cancelling a run kills it.

    heimdall-transcribe --model DIR [--language xx] [--task transcribe|translate] ... AUDIO.wav
    heimdall-transcribe --version

A port of `backend/heimdall/adapters/media_transcribe/engine.py` as it is (same arguments, same
output, proven by `test_transcribe.py` on what the Python engine printed). Reads a 16 kHz mono
16-bit WAV (the adapter decodes the media with ffmpeg first) and prints one JSON object per line:
`info` (language, its probability, duration), then a `segment` per piece of speech as faster-whisper
finds it, or an `error`. It loads the model from DIR only and never downloads anything
(`local_files_only`, `HF_HUB_OFFLINE` in its environment). Standalone: stdlib, numpy and
faster-whisper only, from its own locked environment (`requirements.txt`); the tools image runs it as
`python -I heimdall_transcribe.py`.
"""

from __future__ import annotations

import argparse
import json
import sys
import wave
from typing import Any

import numpy as np


def emit(obj: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def read_wav(path: str) -> np.ndarray:
    with wave.open(path, "rb") as wav:
        if wav.getnchannels() != 1 or wav.getsampwidth() != 2 or wav.getframerate() != 16000:
            raise ValueError("expected 16 kHz mono 16-bit WAV")
        raw = wav.readframes(wav.getnframes())
    return np.frombuffer(raw, dtype="<i2").astype(np.float32) / 32768.0


def version() -> str:
    import ctranslate2
    import faster_whisper

    return f"faster-whisper {faster_whisper.__version__} (ctranslate2 {ctranslate2.__version__})"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--version", action="store_true")
    parser.add_argument("--model")
    parser.add_argument("--language", default=None)
    parser.add_argument("--task", choices=["transcribe", "translate"], default="transcribe")
    parser.add_argument("--compute-type", default="int8")
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--beam-size", type=int, default=5)
    parser.add_argument("--vad", choices=["on", "off"], default="on")
    parser.add_argument("audio", nargs="?")
    args = parser.parse_args(argv)
    if args.version:
        sys.stdout.write(version() + "\n")
        return 0
    if not args.model or not args.audio:
        parser.error("--model and AUDIO are required")

    from faster_whisper import WhisperModel
    from faster_whisper.tokenizer import _LANGUAGE_CODES  # pyright: ignore[reportPrivateUsage]

    if args.language is not None and args.language not in _LANGUAGE_CODES:
        emit({"type": "error", "kind": "language", "message": f"Whisper has no language {args.language!r}"})
        return 2
    try:
        audio = read_wav(args.audio)
    except (OSError, EOFError, ValueError, wave.Error) as exc:
        emit({"type": "error", "kind": "audio", "message": str(exc)})
        return 2
    model = WhisperModel(
        args.model,
        device="cpu",
        compute_type=args.compute_type,
        cpu_threads=args.threads,
        local_files_only=True,
    )
    segments, info = model.transcribe(
        audio,
        language=args.language,
        task=args.task,
        beam_size=args.beam_size,
        vad_filter=args.vad == "on",
    )
    emit(
        {
            "type": "info",
            "language": info.language,
            "language_probability": round(float(info.language_probability), 4),
            "duration": round(float(info.duration), 3),
        }
    )
    for seg in segments:
        emit(
            {
                "type": "segment",
                "start": round(float(seg.start), 3),
                "end": round(float(seg.end), 3),
                "text": seg.text,
                "avg_logprob": round(float(seg.avg_logprob), 4),
                "no_speech_prob": round(float(seg.no_speech_prob), 4),
            }
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
