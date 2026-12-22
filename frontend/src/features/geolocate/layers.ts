// What the tools found, as map layers (docs/13-geolocation.md §8, §11): the space the clues leave,
// OpenStreetMap hits, the sun, and street-level views. Read from the trail's tool results; a result
// the trail had to cut is read whole from its job. Pure helpers, unit-tested.
import type { Feature, Geometry } from "geojson"

import type { ResultOut, StepView } from "@/api/gen/types.gen"
import type { LngLat, OverlayColors } from "./model"

export const LAYERS = ["space", "hits", "sun", "street"] as const
export type LayerId = (typeof LAYERS)[number]

export const LAYER_NAME: Record<LayerId, string> = {
  space: "Where it can be",
  hits: "OpenStreetMap hits",
  sun: "Sun",
  street: "Street-level views",
}

const TOOL_LAYER: Record<string, Exclude<LayerId, "space">> = {
  geo_overpass: "hits",
  geo_overture: "hits",
  geo_suncalc: "sun",
  geo_streetview: "street",
  geo_streetlevel: "street",
}

/** Hits drawn at most, newest searches first: a map of more dots than this says nothing. */
export const MAX_HITS = 3_000

type Rec = Record<string, unknown>
const isRec = (v: unknown): v is Rec =>
  typeof v === "object" && v !== null && !Array.isArray(v)
const text = (v: unknown): string => (typeof v === "string" ? v : "")
const isNumber = (v: unknown): v is number =>
  typeof v === "number" && Number.isFinite(v)

export type LayerSource = {
  layer: Exclude<LayerId, "space">
  tool: string
  callId: string
  jobId: string | null
  /** The trail holds only part of the results; the job has them all. */
  cut: boolean
  payloads: Rec[]
}

/** The finished tool calls whose results belong on the map, newest first. */
export function layerSources(steps: StepView[]): LayerSource[] {
  const out: LayerSource[] = []
  for (let i = steps.length - 1; i >= 0; i--) {
    const { kind, payload: p, job_id } = steps[i]
    if (kind !== "tool_result" || p.status !== "succeeded") continue
    const layer = TOOL_LAYER[text(p.tool)]
    // The agent's second step for a call hands its hits to the solver and has no results of its own.
    if (!layer || !Array.isArray(p.results) || "solver" in p) continue
    const results = p.results.filter(isRec)
    const total = isNumber(p.results_total) ? p.results_total : results.length
    if (total === 0) continue
    const payloads = results.map((r) => r.payload).filter(isRec)
    out.push({
      layer,
      tool: text(p.tool),
      callId: text(p.call_id),
      jobId: text(p.job_id) || job_id,
      cut: payloads.length < total,
      payloads,
    })
  }
  return out
}

/** The source with its job's whole results in place of the trail's extract. */
export function withResults(
  source: LayerSource,
  results: ResultOut[] | undefined
): LayerSource {
  return results
    ? { ...source, cut: false, payloads: results.map((r) => r.payload) }
    : source
}

const inRange = (lon: unknown, lat: unknown): LngLat | null =>
  isNumber(lon) && isNumber(lat) && Math.abs(lat) <= 90 && Math.abs(lon) <= 180
    ? [lon, lat]
    : null

const feature = (geometry: Geometry, properties: Rec): Feature => ({
  type: "Feature",
  geometry,
  properties,
})

/** What an OpenStreetMap object is, in the words of its own tags. */
export function hitName(tags: unknown): string {
  const t = isRec(tags) ? tags : {}
  const name = text(t.name) || text(t["name:en"]) || text(t.ref)
  const main = [
    "man_made",
    "amenity",
    "highway",
    "railway",
    "power",
    "building",
    "tourism",
    "historic",
    "natural",
    "waterway",
    "shop",
    "leisure",
    "landuse",
  ].find((k) => text(t[k]))
  const what = main
    ? text(t[main]) === "yes"
      ? main.replaceAll("_", " ")
      : text(t[main]).replaceAll("_", " ")
    : ""
  return [name, what].filter(Boolean).join(", ") || "Unnamed object"
}

/** A hit's title and where it comes from; a country-wide search (geo_overture) has no tags to show. */
function hitText(tool: string, p: Rec): { title: string; detail: string } {
  if (tool !== "geo_overture") {
    const object = `OpenStreetMap ${text(p.osm_type)} ${String(p.osm_id ?? "")}`
    return { title: hitName(p.tags), detail: object.trim() }
  }
  const kind = text(p.feature).split(": ").at(-1)?.replaceAll("_", " ")
  const length = isNumber(p.length_m) ? `${Math.round(p.length_m)} m, ` : ""
  return {
    title: [text(p.name), kind].filter(Boolean).join(", ") || "Unnamed object",
    detail: `${length}Overture Maps`,
  }
}

function hitFeatures(source: LayerSource, colors: OverlayColors): Feature[] {
  return source.payloads.flatMap((p) => {
    const at = inRange(p.lon, p.lat)
    if (!at) return []
    return [
      feature(
        { type: "Point", coordinates: at },
        {
          kind: "tool",
          layer: "hits",
          color: colors.hits,
          radius: 4,
          strokeWidth: 1,
          ...hitText(source.tool, p),
          url: text(p.url),
        }
      ),
    ]
  })
}

