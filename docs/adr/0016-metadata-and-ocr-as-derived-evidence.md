# 0016 — Metadata and OCR text as derived evidence

- **Status:** Proposed
- **Date:** 2026-10-05
- **Related requirements:** MV-007, MV-016, EVD-001, EVD-008

## Context
MV-007 asks for all metadata of images and videos with GPS, device, software and timestamps highlighted; MV-016 asks for multilingual OCR of images and keyframes. Both are tool output about an evidence item, and a reviewer has to be able to tell later which tool and version said what. Adding tables or columns for them would duplicate what the evidence model already gives derived items (`derived_from`, `transform`, hash, audit).

## Decision
- **Both are derived evidence items** made by tool adapters on the `media` queue. `media_metadata` captures one JSON document: ExifTool's tags (`-j -G3:1 -a -u -ee`, so embedded GPS tracks come too), ffprobe's output for video and audio, and the summary the UI highlights. `media_ocr` captures the cleaned text as `text/plain`. `transform.op` is `metadata` or `ocr`. The evidence panel finds them with `GET /api/cases/{id}/evidence?derived_from=`.
- **The report leaves out our own file-system details**: ExifTool's `System` and `ExifTool` groups, `SourceFile`, and ffprobe's `filename` describe the blob store, not the file. Everything else is kept as the tools print it, in their order. The JSON is byte-identical for the same input and tool versions, so a re-run de-duplicates (EVD-001).
- **Timestamps keep the file's own value.** The summary adds an ISO form with an offset only when the file has one; QuickTime dates are marked UTC because that format defines them so (`assumed_utc`).
- **OCR reads an upright copy** (EXIF orientation applied, alpha flattened) in scratch, never the evidence file. If the median line is under 20 px, or nothing is found, a 2x copy is read too and the reading with the higher total word confidence wins. Measured on 2026-10-05: enlarging recovers 12 px text but breaks 34 px Arabic, so neither "always" nor "by image size" works.
- **Tools come from Debian** (ExifTool 12.57, Tesseract 5.3.0 with 13 language packs, 40 MB), pinned in the Dockerfile like ffmpeg. The version used is recorded in each item's `transform`.

## Alternatives considered
- **Metadata in a column (jsonb) on `evidence.item`:** quicker to query, but it would be unhashed, mutable data on an immutable row, and a second ExifTool version couldn't sit beside the first.
- **Only results, no evidence item:** results aren't hashed or audited as evidence, and metadata is often what a verification rests on.
- **Upstream ExifTool tarball:** newer, but another checksum to maintain; Debian's security updates are enough for a reader that runs as non-root in the worker.

## Consequences
- OCR text isn't searchable yet: M2 search indexes derived text items into `text_extracted` (03 §4), which finishes MV-016.
- An embedded thumbnail that differs from the main image is a known verification signal; extracting it (`exiftool -b -ThumbnailImage`) as another derived item is a small follow-up.
