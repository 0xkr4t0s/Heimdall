import type { Feature, Position } from "geojson"

import type {
  AircraftPosition,
  AoiOut,
  CollectorSettingsOut,
  TrackOut,
  TrackPoint,
  WatchOut,
} from "@/api/gen/types.gen"
import type { TimeWindow } from "./time-window"

// Things that move, on the case map (GEO-003): what the collector received of them, in one form for
// every kind, and how it is drawn. Pure, unit-tested. Another kind (ships, W3.4) needs its
// name here, its own `…Track` and `…Mover`, a look in marks.ts, and its queries in use-movers.ts.

export type MoverKind = "aircraft"

/** One received position. */
export type Fix = {
  /** When it was received, in milliseconds. */
  t: number
  lat: number
  lon: number
  /** Degrees from true north, when it is known. */
  heading: number | null
  /** Standing on the ground, where it is stored less often. */
  still: boolean
  altFt: number | null
  speedKt: number | null
  /** What it called itself then: a flight has its own callsign. */
  callsign: string | null
  /** How the position was made, and the service that gave it. */
  method: string | null
  source: string
}

/** Something that moves, where it was at one moment. */
export type Mover = {
  key: string
  kind: MoverKind
  id: string
  name: string
  /** What it is: registration, type. */
  about: string
  fix: Fix
}

export type Track = Omit<Mover, "fix"> & {
  /** Oldest first. */
  fixes: Fix[]
  /** One position per sampling interval. */
  sampled: boolean
  /** Only the newest part. */
  truncated: boolean
}

export const moverKey = (kind: MoverKind, id: string) => `${kind}:${id}`

/** The aircraft a key on the map stands for, or null. */
export const aircraftOf = (key: string | null): string | null =>
  key?.startsWith("aircraft:") ? key.slice("aircraft:".length) : null

type Known = {
  callsign: string | null
  registration: string | null
  type_code: string | null
  military: boolean
}

const aircraftName = (icao24: string, a: Known | null) =>
  a?.callsign || a?.registration || icao24.toUpperCase()

function aircraftAbout(icao24: string, a: Known | null): string {
  const name = aircraftName(icao24, a)
  const address = icao24.toUpperCase()
  return [
    a?.registration === name ? null : a?.registration,
    a?.type_code,
    a?.military ? "military" : null,
    address === name ? null : `address ${address}`,
  ]
    .filter(Boolean)
    .join(", ")
}

const aircraftFix = (p: TrackPoint | AircraftPosition): Fix => ({
  t: Date.parse(p.ts),
  lat: p.lat,
  lon: p.lon,
  heading: p.track_deg,
  still: p.on_ground,
  altFt: p.alt_baro_ft,
  speedKt: p.gs_kt,
  callsign: p.callsign,
  method: p.method,
  source: p.source,
})

export const aircraftMover = (p: AircraftPosition): Mover => ({
  key: moverKey("aircraft", p.icao24),
  kind: "aircraft",
  id: p.icao24,
  name: aircraftName(p.icao24, p),
  about: aircraftAbout(p.icao24, p),
  fix: aircraftFix(p),
})

export const aircraftTrack = (t: TrackOut): Track => ({
  key: moverKey("aircraft", t.id),
  kind: "aircraft",
  id: t.id,
  name: aircraftName(t.id, t.aircraft),
  about: aircraftAbout(t.id, t.aircraft),
  fixes: t.points.map(aircraftFix),
  sampled: t.sampled,
  truncated: t.truncated,
})

export const watchName = (w: WatchOut) =>
  w.label ||
  (w.id_type === "icao24" ? w.identifier.toUpperCase() : w.identifier)

// ---------- where something was ----------

const MINUTE = 60_000
const DAY = 86_400_000

/** The collector's settings that say how close together positions are kept. */
export type Keeping = Pick<CollectorSettingsOut, "retention_days" | "sample_s">
export const DEFAULT_KEEPING: Keeping = { retention_days: 90, sample_s: 300 }

/**
 * How long a position holds: after that without a newer one, nobody knows where the thing is. Five
 * minutes, as on the server; longer where positions are stored less often.
 */
export function heldFor(
  fix: Fix,
  sampled: boolean,
  { retention_days, sample_s }: Keeping,
  now = Date.now()
): number {
  const thinned = sampled || fix.t < now - retention_days * DAY
  return Math.max(
    5 * MINUTE,
    // Parked aircraft are stored every ten minutes.
    fix.still ? 12 * MINUTE : 0,
    thinned ? 2 * sample_s * 1000 : 0
  )
}

/** The last position at or before a moment, or null. */
export function lastFix(fixes: Fix[], at: number): Fix | null {
  let [low, high] = [0, fixes.length]
  while (low < high) {
    const mid = (low + high) >> 1
    if (fixes[mid]!.t <= at) low = mid + 1
    else high = mid
  }
  return fixes[low - 1] ?? null
}

/** Where a track is at a moment: its last position, as long as that one holds. */
export function placeAt(
  track: Track,
  at: number,
  keeping: Keeping
): Mover | null {
  const fix = lastFix(track.fixes, at)
  if (!fix || at - fix.t > heldFor(fix, track.sampled, keeping)) return null
  const { key, kind, id, name, about } = track
  return { key, kind, id, name, about, fix }
}

