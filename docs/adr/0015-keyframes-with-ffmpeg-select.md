# 0015 — Keyframes with ffmpeg's scene score, pHash without SciPy

- **Status:** Proposed
- **Date:** 2026-10-04
- **Related requirements:** MV-002, EVD-008, NFR-004; amends [ADR-0003](0003-tech-stack.md) (media tooling)

## Context
MV-002 asks for scene-change detection plus a fixed-interval fallback, with near-duplicates dropped by perceptual hash. ADR-0003 named PySceneDetect and `imagehash`. PySceneDetect needs OpenCV (about 60 MB of wheels) and decodes the video itself, and then ffmpeg decodes it again to write the frames. NFR-004 allows 60 s for a 5-minute 1080p video. `imagehash` pulls in SciPy and PyWavelets for one DCT.

## Decision
- **One ffmpeg pass** chooses and writes the frames: `select='eq(n,0)+gt(scene,T)+gte(t-prev_selected_t,I)'` keeps the first frame, every frame whose scene score exceeds `T` (default 0.3), and a frame whenever `I` seconds (default 2) passed since the last kept one. `metadata=print` logs each kept frame's timestamp and scene score, which gives the reason (`first`, `scene`, `interval`) recorded in the evidence `transform`. Measured on 2026-10-04: a 5-minute 1080p30 video in 16 s in the `heimdall-backend` image (ffmpeg 5.1, 4 CPUs) and 10 s on an M-series Mac (ffmpeg 8.1).
- **pHash with numpy and Pillow** (`heimdall.core.imaging`): the same algorithm as `imagehash.phash`, with the DCT as a matrix product. It matched `imagehash` bit for bit on the images tested. Fusion (MV-004) uses the same function for result thumbnails. The evidence store applies it to every image at capture and stores it in `evidence.item.phash` (bit(64), 03 §4).
- ffmpeg runs with `-protocol_whitelist file,pipe`, so a crafted media file can't make it open network resources (06 §8).

## Alternatives considered
- **PySceneDetect + OpenCV:** more detector types (adaptive, threshold), but a second decoding pass, a large dependency, and nothing MV-002 needs.
- **Interval frames, then scene detection on those:** misses cuts between samples.
- **`imagehash`:** the reference implementation; kept as the cross-check, not a dependency.

## Consequences
- Frames are JPEG (`-q:v 2`); the original video stays untouched as the parent evidence item (05 §1 rule 2).
- Tuning lives in `media_keyframes/adapter.toml` (interval, threshold, duplicate distance, frame cap) and per job.
- If adaptive scene detection is needed later (e.g. for slow fades), PySceneDetect can come back as an option without changing the evidence format.