const SUN_NAME: Record<string, string> = {
  sun_observer: "Where the sun was worked out for",
  sun_azimuth: "Direction of the sun",
  sun_latitude_band: "Latitudes the sun's height allows",
  sun_circle: "Where the sun stood this high",
  sun_circle_inner: "Where the sun stood this high (inner edge)",
  sun_circle_outer: "Where the sun stood this high (outer edge)",
  subsolar_point: "Where the sun was overhead",
}

function sunFeatures(source: LayerSource, colors: OverlayColors): Feature[] {
  return source.payloads.flatMap((p) => {
    const features = isRec(p.geojson) ? p.geojson.features : null
    if (!Array.isArray(features)) return []
    return features.filter(isRec).flatMap((f) => {
      const geometry = f.geometry as Geometry | undefined
      if (!geometry?.type) return []
      const layer = isRec(f.properties) ? text(f.properties.layer) : ""
      return [
        feature(geometry, {
          kind: "tool",
          layer: "sun",
          color: colors.sun,
          fillOpacity: 0.08,
          lineWidth: layer === "sun_azimuth" ? 3 : 1.5,
          radius: 5,
          title: SUN_NAME[layer] ?? "Sun",
          detail: "",
          url: "",
        }),
      ]
    })
  })
}

/** A short line from the camera the way it looked. */
function sightLine([lon, lat]: LngLat, headingDeg: number, metres = 60) {
  const h = (headingDeg * Math.PI) / 180
  const perDegree = 111_320
  const dLat = (metres * Math.cos(h)) / perDegree
  const dLon =
    (metres * Math.sin(h)) /
    (perDegree * Math.max(0.01, Math.cos((lat * Math.PI) / 180)))
  return [
    [lon, lat],
    [lon + dLon, lat + dLat],
  ]
}

/** Where a street-level view was taken from, when it says so. */
function cameraOf(tool: string, p: Rec): { camera: Rec; at: LngLat } | null {
  // Street View gives the camera it reached under `actual`; a street-level photo is its own camera.
  const camera = tool === "geo_streetview" ? p.actual : p
  if (!isRec(camera) || p.found === false) return null
  const at = inRange(camera.lon, camera.lat)
  return at && { camera, at }
}

/** The position of each street-level picture the trail holds, by its evidence hash. */
export function viewPositions(steps: StepView[]): Map<string, LngLat> {
  const out = new Map<string, LngLat>()
  for (const source of layerSources(steps)) {
    if (source.layer !== "street") continue
    for (const p of source.payloads) {
      const sha256 = text(p.evidence_sha256)
      const taken = cameraOf(source.tool, p)
      if (sha256 && taken && !out.has(sha256)) out.set(sha256, taken.at)
    }
  }
  return out
}

function streetFeatures(source: LayerSource, colors: OverlayColors): Feature[] {
  return source.payloads.flatMap((p) => {
    const viewer = source.tool === "geo_streetview"
    const from = cameraOf(source.tool, p)
    if (!from) return []
    const { camera, at } = from
    const heading = viewer ? camera.heading : camera.compass_angle
    const taken = text(viewer ? p.capture_date : p.captured_at)
    const props = {
      kind: "tool",
      layer: "street",
      color: colors.street,
      title: viewer ? "Street View" : "Street-level photo",
      detail: taken ? `Taken ${taken.slice(0, 10)}` : "",
      url: text(p.url),
      sha256: text(p.evidence_sha256),
    }
    return [
      ...(isNumber(heading)
        ? [
            feature(
              { type: "LineString", coordinates: sightLine(at, heading) },
              { ...props, lineWidth: 2.5 }
            ),
          ]
        : []),
      feature(
        { type: "Point", coordinates: at },
        { ...props, radius: 5.5, strokeWidth: 1.5 }
      ),
    ]
  })
}

const DRAW = { hits: hitFeatures, sun: sunFeatures, street: streetFeatures }

/** Everything the switched-on layers put under the candidates, the space first. */
export function layerFeatures(
  sources: LayerSource[],
  space: unknown,
  on: ReadonlySet<LayerId>,
  colors: OverlayColors
): Feature[] {
  const out: Feature[] = []
  if (on.has("space") && isRec(space) && space.type === "MultiPolygon")
    out.push(
      feature(space as unknown as Geometry, {
        kind: "space",
        color: colors.space,
        fillOpacity: 0.1,
        lineWidth: 1,
      })
    )
  for (const layer of ["sun", "hits", "street"] as const) {
    if (!on.has(layer)) continue
    const drawn = sources
      .filter((s) => s.layer === layer)
      .flatMap((s) => DRAW[layer](s, colors))
    out.push(...(layer === "hits" ? drawn.slice(0, MAX_HITS) : drawn))
  }
  return out
}

export type Picked = {
  title: string
  detail: string
  url: string
  sha256: string
}

/** The tool result under a click, if there is one. */
export function pickedFrom(features: Rec[]): Picked | null {
  const hit = features.find((f) => f.kind === "tool")
  return hit
    ? {
        title: text(hit.title),
        detail: text(hit.detail),
        url: /^https:\/\//.test(text(hit.url)) ? text(hit.url) : "",
        sha256: text(hit.sha256),
      }
    : null
}
