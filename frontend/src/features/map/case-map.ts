// The case Map tab (GEO-003 part, MG.8a): pure helpers that turn graph entities and metadata results
// into things to put on the map. Unit-tested.
import type { Feature, FeatureCollection } from "geojson"

import type { EntityDetail, JobOut, ResultOut } from "@/api/gen/types.gen"

export const GEOLOCATION_SCHEMA = "HdGeolocation"
export const METADATA_ADAPTER = "media_metadata"

/** A location the operator confirmed in the geolocation workbench (an `HdGeolocation` entity). */
export type ConfirmedLocation = {
  entityId: string
  name: string
  latitude: number
  longitude: number
  accuracyM: number | null
  method: string | null
  investigationId: string | null
}

const first = (e: EntityDetail, prop: string): string | undefined =>
  e.properties[prop]?.[0]

function coordinate(value: string | undefined, limit: number): number | null {
  if (value === undefined || value.trim() === "") return null
  const n = Number(value)
  return Number.isFinite(n) && Math.abs(n) <= limit ? n : null
}

export function confirmedLocation(e: EntityDetail): ConfirmedLocation | null {
  if (e.schema !== GEOLOCATION_SCHEMA || e.merged_into) return null
  const latitude = coordinate(first(e, "latitude"), 90)
  const longitude = coordinate(first(e, "longitude"), 180)
  if (latitude === null || longitude === null) return null
  const accuracy = Number(first(e, "accuracyM"))
  return {
    entityId: e.id,
    name: e.caption || first(e, "name") || "Confirmed location",
    latitude,
    longitude,
    accuracyM: Number.isFinite(accuracy) && accuracy > 0 ? accuracy : null,
    method: first(e, "method") ?? null,
    investigationId: first(e, "investigation") ?? null,
  }
}

/** GPS coordinates read from a file's own metadata (MV-007). A claim by the file, not a finding. */
export type EvidenceGps = {
  sha256: string
  latitude: number
  longitude: number
  source: string | null
}

/** Finished metadata jobs of a case, newest first, at most `limit`. */
export function metadataJobIds(jobs: JobOut[], limit = 50): string[] {
  return jobs
    .filter((j) =>
      j.runs.some(
        (r) => r.adapter === METADATA_ADAPTER && r.status === "succeeded"
      )
    )
    .slice(0, limit)
    .map((j) => j.id)
}

/** The GPS positions in metadata results, one per file (the first seen wins: newest job first). */
export function evidenceGps(results: ResultOut[]): EvidenceGps[] {
  const seen = new Map<string, EvidenceGps>()
  for (const r of results) {
    if (r.kind !== "MediaMetadata") continue
    const sha256 = r.payload.media_sha256
    const gps = r.payload.gps as {
      latitude?: unknown
      longitude?: unknown
      source?: unknown
    } | null
    if (typeof sha256 !== "string" || !gps || seen.has(sha256)) continue
    const { latitude, longitude } = gps
    if (typeof latitude !== "number" || typeof longitude !== "number") continue
    if (Math.abs(latitude) > 90 || Math.abs(longitude) > 180) continue
    seen.set(sha256, {
      sha256,
      latitude,
      longitude,
      source: typeof gps.source === "string" ? gps.source : null,
    })
  }
  return [...seen.values()]
}

export type CaseMapColors = { confirmed: string; gps: string; ring: string }

/** Map key of a list entry, so a click on the map and a click in the list select the same thing. */
export const locationKey = (l: ConfirmedLocation) => `loc:${l.entityId}`
export const gpsKey = (g: EvidenceGps) => `gps:${g.sha256}`

export function caseOverlay(
  locations: ConfirmedLocation[],
  gps: EvidenceGps[],
  selected: string | null,
  colors: CaseMapColors
): FeatureCollection {
  const point = (
    key: string,
    lon: number,
    lat: number,
    look: Record<string, unknown>
  ): Feature => ({
    type: "Feature",
    geometry: { type: "Point", coordinates: [lon, lat] },
    properties: {
      key,
      ...look,
    },
  })
  return {
    type: "FeatureCollection",
    features: [
      ...gps.map((g) =>
        point(gpsKey(g), g.longitude, g.latitude, {
          color: colors.gps,
          radius: gpsKey(g) === selected ? 7 : 5,
          ...(gpsKey(g) === selected
            ? { strokeColor: colors.ring, strokeWidth: 3 }
            : {}),
        })
      ),
      ...locations.map((l) =>
        point(locationKey(l), l.longitude, l.latitude, {
          color: colors.confirmed,
          mark: "checked",
          selected: locationKey(l) === selected,
        })
      ),
    ],
  }
}

/** [west, south, east, north] around every point, or null when there are none. */
export function boundsOfPoints(
  points: { latitude: number; longitude: number }[]
): [number, number, number, number] | null {
  if (!points.length) return null
  return [
    Math.min(...points.map((p) => p.longitude)),
    Math.min(...points.map((p) => p.latitude)),
    Math.max(...points.map((p) => p.longitude)),
    Math.max(...points.map((p) => p.latitude)),
  ]
}
