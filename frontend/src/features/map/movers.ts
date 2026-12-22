import type { Feature, Position } from "geojson"

import type {
  AircraftPosition,
  AoiOut,
  CollectorSettingsOut,
  TrackOut,
  TrackPoint,
  VesselPoint,
  VesselPosition,
  VesselTrackOut,
  WatchOut,
} from "@/api/gen/types.gen"
import type { TimeWindow } from "./time-window"

// Things that move, on the case map (GEO-003): what the collector received of them, in one form for
// every kind, and how it is drawn. Pure, unit-tested. Another kind needs its name here, its own
// `…Track` and `…Mover`, a look in marks.ts, its queries in use-movers.ts and its words in
// tracking-section.tsx.

export type MoverKind = "aircraft" | "vessel"

/** One received position. */
export type Fix = {
  /** When it was received, in milliseconds. */
  t: number
  lat: number
  lon: number
  /** Degrees from true north, when it is known. */
  heading: number | null
  /** On the ground, at anchor or moored. */
  still: boolean
  /** What it was doing, in words, when it said so. */
  status: string | null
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

/** The id of the thing of this kind that a key on the map stands for, or null. */
export const idOf = (kind: MoverKind, key: string | null): string | null =>
  key?.startsWith(`${kind}:`) ? key.slice(kind.length + 1) : null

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
  status: p.on_ground ? "On the ground" : null,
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

/** AIS ship types (ITU-R M.1371): the ones with a code of their own, then the tens. */
const SHIP_TYPE: Record<number, string> = {
  30: "fishing vessel",
  31: "towing vessel",
  32: "towing vessel",
  33: "dredger",
  34: "diving vessel",
  35: "military",
  36: "sailing vessel",
  37: "pleasure craft",
  50: "pilot vessel",
  51: "search and rescue",
  52: "tug",
  53: "port tender",
  55: "law enforcement",
  58: "medical transport",
}
const SHIP_TENS: Record<number, string> = {
  2: "wing-in-ground craft",
  4: "high-speed craft",
  6: "passenger ship",
  7: "cargo ship",
  8: "tanker",
}

/** AIS navigational status; what isn't here says nothing. */
const NAV_STATUS: Record<number, string> = {
  0: "Under way",
  1: "At anchor",
  2: "Not under command",
  3: "Restricted in its movement",
  4: "Constrained by its draught",
  5: "Moored",
  6: "Aground",
  7: "Fishing",
  8: "Under sail",
}
const STILL = [1, 5, 6]
/** Slower than this the course over the ground is noise. */
const STEERS_KT = 0.5

type KnownShip = {
  name: string | null
  ship_type: number | null
  length_m: number | null
}

const shipName = (mmsi: number, v: KnownShip | null) =>
  v?.name || `MMSI ${mmsi}`

/** The type a ship sends, a number, in words. */
export const shipType = (type: number): string | undefined =>
  SHIP_TYPE[type] ?? SHIP_TENS[Math.floor(type / 10)]

function shipAbout(mmsi: number, v: KnownShip | null): string {
  return [
    shipType(v?.ship_type ?? 0),
    v?.length_m ? `${v.length_m} m` : null,
    v?.name ? `MMSI ${mmsi}` : null,
  ]
    .filter(Boolean)
    .join(", ")
}

function vesselFix(p: VesselPoint | VesselPosition): Fix {
  const still = STILL.includes(p.nav_status ?? -1)
  // The crew sets the status by hand and forgets it, so the speed counts first.
  const steers = p.sog_kt === null ? !still : p.sog_kt >= STEERS_KT
  return {
    t: Date.parse(p.ts),
    lat: p.lat,
    lon: p.lon,
    // Where the bow points; many small ships only send where they are going.
    heading: p.heading_deg ?? (steers ? p.cog_deg : null),
    still,
    status: NAV_STATUS[p.nav_status ?? -1] ?? null,
    altFt: null,
    speedKt: p.sog_kt,
    callsign: null,
    method: p.method,
    source: p.source,
  }
}

export const vesselMover = (p: VesselPosition): Mover => ({
  key: moverKey("vessel", String(p.mmsi)),
  kind: "vessel",
  id: String(p.mmsi),
  name: shipName(p.mmsi, p),
  about: shipAbout(p.mmsi, p),
  fix: vesselFix(p),
})

export const vesselTrack = (t: VesselTrackOut): Track => ({
  key: moverKey("vessel", String(t.mmsi)),
  kind: "vessel",
  id: String(t.mmsi),
  name: shipName(t.mmsi, t.vessel),
  about: shipAbout(t.mmsi, t.vessel),
  fixes: t.points.map(vesselFix),
  sampled: t.sampled,
  truncated: t.truncated,
})

// ---------- the watched ones ----------

export function watchName(w: WatchOut): string {
  if (w.label) return w.label
  if (w.kind === "vessel") return shipName(Number(w.identifier), w.vessel)
  return w.id_type === "icao24" ? w.identifier.toUpperCase() : w.identifier
}

/** What the watched one is, without what its name says already. */
export function watchAbout(w: WatchOut): string {
  const name = watchName(w)
  if (w.vessel) {
    const about = shipAbout(w.vessel.mmsi, w.vessel)
    return w.vessel.name && w.vessel.name !== name
      ? `${w.vessel.name}, ${about}`
      : about
  }
  return [w.aircraft?.registration, w.aircraft?.type_code]
    .filter((part) => part && part !== name)
    .join(", ")
}

/** The id its positions are kept under; null until it was heard. */
export const watchedId = (w: WatchOut): string | null =>
  w.kind === "vessel"
    ? w.vessel && String(w.vessel.mmsi)
    : (w.aircraft?.icao24 ?? null)

export function watchedKey(w: WatchOut): string | null {
  const id = watchedId(w)
  return id && moverKey(w.kind, id)
}

// ---------- where something was ----------

const MINUTE = 60_000
const DAY = 86_400_000

/** The collector's settings that say how close together positions are kept. */
export type Keeping = Pick<CollectorSettingsOut, "retention_days" | "sample_s">
export const DEFAULT_KEEPING: Keeping = { retention_days: 90, sample_s: 300 }

/**
 * How long a position holds: after that without a newer one, nobody knows where the thing is. Five
 * minutes for an aircraft and fifteen for a ship, as on the server; longer where positions are
 * stored less often.
 */
export function heldFor(
  kind: MoverKind,
  fix: Fix,
  sampled: boolean,
  { retention_days, sample_s }: Keeping,
  now = Date.now()
): number {
  const thinned = sampled || fix.t < now - retention_days * DAY
  return Math.max(
    // Ships that lie still and parked aircraft are stored every ten minutes, and a ship lies still
    // without saying so.
    kind === "vessel" ? 15 * MINUTE : fix.still ? 12 * MINUTE : 5 * MINUTE,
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
  const { key, kind, id, name, about } = track
  if (!fix || at - fix.t > heldFor(kind, fix, track.sampled, keeping))
    return null
  return { key, kind, id, name, about, fix }
}

/** A track without its silences: the stretches in which positions followed each other. */
export function legs(track: Track, keeping: Keeping): Fix[][] {
  const now = Date.now()
  const { kind, sampled } = track
  const out: Fix[][] = []
  let last: Fix | null = null
  for (const fix of track.fixes) {
    if (last && fix.t - last.t <= heldFor(kind, last, sampled, keeping, now))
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
  long_range: "a long-range report, rounded to about 200 m",
}

/** How the position was made, when it isn't the usual report of its own. */
export function methodText({ method }: Fix): string | null {
  if (!method) return null
  return HOW[method] ?? (method.startsWith("tisb") ? "relayed by radar" : null)
}

/** Who heard it. A volunteer's receiver goes by its key, of which the start tells it apart. */
export function sourceText({ source }: Fix): string {
  const [kind, , key] = source.split(":")
  return kind === "station" && key
    ? `a volunteer's receiver (${key.slice(0, 8)}…)`
    : source
}

/** The credits as one text. Each names the network first; once is enough. */
export function creditText(credits: string[]): string {
  const [first = "", ...rest] = [...credits].sort((a, b) => a.length - b.length)
  const more = rest.map((c) =>
    c.startsWith(`${first}. `) ? c.slice(first.length + 2) : c
  )
  return [first, ...more].map((c) => c.replace(/\.$/, "")).join(". ")
}

/** "EIN12, 34,000 ft, 452 kt" or "Under way, 11.4 kt". */
export function factsText(
  kind: MoverKind,
  { callsign, status, altFt, speedKt }: Fix
): string {
  return [
    callsign,
    status ?? (altFt !== null ? `${altFt.toLocaleString("en")} ft` : null),
    speedKt !== null
      ? `${kind === "vessel" ? Math.round(speedKt * 10) / 10 : Math.round(speedKt)} kt`
      : null,
  ]
    .filter(Boolean)
    .join(", ")
}

// ---------- on the map ----------

export type MoverColors = Record<MoverKind, string> & {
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
                color: on ? colors.selected : colors[track.kind],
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
        color: m.key === selected ? colors.selected : colors[m.kind],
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
