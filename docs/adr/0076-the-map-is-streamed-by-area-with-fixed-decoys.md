# 0076 — The map is streamed by area, with fixed decoys

- **Status:** Accepted (the owner asked on 2026-12-24 for a map that streams instead of a download, with larger areas and extra requests nearby so that the provider can't tell which place is meant)
- **Date:** 2026-12-24
- **Related requirements:** GEO-003, NFR-009

## Context
The street map was a local extract that the operator had to cut with a command, area by area, because loading tiles as they are looked at tells whoever serves them where the operator is looking. A new installation showed an empty map page. Satellite pictures already loaded as they were looked at, one tile at a time, from a source the operator had to configure.

## Decision
- **The map streams by default.** The default worker installs the world to zoom 6 by itself, and further in the map loads as it is looked at, through the server and the map's egress route, never from the browser. What was loaded is kept. **Settings, Maps** turns it off; then only what was downloaded is shown.
- **Nothing is asked for alone.** The world is cut into fixed blocks. For a street tile below zoom 10 the whole zoom-10 block is fetched (24 km wide at Berlin, 39 km at the equator); at zoom 7 to 10 a whole zoom-7 square (190 km at Berlin).
- **Decoys are fixed, not random.** A block always comes with the same three others, half a zoom-7 square away to the side, below and both. Any of the four leads to the same requests, in random order, and a fetch that has begun always finishes.
- **Streets come from the Protomaps planet build**, by range requests on one file, as `fetch-basemap` reads it. `HEIMDALL_MAP__STREAM_URL` points it at a copy of your own.
- **Satellite is EOX's Sentinel-2 cloudless mosaic**, one switch on the map. It is served tile by tile, so a block there is 8 by 8 tiles: with the decoys, 256 requests. A source the operator configures gets the same treatment with `cover: true`; without it, it is asked for single tiles as before.
- **`satellite` isn't the default source of `geo_tiles`.** The adapter can name it; what runs without a name keeps using what the operator configured.

## Alternatives considered
- **Decoys drawn at random for each request:** looking at a place twice gives two sets with one place in common. Repeats take the protection away.
- **A large area centred on the place:** its middle is the place.
- **Tiles from OpenStreetMap's own servers:** they are meant for single views, not for blocks, and there is no file to read ranges from.
- **Download only:** nothing is revealed, but the operator has to know the area beforehand, which is what a geolocation starts without. It stays as the choice in Settings.

## Consequences
- The provider still learns the region (a zoom-7 square) and that something in one of four blocks was looked at. A block in the sea or in empty land is a less likely candidate than a city. Following a place across the edge of a zoom-7 square changes the decoys there, which narrows it down.
- About four times the data: usually 5 to 50 MB for a city at street level, once. Streets take up to 5 GB on disk, the oldest go first.
- A tile that isn't there yet answers 202, and the browser asks again; an area takes seconds, longer than a request should hang.
- The daily builds are kept for about a week, so the worker looks for the newest one. The areas already kept come from older builds until `street_refresh_days`.
