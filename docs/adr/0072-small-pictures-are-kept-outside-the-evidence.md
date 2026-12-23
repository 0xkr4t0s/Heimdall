# 0072 — Small pictures of evidence are made on request and kept outside the evidence store

- **Status:** Accepted (card V6a)
- **Date:** 2026-12-23
- **Related requirements:** UI-010, EVD-001, EVD-007, EVD-008

## Context
The Evidence tab and the case overview are to show pictures as pictures. Loading dozens of originals of several megabytes for that is slow, and a video or a page capture has no picture a browser can show small. EVD-008 makes a derived file an evidence item with a parent, a hash and an audit entry, which is right for a crop an analyst made and wrong for a tile on a screen: it would double the list it illustrates, and fill the audit log with entries nobody caused.

## Decision
- **A small picture is not evidence.** It has no row, no hash on record and no audit entry. Nothing cites it, and it is in no export.
- **It is made when it is first asked for,** and kept in `<evidence>/cache/thumbnails/<aa>/<sha256>`, beside `sha256/` and not in it. `cache/` is already left out of backups and can be deleted at any time.
- **It goes with its blob.** The tombstone delete removes the blob, then the picture. Whoever makes a picture writes it and then looks whether the blob is still there, so a picture made during a delete doesn't stay either. An item deleted in one case has no picture there, whatever another case keeps.
- **The browser asks each time** (`no-cache` with an `ETag`), so a deleted picture isn't shown from its cache. The originals keep their year-long caching.
- **Decoding has the limits of a capture:** what got a pHash can be made small, nothing else is tried. Two are decoded at once, because the largest accepted take over a gigabyte each.
- **A video is shown by one of its keyframes,** the largest file, because all are saved alike and the first frame is often black. No program is started for a request, so a video without keyframes has no picture.
- **A long, narrow picture stays readable.** The screenshot of a whole page at 480 px high would be a strip a few pixels wide. It keeps 240 px across, and the screen shows the part it has room for.

## Alternatives considered
- **Make them at capture:** every capture would pay for pictures most of which are never looked at, and evidence captured before would need a pass of its own.
- **Store them as derived evidence:** see the context.
- **Send the originals and let the browser shrink them:** a page of a case would load hundreds of megabytes.
- **Take a frame from the video with ffmpeg:** the API starts no programs; that is the adapters' part, and `media_keyframes` does it.

## Consequences
- The first look at a large case takes longer than the next.
- `cache/` now holds case data as well as public data. Copying it by hand copies pictures of evidence.
- When the way they are made changes, `THUMBNAIL_VERSION` goes up and `cache/thumbnails` has to be emptied.
