import { layers, namedFlavor, type Flavor } from "@protomaps/basemaps"
import type {
  LayerSpecification,
  LineLayerSpecification,
  SourceSpecification,
  StyleSpecification,
} from "maplibre-gl"

import type { MapConfig } from "@/api/gen/types.gen"
import { AREA_PROTOCOL } from "./area-protocol"
import { HATCH_PREFIX, MARK_PREFIX, MOVER_PREFIX, NAME_SEP } from "./marks"

// The MapLibre style for Heimdall's map (docs/13-geolocation.md §8). Everything it references comes
// from the API: the PMTiles basemap, label glyphs, sprites and cached imagery tiles. The UI makes no
// third-party request (docs/12-ui-design.md §10). Colours come from the theme tokens, so the map
// follows light and dark like the graph does.

export const BASEMAP_SOURCE = "protomaps"
export const OVERLAY_SOURCE = "overlay"
export const PICTURE_SOURCE = "picture"
/** Overlay layers, bottom to top; a click asks these what it hit. */
export const OVERLAY_LAYERS = [
  "overlay-areas",
  "overlay-lines",
  "overlay-lines-dashed",
  "overlay-points",
  "overlay-movers",
  "overlay-marks",
]

/**
 * A picture source that is asked for whole areas is drawn from two zoom ranges: the far one, fetched
 * for the whole world, and the near one, fetched by area with decoys (docs/13-geolocation.md §8.2).
 */
const FAR_MAX_ZOOM = 4
const NEAR_MIN_ZOOM = 7

/** A picture laid on the map, such as a heat layer. */
export type MapPicture = {
  /** Its address in the API. */
  url: string
  /** Longitude and latitude of its top left, top right, bottom right and bottom left. */
  corners: [
    [number, number],
    [number, number],
    [number, number],
    [number, number],
  ]
}

/** Theme colours the map uses, already resolved to rgb(). */
export type MapTokens = {
  dark: boolean
  canvas: string
  foreground: string
  mutedForeground: string
  border: string
  muted: string
  accent: string
  selection: string
}

/** Protomaps' own light or dark flavour, with the surfaces and labels taken from the theme. */
export function basemapFlavor(tokens: MapTokens): Flavor {
  const base = namedFlavor(tokens.dark ? "dark" : "light")
  return {
    ...base,
    background: tokens.canvas,
    earth: tokens.canvas,
    boundaries: tokens.border,
    city_label: tokens.foreground,
    city_label_halo: tokens.canvas,
    subplace_label: tokens.mutedForeground,
    subplace_label_halo: tokens.canvas,
    state_label: tokens.mutedForeground,
    state_label_halo: tokens.canvas,
    country_label: tokens.mutedForeground,
    roads_label_minor_halo: tokens.canvas,
    roads_label_major_halo: tokens.canvas,
    address_label_halo: tokens.canvas,
  }
}

function absolute(origin: string, path: string): string {
  return path.startsWith("http") ? path : `${origin}${path}`
}

/** Whether there is a street map: one that streams, or a downloaded one. */
export function hasStreets(config: MapConfig): boolean {
  return Boolean(config.stream || config.basemap)
}

/** The imagery a map without a layer switch shows: none, unless there is nothing else to show. */
export function fallbackImagery(config: MapConfig): string | null {
  return hasStreets(config) ? null : (config.imagery[0]?.name ?? null)
}

/** The layers a map can switch between. */
export function layerOptions(
  config: MapConfig
): { value: string; label: string }[] {
  return [
    ...(hasStreets(config) ? [{ value: "basemap", label: "Map" }] : []),
    ...config.imagery.map((s) => ({ value: s.name, label: s.title })),
  ]
}

export type StyleOptions = {
  /** Name of the imagery source to show under the labels, or null for the vector basemap only. */
  imagery: string | null
  /** The page's origin, e.g. "https://heimdall.tailnet.ts.net": MapLibre wants absolute URLs. */
  origin: string
  /** A picture over the basemap and imagery, under the labels and the overlay. */
  picture?: MapPicture | null
}

