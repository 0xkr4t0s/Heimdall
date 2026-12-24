# 0076 — The map is streamed by area, with fixed decoys

- **Status:** Accepted (the owner asked on 2026-12-24 for a map that streams instead of a download, with larger areas and extra requests nearby so that the provider can't tell which place is meant)
- **Date:** 2026-12-24
- **Related requirements:** GEO-003, NFR-009

## Context
The street map was a local extract that the operator had to cut with a command, area by area, because loading tiles as they are looked at tells whoever serves them where the operator is looking. A new installation showed an empty map page. Satellite pictures already loaded as they were looked at, one tile at a time, from a source the operator had to configure.

## Decision
- **The map streams by default.** The default worker installs the world to zoom 6 by itself, and further in the map loads as it is looked at, through the server and the map's egress route, never from the browser. What was loaded is kept. **Settings, Maps** turns it off; then only what was downloaded is shown.
- **Nothing is asked for alone.** The world is cut into fixed blocks. For a street tile at zoom 11 to 15 the whole zoom-10 block is fetched (24 km wide at Berlin, 39 km at the equator); at zoom 7 to 10 a whole zoom-7 square (190 km at Berlin).
- **Three decoys, fixed for a region.** With a block come the same block moved by three distances in whole zoom-7 squares, at every zoom. They are drawn once: four points at random within 6 by 6 squares, one of them, at random, the place. Everything within 8 squares of a place already looked at uses its distances. So a whole view, and everything done with it, happens four times over, and each of the four could have been the one.
- **The four points are on the same kind of land where that can be had:** populated, thinly populated or sea, by how much the installed world map holds there. It has to be the same kind: decoys in towns would give a lonely place away.
- **Every block is a story of its own.** Its decoys are fetched whole and dropped, whatever is on disk. If any part fails, wanted or not, the worker tries it again; if it still fails, nothing is kept and the next try asks for everything. A fetch that has begun finishes.
- **Zooms under 7 are never asked for by area.** Streets have them installed. Satellite takes the whole world to zoom 4, and the map draws zoom 5 and 6 from that.
- **Streets come from the Protomaps planet build**, by range requests on one file, as `fetch-basemap` reads it. `HEIMDALL_MAP__STREAM_URL` points it at a copy of your own.
- **Satellite is EOX's Sentinel-2 cloudless mosaic**, one switch on the map. It is served tile by tile, so a block there is 8 by 8 tiles (at zoom 7 to 9 a zoom-7 square, which has fewer): with the decoys, 256 requests. A source the operator configures gets the same treatment with `cover: true`; without it, it is asked for single tiles as before.
- **`satellite` isn't the default source of `geo_tiles`.** The adapter can name it; what runs without a name keeps using what the operator configured.

## Alternatives considered
- **Decoys drawn at random for each request:** looking at a place twice gives two sets with one place in common. Repeats take the protection away.
- **A large area centred on the place:** its middle is the place.
- **Decoys mirrored inside a fixed square**, so that each of the four has the other three (the first version of this change): exact for one block, but a view that reaches over the square's edge looks different at each of the four, and at zoom 7 to 10 there were none. Zooming in from 7 to 14 gave the place away nearly every time.
- **The same distances for the whole world:** no edges anywhere, but one decoy in the sea or one place known from elsewhere would tell which is real everywhere, also for what was looked at before.
- **Keeping the decoys for later:** looking there afterwards would ask for nothing, and a fetch that is left out says as much as one that isn't.
- **Tiles from OpenStreetMap's own servers:** they are meant for single views, not for blocks, and there is no file to read ranges from.
- **Download only:** nothing is revealed, but the operator has to know the area beforehand, which is what a geolocation starts without. It stays as the choice in Settings.

## Consequences
- The provider still learns the rough region (four points within some 1,000 km at Berlin), the zoom and the time.
- Which of the four is likely stays a matter of judgement: empty land is a less likely target than a city, and on an island the decoys may be in the sea. The longer a region is explored, the more there is to judge by.
- Two regions that were looked at apart and then joined by panning have different distances, and at the seam only the real view fits together.
- `decoys.json` in the map directory says which places are real. Without it a place would get other decoys, so when it can't be read nothing is fetched.
- About four times the data: usually 5 to 50 MB for a city at street level, once. Streets take up to 5 GB on disk, the oldest go first.
- A tile that isn't there yet answers 202, and the browser asks again; an area takes seconds, longer than a request should hang.
- The daily builds are kept for about a week, so the worker looks for the newest one. The areas already kept come from older builds until `street_refresh_days`.
