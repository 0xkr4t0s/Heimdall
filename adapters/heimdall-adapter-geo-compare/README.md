# heimdall-adapter-geo-compare

The adapter `geo_compare` (card W1.9, GEO-005): two satellite pictures of one place, saved as one
before and after comparison in evidence. The swipe view's **Save comparison** starts it. What it does
for the operator is in `docs/13-geolocation.md` §6.9. It is local, and there is no Python reference.

| File | What it holds |
|------|---------------|
| `src/lib.rs` | The input, the checks, the evidence and the result |
| `src/sheet.rs` | The saved picture: both side by side under their dates |
| `src/caption.rs` | A 5 × 7 letter font for the dates, so no font file is needed |

## Not obvious

- **The facts come from evidence, not from the input.** Date, scene and area are read from the
  `transform` that `geo_cdse` or `geo_satellite_history` recorded, so a comparison can't claim another
  date than its pictures have. The earlier picture is always "before".
- `PICTURE_OP` must be `geo_cdse`'s `RENDER_OP`. Adapter crates can't use each other, so a test in
  `heimdall-adapters` checks it.
- Two pictures show the same area when their boxes agree to half a pixel of the coarser one.

```sh
cargo test -p heimdall-adapter-geo-compare
```