export function buildStyle(
  config: MapConfig,
  tokens: MapTokens,
  { imagery, origin, picture }: StyleOptions
): StyleSpecification {
  const sources: Record<string, SourceSpecification> = {}
  let style: LayerSpecification[] = [
    {
      id: "background",
      type: "background",
      paint: { "background-color": tokens.canvas },
    },
  ]
  // Pictures sit above the basemap's fills and lines and below its labels.
  const addPicture = (layer: LayerSpecification) => {
    const firstLabel = style.findIndex((l) => l.type === "symbol")
    if (firstLabel < 0) style = [...style, layer]
    else
      style = [...style.slice(0, firstLabel), layer, ...style.slice(firstLabel)]
  }
  const bm = config.basemap
  const flavorName = tokens.dark ? "dark" : "light"
  const stream = config.stream
  if (stream || bm) {
    sources[BASEMAP_SOURCE] = {
      type: "vector",
      ...(stream
        ? {
            tiles: [`${AREA_PROTOCOL}://${absolute(origin, stream.tiles)}`],
            maxzoom: stream.max_zoom,
          }
        : bm
          ? { url: `pmtiles://${absolute(origin, bm.url)}` }
          : {}),
      attribution: config.attribution,
    }
    style = layers(BASEMAP_SOURCE, basemapFlavor(tokens), { lang: "en" })
    if (!bm?.glyphs) style = style.filter((l) => l.type !== "symbol") // no fonts: no labels
  }
  const raster = config.imagery.find((s) => s.name === imagery)
  if (raster) {
    const id = `imagery-${raster.name}`
    const add = (
      id: string,
      tiles: string,
      minzoom: number,
      maxzoom: number
    ) => {
      sources[id] = {
        type: "raster",
        tiles: [tiles],
        tileSize: 256,
        minzoom,
        maxzoom,
        attribution: raster.attribution || raster.title,
      }
      addPicture({
        id,
        type: "raster",
        source: id,
        paint: { "raster-fade-duration": 0 },
      })
    }
    const tiles = absolute(origin, raster.tiles)
    const { min_zoom: min, max_zoom: max } = raster
    if (!raster.covered) add(id, tiles, min, max)
    else {
      // The zooms in between would show the provider where a zoom-in is heading, or take the whole
      // world at that zoom: they are drawn from the far picture, which also fills in for near tiles
      // that are on their way.
      const waits = `${AREA_PROTOCOL}://${tiles}`
      if (min <= FAR_MAX_ZOOM)
        add(`${id}-far`, waits, min, Math.min(max, FAR_MAX_ZOOM))
      if (max >= NEAR_MIN_ZOOM)
        add(id, waits, Math.max(min, NEAR_MIN_ZOOM), max)
    }
  }
  if (picture) {
    sources[PICTURE_SOURCE] = {
      type: "image",
      url: absolute(origin, picture.url),
      coordinates: picture.corners,
    }
    addPicture({
      id: PICTURE_SOURCE,
      type: "raster",
      source: PICTURE_SOURCE,
      paint: { "raster-fade-duration": 0 },
    })
  }
  const linePaint: LineLayerSpecification["paint"] = {
    "line-color": ["coalesce", ["get", "color"], tokens.accent],
    "line-width": ["coalesce", ["get", "lineWidth"], 1.5],
    "line-opacity": ["coalesce", ["get", "lineOpacity"], 1],
  }
  sources[OVERLAY_SOURCE] = {
    type: "geojson",
    data: { type: "FeatureCollection", features: [] },
  }
  // Areas under lines under points under marks. A feature's own properties style it (`color`,
  // `fillOpacity`, `lineOpacity`, `radius`, `strokeColor`, `strokeWidth`). `mark` draws a point as a state mark,
  // `dashed` an outline that isn't checked and `hatch` an area that is ruled out (marks.ts). `mover`
  // draws something that moves, turned to its `heading`, with its `label` where the map has fonts.
  style.push(
    {
      id: "overlay-areas",
      type: "fill",
      source: OVERLAY_SOURCE,
      filter: [
        "match",
        ["geometry-type"],
        ["Polygon", "MultiPolygon"],
        true,
        false,
      ],
      paint: {
        "fill-color": ["coalesce", ["get", "color"], tokens.selection],
        "fill-opacity": ["coalesce", ["get", "fillOpacity"], 0.25],
      },
    },
    {
      id: "overlay-hatch",
      type: "fill",
      source: OVERLAY_SOURCE,
      filter: ["==", ["get", "hatch"], true],
      paint: {
        "fill-pattern": ["image", ["concat", HATCH_PREFIX, ["get", "color"]]],
        "fill-opacity": 0.45,
      },
    },
    {
      id: "overlay-lines",
      type: "line",
      source: OVERLAY_SOURCE,
      filter: [
        "all",
        ["!=", ["geometry-type"], "Point"],
        ["!=", ["get", "dashed"], true],
      ],
      paint: linePaint,
    },
    {
      id: "overlay-lines-dashed",
      type: "line",
      source: OVERLAY_SOURCE,
      filter: [
        "all",
        ["!=", ["geometry-type"], "Point"],
        ["==", ["get", "dashed"], true],
      ],
      paint: { ...linePaint, "line-dasharray": [3, 2] },
    },
    {
      id: "overlay-points",
      type: "circle",
      source: OVERLAY_SOURCE,
      filter: [
        "all",
        ["==", ["geometry-type"], "Point"],
        ["!", ["has", "mark"]],
        ["!", ["has", "mover"]],
      ],
      paint: {
        "circle-radius": ["coalesce", ["get", "radius"], 6],
        "circle-color": ["coalesce", ["get", "color"], tokens.accent],
        "circle-stroke-color": [
          "coalesce",
          ["get", "strokeColor"],
          tokens.canvas,
        ],
        "circle-stroke-width": ["coalesce", ["get", "strokeWidth"], 2],
      },
    },
    {
      id: "overlay-movers",
      type: "symbol",
      source: OVERLAY_SOURCE,
      filter: ["has", "mover"],
      layout: {
        "icon-image": [
          "image",
          [
            "concat",
            MOVER_PREFIX,
            ["get", "mover"],
            NAME_SEP,
            ["get", "color"],
            NAME_SEP,
            tokens.canvas,
          ],
        ],
        "icon-rotate": ["coalesce", ["get", "heading"], 0],
        "icon-rotation-alignment": "map",
        "icon-allow-overlap": true,
        "icon-ignore-placement": true,
        "symbol-z-order": "source",
        ...(bm?.glyphs
          ? {
              "text-field": ["coalesce", ["get", "label"], ""],
              "text-font": ["Noto Sans Medium"],
              "text-size": 12,
              "text-anchor": "left",
              "text-offset": [1.1, 0],
              "text-optional": true,
            }
          : {}),
      },
      paint: {
        "text-color": tokens.foreground,
        "text-halo-color": tokens.canvas,
        "text-halo-width": 1.5,
      },
    },
    {
      id: "overlay-marks",
      type: "symbol",
      source: OVERLAY_SOURCE,
      filter: ["has", "mark"],
      layout: {
        "icon-image": [
          "image",
          [
            "concat",
            MARK_PREFIX,
            ["get", "mark"],
            NAME_SEP,
            ["to-string", ["coalesce", ["get", "selected"], false]],
            NAME_SEP,
            ["get", "color"],
            NAME_SEP,
            tokens.canvas,
          ],
        ],
        "icon-allow-overlap": true,
        "icon-ignore-placement": true,
        // Drawn in the order they come, so the caller decides what is on top.
        "symbol-z-order": "source",
      },
    }
  )
  const spec: StyleSpecification = { version: 8, sources, layers: style }
  if (bm?.glyphs) spec.glyphs = absolute(origin, bm.glyphs)
  if (bm?.sprite && bm.sprites.includes(flavorName))
    spec.sprite = absolute(origin, `${bm.sprite}${flavorName}`)
  return spec
}

/** Where the map opens: the fetched detail area, else the archive's centre, else the whole world. */
export function initialView(config: MapConfig): {
  center: [number, number]
  zoom: number
} {
  const bm = config.basemap
  if (bm?.detail_bbox) {
    const [w, s, e, n] = bm.detail_bbox
    return {
      center: [(w + e) / 2, (s + n) / 2],
      zoom: Math.min(bm.max_zoom, 10),
    }
  }
  if (bm) return { center: [bm.center[0], bm.center[1]], zoom: bm.center[2] }
  return { center: [0, 20], zoom: 1.5 }
}
