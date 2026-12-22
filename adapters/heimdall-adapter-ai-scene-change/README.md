# heimdall-adapter-ai-scene-change

The adapter `ai_scene_change` (card Q10a, GEO-031, AI-002): two satellite pictures of one place from
different days, and what changed between them, asked of the case's vision model (`ctx.llm`, prompt
`scene_change`). What it does for the operator is in `docs/13-geolocation.md` §6.10. There is no Python
reference.

| File | What it holds |
|------|---------------|
| `src/lib.rs` | The input, the result, the prompt's values, `compare` and the run |
| `src/picture.rs` | A picture of the case with what its capture recorded, and which two can be compared |
| `src/shown.rs` | The pictures as the model sees them, and from its pixels back to the map |
| `src/reply.rs` | The model's answer and the checks it has to pass |

## Not obvious

- **An answer that falls apart becomes `cant_tell`, never `no_visible_change`.** A change the checks
  refuse, a change the model isn't sure of, or an all-clear with most of the place hidden isn't an
  all-clear. `verdict_note` says when and why the verdict isn't the model's own.
- **Both pictures get one size and one tone curve.** Sentinel-2 in natural colour is dark (a forest is
  about 19 of 255), and a cloudy picture beside it must not keep it dark, so the curve follows the
  darker one. The evidence isn't touched; `gamma` says what was done.
- **The model isn't told the place**, only the latitude to the degree, for the season. A model that knows
  it looks at a famous site describes the news.
- `picture.rs` repeats some of `geo_compare`: adapter crates can't use each other. A test in
  `heimdall-adapters` checks that `PICTURE_OP` is `geo_cdse`'s `RENDER_OP`.
- `compare` is the whole question, apart from the run around it, so that `heimdall-ai-eval`'s
  `tests/scene_change.rs` asks a model exactly what a job asks.

```sh
cargo test -p heimdall-adapter-ai-scene-change
```

The check with a real model is in `docs/08-test-plan.md` §6.2.