/** A track without its silences: the stretches in which positions followed each other. */
export function legs(track: Track, keeping: Keeping): Fix[][] {
  const now = Date.now()
  const out: Fix[][] = []
  let last: Fix | null = null
  for (const fix of track.fixes) {
    if (last && fix.t - last.t <= heldFor(last, track.sampled, keeping, now))
      out[out.length - 1]!.push(fix)
    else out.push([fix])
    last = fix
  }
  return out
}

/** Every n-th position of a leg and its last one. A line of thousands of points looks the same. */
function thinned(leg: Fix[], every: number): Fix[] {
  return every <= 1
    ? leg
    : leg.filter((_, i) => i % every === 0 || i === leg.length - 1)
}

/** Positions as a line; past the date line it goes on beyond 180 degrees instead of round the world. */
export function lineOf(fixes: Fix[]): Position[] {
  let [shift, last] = [0, fixes[0]?.lon ?? 0]
  return fixes.map(({ lon, lat }) => {
    if (lon - last > 180) shift -= 360
    else if (lon - last < -180) shift += 360
    last = lon
    return [lon + shift, lat]
  })
}

// ---------- in words ----------

const HOW: Record<string, string> = {
  mlat: "worked out by ground stations from the signal's timing",
  adsc: "reported over satellite",
}

/** How the position was made, when it isn't the aircraft's own report. */
export function methodText({ method }: Fix): string | null {
  if (!method) return null
  return HOW[method] ?? (method.startsWith("tisb") ? "relayed by radar" : null)
}

/** "EIN12, 34,000 ft, 452 kt". */
export function factsText({ callsign, still, altFt, speedKt }: Fix): string {
  return [
    callsign,
    still
      ? "On the ground"
      : altFt !== null
        ? `${altFt.toLocaleString("en")} ft`
        : null,
    speedKt !== null ? `${Math.round(speedKt)} kt` : null,
  ]
    .filter(Boolean)
    .join(", ")
}

// ---------- on the map ----------

export type MoverColors = {
  mover: string
  selected: string
  area: string
  ring: string
}

/** More points than this and the lines are drawn with fewer. */
const MAX_DRAWN = 30_000

/** The lines of the tracks. What lies after the slider's moment is faint. */
export function trackFeatures(
  tracks: Track[],
  time: TimeWindow | null,
  selected: string | null,
  colors: MoverColors,
  keeping: Keeping
): Feature[] {
  const total = tracks.reduce((n, t) => n + t.fixes.length, 0)
  const every = Math.ceil(total / MAX_DRAWN)
  return tracks.flatMap((track) => {
    const on = track.key === selected
    const line = (fixes: Fix[], ahead: boolean): Feature[] =>
      fixes.length < 2
        ? []
        : [
            {
              type: "Feature",
              geometry: { type: "LineString", coordinates: lineOf(fixes) },
              properties: {
                key: track.key,
                color: on ? colors.selected : colors.mover,
                lineWidth: on ? 2.5 : 1.5,
                lineOpacity: ahead ? 0.3 : on ? 1 : 0.75,
              },
            },
          ]
    return legs(track, keeping).flatMap((leg) => {
      const drawn = thinned(leg, every)
      if (!time) return line(drawn, false)
      const ahead = drawn.findIndex((f) => f.t > time.at)
      if (ahead < 0) return line(drawn, false)
      return [
        ...line(drawn.slice(Math.max(ahead - 1, 0)), true),
        ...line(drawn.slice(0, ahead), false),
      ]
    })
  })
}

/** The things themselves. The watched ones carry the name they have in the list, by map key. */
export function moverFeatures(
  movers: Mover[],
  named: ReadonlyMap<string, string>,
  selected: string | null,
  colors: MoverColors
): Feature[] {
  const rank = (m: Mover) => (m.key === selected ? 2 : named.has(m.key) ? 1 : 0)
  return [...movers]
    .sort((a, b) => rank(a) - rank(b))
    .map((m) => ({
      type: "Feature",
      geometry: { type: "Point", coordinates: [m.fix.lon, m.fix.lat] },
      properties: {
        key: m.key,
        // Without a heading there is no telling which way it would point.
        mover: m.fix.heading === null ? "unknown" : m.kind,
        heading: m.fix.heading ?? 0,
        color: m.key === selected ? colors.selected : colors.mover,
        ...(rank(m) ? { label: named.get(m.key) ?? m.name } : {}),
      },
    }))
}

export function areaFeatures(areas: AoiOut[], colors: MoverColors): Feature[] {
  return areas.map((a) => ({
    type: "Feature",
    geometry: a.geometry as unknown as Feature["geometry"],
    properties: {
      color: colors.area,
      fillOpacity: a.active ? 0.05 : 0,
      lineWidth: 1.5,
      lineOpacity: a.active ? 0.9 : 0.45,
    },
  }))
}

/** `west,south,east,north` for what the map shows: two boxes when it reaches over the date line. */
export function boxesOf([w, s, e, n]: [
  number,
  number,
  number,
  number,
]): string[] {
  const [south, north] = [Math.max(s, -90), Math.min(n, 90)]
  const box = (west: number, east: number) =>
    [west, south, east, north].map((v) => +v.toFixed(4)).join(",")
  if (e - w >= 360) return [box(-180, 180)]
  const west = ((((w + 180) % 360) + 360) % 360) - 180
  const east = west + (e - w)
  return east <= 180
    ? [box(west, east)]
    : [box(west, 180), box(-180, east - 360)]
}
