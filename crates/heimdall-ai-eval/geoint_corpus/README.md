# Smoke corpus of the geolocation evaluation

Two openly licensed photos, to run `heimdall geoint-eval` end to end in CI with a scripted model and
no network. Two photos measure nothing: the real corpus is private and lives outside this repository
(docs/13 §10). Never add a photo from it here.

| Photo | What | Source and licence |
| --- | --- | --- |
| `p001.jpg` | Tower of Buddhist Incense, Summer Palace, Beijing | [danielbuechele on Flickr](https://www.flickr.com/photos/danielbuechele/6061409035/), CC BY 2.0, as shipped with scikit-learn (`china.jpg`), unchanged |
| `p002.jpg` | Falcon 9 with DSCOVR on SLC-40, Cape Canaveral | [SpaceX on Flickr](https://www.flickr.com/photos/spacexphotos/16511594820/), public domain, as shipped with scikit-image (`rocket.jpg`), unchanged |

`fixtures/` holds the calls the scripted model in `tests/geoint_eval.rs` makes. Its place names are
[OpenStreetMap](https://www.openstreetmap.org/copyright) data, © OpenStreetMap contributors. Record
them again with the ignored test `record_the_smoke_corpus` after changing the script. The corpus
format is in [docs/13 §10](../../../docs/13-geolocation.md).
