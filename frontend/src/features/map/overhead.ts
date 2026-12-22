import type { Feature, FeatureCollection } from "geojson"

import type { JobOut, ResultOut } from "@/api/gen/types.gen"
import type { MapPicture } from "./style"

// The results of an overhead search (GEO-027, adapter `geo_embed`): pure helpers, unit-tested.

export const OVERHEAD_ADAPTER = "geo_embed"

export function isOverheadJob(job: JobOut): boolean {
  return job.runs.some((r) => r.adapter === OVERHEAD_ADAPTER)
}

export type OverheadLayer = {
  mode: "similar" | "change"
  year: number
  compare_year: number | null
  patch_latitude: number | null
  patch_longitude: number | null
  size_m: number
  resolution_m: number
  heat_sha256: string
  /** Longitude and latitude of the picture's corners, clockwise from the top left. */
  corners: MapPicture["corners"]
  /** Where the colour starts, and where it is darkest. */
  scale: [number, number]
  median: number
  best: number
  covered_pct: number
  places: number
  attribution: string
}

export type OverheadMatch = {
  rank: number
  latitude: number
  longitude: number
  score: number
  percentile: number
  area_km2: number
}

export type OverheadSearch = { layer: OverheadLayer; matches: OverheadMatch[] }

/** The newest run's heat layer and its places, best first; null while there is none. */
export function overheadSearch(results: ResultOut[]): OverheadSearch | null {
  const found = results.findLast((r) => r.kind === "OverheadLayer")
  if (!found) return null
  return {
    layer: found.payload as unknown as OverheadLayer,
    matches: results
      .filter((r) => r.kind === "OverheadMatch" && r.run_id === found.run_id)
      .map((r) => r.payload as unknown as OverheadMatch)
      .sort((a, b) => a.rank - b.rank),
  }
}

/** What was looked for, in a sentence. */
export function overheadTitle(layer: OverheadLayer): string {
  return layer.mode === "change"
    ? `What changed between ${layer.compare_year} and ${layer.year}`
    : `Places that look like the patch in ${layer.year}`
}

export function formatArea(km2: number): string {
  return km2 < 0.1
    ? `${Math.round(km2 * 1e6).toLocaleString("en")} m²`
    : `${km2.toLocaleString("en", { maximumFractionDigits: 1 })} km²`
}

export const matchKey = (m: OverheadMatch) => `match:${m.rank}`

export type OverheadColors = { match: string; patch: string; ring: string }

/** The matches and the patch as points, the best match drawn last so that it is on top. */
export function overheadOverlay(
  { layer, matches }: OverheadSearch,
  selected: string | null,
  colors: OverheadColors
): FeatureCollection {
  const point = (
    lon: number,
    lat: number,
    properties: Record<string, unknown>
  ): Feature => ({
    type: "Feature",
    geometry: { type: "Point", coordinates: [lon, lat] },
    properties: { strokeColor: colors.ring, ...properties },
  })
  const features = matches.toReversed().map((m) =>
    point(m.longitude, m.latitude, {
      key: matchKey(m),
      color: colors.match,
      radius: matchKey(m) === selected ? 9 : 5,
      strokeWidth: matchKey(m) === selected ? 3 : 1.5,
    })
  )
  if (layer.patch_longitude !== null && layer.patch_latitude !== null)
    features.unshift(
      point(layer.patch_longitude, layer.patch_latitude, {
        color: colors.patch,
        radius: 6,
      })
    )
  return { type: "FeatureCollection", features }
}
