# heimdall-adapter-media-keyframes

The adapter `media_keyframes` (M1.2, MV-002, EVD-008; card A9), port of
`backend/heimdall/adapters/media_keyframes/`. One ffmpeg pass keeps the first frame, every scene
cut and a frame each `interval_s` since the last kept one; frames within `max_distance` pHash bits
of a kept one are dropped; the rest are captured as JPEG evidence derived from the video, with the
tool, version, timestamp, reason and parameters as their transform, and reported as `Keyframe`
results for the frame picker. ffmpeg and ffprobe run through the SDK's tool kit with
`-protocol_whitelist file,pipe`.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | ffmpeg's and ffprobe's arguments, the frame log, progress lines, `reason`, `keep_distinct` |
| `src/pyjson.rs` | `json.loads` of a `str` (the scanner of `heimdall-adapter-ti-crtsh`), for ffprobe's answer |
| `src/lib.rs` | The input (pydantic's verdicts and schema), the run, Python's `float()`/`int()`/`str()` of config values |
| `tests/adapter.rs` | The Python tests on the real ffmpeg (the video is a copy of the reference's), the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_keyframes_fixtures.py` wrote from the Python adapter |

## Parity

The generator (command in its docstring; `backend.yml` reruns it with `--check`) runs the Python
adapter against `fake_tool.sh`, a fake ffmpeg and ffprobe that replay a case directory (version
line, ffprobe answer, progress lines, frame log, frames, stderr, exit code), so neither side depends
on the installed ffmpeg's version. The frames are JPEGs cut once from the reference's video
(`tests/fixtures/frames/`, command in the docstring), plus a PNG and a file that isn't an image.
It writes pydantic's verdict on 409 inputs, the pure functions on made-up arguments (98 frame logs)
and 118 runs. `--fuzz N --seed S --out DIR` writes a bigger set;
`MEDIA_KEYFRAMES_PARITY_DIR=DIR cargo test -p heimdall-adapter-media-keyframes --test parity` runs
on it (checked on two seeds of 193 runs each).

## Where it differs from the reference

- Where the reference raises an exception it doesn't catch (`ValueError` from `float()` or `int()`
  of a config value or a frame-log number, `TypeError`, `AttributeError` on an ffprobe answer that
  isn't an object, `KeyError`, a missing frame file, a frame Pillow can't open), the Python runner
  records a crash; this port fails the run as `ParseError` with a text naming the exception. A
  missing ffprobe binary is `SourceUnavailable` (the SDK's `run_tool`), a crash in Python. The
  parity test only checks that the run fails, and that what came before the failure is the same.
- Ints are `i64`: a config integer beyond 64 bits is refused. `out_time_us` beyond `u64` is read
  approximately (Python divides exactly).
- The frame size comes from the `image` crate's header reading, not Pillow's; ffmpeg writes JPEGs,
  which both read the same.
- The ffmpeg version is kept per adapter value rather than per process; the catalogue holds one
  adapter per process, so it is asked as often.

## What looked wrong in the reference (ported as it is)

- ffmpeg missing is `SourceUnavailable` ("… is not installed", from `tool_version`), but ffprobe
  missing crashes the run, since `run_tool` doesn't catch `FileNotFoundError`.
- ffprobe's answer is read from `stdout_tail`, the last 50 lines: a JSON answer longer than that
  is "unexpected ffprobe output".
- Config values aren't checked: a negative `max_frames` slices from the end (`-1` drops the last
  frame, and the summary says "capped at -1"), a negative `max_distance` keeps every frame, and a
  `scene_threshold` of 0 makes every non-first frame with a score a scene cut. `max_frames` is
  printed as configured ("capped at 2.7").
- The version is cached once per worker process whatever `ffmpeg_bin` says, so changing
  `ffmpeg_bin` keeps the first version until a restart.
- A duration of `NaN` or `inf` from ffprobe is used: progress then says "Scanned 5 of nan s" or
  stays at 2 %.
- A run cancelled while frames are being saved reports every kept frame in `results` and
  `evidence`, not the ones saved; `dropped` counts frames cut by `max_frames` as dropped.
