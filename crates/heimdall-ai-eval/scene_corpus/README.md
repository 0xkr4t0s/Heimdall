# Satellite pairs with known answers

Eleven pairs of Sentinel-2 pictures to check `ai_scene_change` (GEO-031, card Q10a) with a real model:
five places where something happened, two where only the season changed, one pair two days apart, and
three under cloud. `tests/scene_change.rs` reads them; how to run it is in
[docs/08 §6.2](../../../docs/08-test-plan.md).

`manifest.jsonl` has one pair a line: `id`, `before` and `after` (`<place>_<day>`, a file in
`pictures/`), `latitude`, `verdicts` (the answers that are right), `where` (for a change: the part of
the picture it lies in, as left, top, right, bottom from 0 to 1) and `what`, for people. The model gets
neither `what` nor the file names.

The pictures contain modified Copernicus Sentinel data 2019 to 2023, which is free to use and share with
that credit. They are 320 × 320 pixels of 10 m, cut from the Level-2A files in the public bucket
`sentinel-cogs` (Element 84) and coloured as `geo_cdse` draws `true_color`: bands 4, 3 and 2, reflectance
times 2.5. They keep their dark tones, because lifting them is part of what is checked.
