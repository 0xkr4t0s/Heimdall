"""The transcription CLI around faster-whisper (card R24, ADR-0043): media_transcribe's Whisper side,
run as its own process (04 §6) so cancelling a run kills it.

    heimdall-transcribe --model DIR [--language xx] [--task transcribe|translate] ... AUDIO.wav
    heimdall-transcribe --model DIR --own-model bn=DIR|bn= ... AUDIO.wav
    heimdall-transcribe --version

`--own-model` names a language the general model can't write down, with the directory of a model made
for it, or nothing after `=` when there is none on this machine (ADR-0077). The general model still
detects the language. Without `--own-model` the CLI does what the Python engine did.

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


def own_model(text: str) -> tuple[str, str]:
    language, sep, directory = text.partition("=")
    if not language or not sep:
        raise argparse.ArgumentTypeError(f"expected LANGUAGE=DIR, not {text!r}")
    return language, directory


# A cue of a language model ends with a sentence, at a pause, or when it gets this long.
SENTENCE_ENDS = ("।", "॥", "?", "!", ".")
PAUSE_S = 0.8
CUE_S = 8.0
# How many of the likeliest languages are reported.
CANDIDATES = 5


def cues(words: list[Any]) -> list[list[Any]]:
    """A stretch's words as cues. Models made for one language write a stretch of up to 30 s with no
    times in it, so its cues come from the words' own times."""
    out: list[list[Any]] = []
    for word in words:
        last = out[-1] if out else None
        if (
            last is None
            or last[-1].word.rstrip().endswith(SENTENCE_ENDS)
            or word.start - last[-1].end > PAUSE_S
            or word.end - last[0].start > CUE_S
        ):
            out.append([word])
        else:
            last.append(word)
    return out


def write_down_in(language: str, directory: str, audio: np.ndarray, args: argparse.Namespace) -> None:
    """Prints the segments of a model made for `language`."""
    from faster_whisper import WhisperModel

    model = WhisperModel(
        directory,
        device="cpu",
        compute_type=args.compute_type,
        cpu_threads=args.threads,
        local_files_only=True,
    )
    # CTranslate2 stops after half of this many tokens. The default, 448, cuts dense scripts short: a
    # stretch of Bengali can need more than 224. 880 allows 440, and 448 is what the model can hold.
    model.max_length = 880
    # One greedy pass. A retry at a higher temperature made up words, and took minutes.
    segments, _ = model.transcribe(
        audio,
        language=language,
        task="transcribe",
        beam_size=1,
        temperature=0.0,
        condition_on_previous_text=False,
        without_timestamps=True,
        word_timestamps=True,
        vad_filter=args.vad == "on",
    )
    for seg in segments:
        for cue in cues(seg.words or []):
            emit(
                {
                    "type": "segment",
                    "start": round(float(cue[0].start), 3),
                    "end": round(float(cue[-1].end), 3),
                    "text": "".join(word.word for word in cue),
                    "avg_logprob": round(float(seg.avg_logprob), 4),
                    "no_speech_prob": round(float(seg.no_speech_prob), 4),
                }
            )


def in_own_model(info: dict[str, Any], directory: str, audio: np.ndarray, args: argparse.Namespace) -> int:
    """The rest of a run whose language has a model of its own: with it, or only that it is missing. The
    general model's words for such a language are worthless, so none are printed in its place."""
    found = bool(directory)
    info = {**info, "duration": round(len(audio) / 16000, 3), "own_model": "used" if found else "missing"}
    emit(info)
    if found:
        write_down_in(info["language"], directory, audio, args)
    return 0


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
    parser.add_argument("--own-model", type=own_model, action="append", default=[], metavar="LANGUAGE=DIR")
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
    # Translating is left to the general model: one made for a language only writes that language.
    own = dict(args.own_model) if args.task == "transcribe" else {}
    if args.language in own:
        info_line = {"type": "info", "language": args.language, "language_probability": 1.0}
        return in_own_model(info_line, own[args.language], audio, args)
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
    info_line: dict[str, Any] = {
        "type": "info",
        "language": info.language,
        "language_probability": round(float(info.language_probability), 4),
    }
    # Without speech there is a "language" too, always unsure, and nothing to ask about.
    if own and args.language is None and info.duration_after_vad:
        likely = sorted(info.all_language_probs or [], key=lambda item: -item[1])[:CANDIDATES]
        info_line["candidates"] = [[code, round(float(share), 4)] for code, share in likely]
    if info.language in own:
        del model, segments  # room for the other one; nothing was transcribed yet
        return in_own_model(info_line, own[info.language], audio, args)
    emit({**info_line, "duration": round(float(info.duration), 3)})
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
