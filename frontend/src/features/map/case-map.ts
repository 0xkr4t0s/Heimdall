// The case Map tab (GEO-003 part, MG.8a): pure helpers that turn graph entities and metadata results
// into things to put on the map. Unit-tested.
import type { Feature, FeatureCollection } from "geojson"

import type {
  EntityDetail,
  InvestigationView,
  JobOut,
  MediaTimeline,
  ResultOut,
} from "@/api/gen/types.gen"
import { canBeFrom, daySpan, type Span, type TimeWindow } from "./time-window"

export const GEOLOCATION_SCHEMA = "HdGeolocation"
/** Other entities that can have coordinates of their own. */
export const PLACE_SCHEMATA = ["Address", "RealEstate"]
export const METADATA_ADAPTER = "media_metadata"
export const CONFLICT_ADAPTER = "geo_gdelt"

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

/** An entity of the graph that says where it is, such as an address (GEO-003). */
export type GraphPlace = {
  entityId: string
  name: string
  schema: string
  latitude: number
  longitude: number
}

export function graphPlace(e: EntityDetail): GraphPlace | null {
  if (!PLACE_SCHEMATA.includes(e.schema) || e.merged_into) return null
  const latitude = coordinate(first(e, "latitude"), 90)
  const longitude = coordinate(first(e, "longitude"), 180)
  if (latitude === null || longitude === null) return null
  return {
    entityId: e.id,
    name: e.caption || e.schema,
    schema: e.schema,
    latitude,
    longitude,
  }
}

/** GPS coordinates read from a file's own metadata (MV-007). A claim by the file, not a finding. */
export type EvidenceGps = {
  sha256: string
  latitude: number
  longitude: number
  source: string | null
}

/** Jobs of a case in which one tool finished, newest first, at most `limit`. */
function finishedJobIds(
  jobs: JobOut[],
  adapter: string,
  limit: number
): string[] {
  return jobs
    .filter((j) =>
      j.runs.some((r) => r.adapter === adapter && r.status === "succeeded")
    )
    .slice(0, limit)
    .map((j) => j.id)
}

export const metadataJobIds = (jobs: JobOut[], limit = 50) =>
  finishedJobIds(jobs, METADATA_ADAPTER, limit)

export const conflictJobIds = (jobs: JobOut[], limit = 20) =>
  finishedJobIds(jobs, CONFLICT_ADAPTER, limit)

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

/** A news report of a conflict event (GEO-006), as `geo_gdelt` lists it. Software read it; nobody checked it. */
export type ConflictReport = {
  event_id: string
  date: string
  event_type: string
  actors: string[]
  lat: number
  lon: number
  place: string
  precision: "place" | "region" | "country"
  url: string | null
  mentions: number
}

/** Reports at one point: the source gives every event in a town the same coordinates. */
export type ConflictPlace = {
  latitude: number
  longitude: number
  name: string
  /** Newest first. */
  reports: ConflictReport[]
}

/** The reports of all searches by place, each report once, the place with the most first. */
export function conflictPlaces(results: ResultOut[]): ConflictPlace[] {
  const seen = new Set<string>()
  const places = new Map<string, ConflictPlace>()
  for (const r of results) {
    if (r.kind !== "ConflictEvent") continue
    const report = r.payload as unknown as ConflictReport
    const { event_id, lat, lon } = report
    if (typeof lat !== "number" || typeof lon !== "number") continue
    if (Math.abs(lat) > 90 || Math.abs(lon) > 180 || seen.has(event_id))
      continue
    seen.add(event_id)
    const at = `${lat},${lon}`
    const place = places.get(at)
    if (place) place.reports.push(report)
    else
      places.set(at, {
        latitude: lat,
        longitude: lon,
        name: report.place,
        reports: [report],
      })
  }
  const out = [...places.values()]
  for (const p of out)
    p.reports.sort(
      (a, b) => b.date.localeCompare(a.date) || b.mentions - a.mentions
    )
  return out.sort((a, b) => b.reports.length - a.reports.length)
}

// ---------- when (docs/03 §7: the timeline's estimates) ----------

const spanOf = (w: { start: string | null; end: string | null }): Span => ({
  start: w.start === null ? null : Date.parse(w.start),
  end: w.end === null ? null : Date.parse(w.end),
})

/** When each image or video of the case can have been made, by its hash. */
export function mediaTimes(items: MediaTimeline[]): Map<string, Span[]> {
  return new Map(items.map((i) => [i.sha256, i.best.windows.map(spanOf)]))
}

/** The times of a confirmed location: those of the media its investigation is about. */
export function locationTimes(
  l: ConfirmedLocation,
  investigations: Pick<InvestigationView, "id" | "subject_sha256">[],
  times: Map<string, Span[]>
): Span[] {
  const subject = investigations.find((i) => i.id === l.investigationId)
  return (subject && times.get(subject.subject_sha256)) ?? []
}

/** The places with only their reports from the window, up to its moment. */
export function conflictsDuring(
  places: ConflictPlace[],
  time: TimeWindow | null
): ConflictPlace[] {
  if (!time) return places
  return places.flatMap((p) => {
    const reports = p.reports.filter((r) => canBeFrom([daySpan(r.date)], time))
    return reports.length ? [{ ...p, reports }] : []
  })
}

export type CaseMapColors = {
  confirmed: string
  place: string
  gps: string
  conflict: string
  ring: string
}

/** Map key of a list entry, so a click on the map and a click in the list select the same thing. */
export const locationKey = (l: ConfirmedLocation) => `loc:${l.entityId}`
export const gpsKey = (g: EvidenceGps) => `gps:${g.sha256}`
export const placeKey = (p: GraphPlace) => `place:${p.entityId}`
export const conflictKey = (p: ConflictPlace) =>
  `conflict:${p.latitude},${p.longitude}`

/** A dot's radius: its area grows with the number of reports, up to a size that hides no town. */
const conflictRadius = (p: ConflictPlace) =>
  Math.min(16, Math.round(4 * Math.sqrt(p.reports.length)))

export function caseOverlay(
  locations: ConfirmedLocation[],
  gps: EvidenceGps[],
  conflicts: ConflictPlace[],
  places: GraphPlace[],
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
      // Under what the case itself holds, the big dots first so that small ones stay in reach.
      ...conflicts.map((p) =>
        point(conflictKey(p), p.longitude, p.latitude, {
          color: colors.conflict,
          radius: conflictRadius(p),
          strokeColor: colors.ring,
          strokeWidth: conflictKey(p) === selected ? 3 : 1,
        })
      ),
      ...places.map((p) =>
        point(placeKey(p), p.longitude, p.latitude, {
          color: colors.place,
          radius: placeKey(p) === selected ? 7 : 5,
          strokeColor: colors.ring,
          strokeWidth: placeKey(p) === selected ? 3 : 1,
        })
      ),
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
