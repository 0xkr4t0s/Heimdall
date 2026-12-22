import type { Feature, FeatureCollection } from "geojson"

import type {
  IncidentOut,
  JobOut,
  NearbyHit,
  NearbyIn,
  NearbyMeeting,
  NearbyOut,
  NearbyQuestion,
  NearbySource,
  TimeSpan,
} from "@/api/gen/types.gen"
import {
  circlePolygon,
  formatDistance,
  formatLatLon,
  parsePoint,
  type LngLat,
} from "@/features/geolocate/model"
import { shipType } from "@/features/map/movers"
import type { Span } from "@/features/map/time-window"

// GEO-030: what else was at a place at a time. The question is the page's address, so a button on
// another screen asks one by linking to it, and Back undoes a change.

const HOUR = 3_600_000
const DAY = 24 * HOUR

/** The API's limits. */
export const MAX_DAYS = 28
export const MAX_KM = 100
export const DEFAULT_KM = 5

export type NearbySearch = {
  /** "latitude, longitude" */
  at?: string
  km?: number
  from?: string
  to?: string
  /** The job that asked the outside sources this question. */
  job?: string
  /** What the operator came from, such as the name of a confirmed location. */
  name?: string
}

type Json = Record<string, unknown>

const text = (v: unknown) =>
  typeof v === "string" && v.trim() ? v.trim() : undefined

const moment = (v: unknown) => {
  const ms = typeof v === "string" ? Date.parse(v) : NaN
  return Number.isNaN(ms) ? undefined : iso(ms)
}

const isKm = (v: number) => v >= 0.001 && v <= MAX_KM

/** Takes from an address what can be understood, and leaves out the rest. */
export function readNearby(search: Json): NearbySearch {
  const at = text(search.at)
  const read: NearbySearch = {
    at: at && parsePoint(at).ok ? at : undefined,
    km:
      typeof search.km === "number" && isKm(search.km) ? search.km : undefined,
    from: moment(search.from),
    to: moment(search.to),
    job: text(search.job),
    name: text(search.name)?.slice(0, 200),
  }
  return Object.fromEntries(
    Object.entries(read).filter(([, v]) => v !== undefined)
  )
}

const iso = (ms: number) => new Date(ms).toISOString()

/** What is wrong with a window, in words, or null. */
export function windowFault(
  from: number | null,
  to: number | null,
  now: number
): string | null {
  if (from === null || to === null) return "Fill in both times."
  if (from >= to) return "The first time has to be before the last."
  if (from >= now) return "The first time is in the future."
  if (to - from > MAX_DAYS * DAY) return `Choose at most ${MAX_DAYS} days.`
  return null
}

/** The question in an address, or null while a part of it is missing. */
export function questionOf(search: NearbySearch): NearbyIn | null {
  const point = search.at ? parsePoint(search.at) : null
  if (!point?.ok || !search.from || !search.to) return null
  return {
    point: { lat: point.value[1], lon: point.value[0] },
    radius_m: Math.round((search.km ?? DEFAULT_KM) * 1000),
    from: search.from,
    to: search.to,
  }
}

/** The address of what `question` asks; null for one about an area, which has no form here. */
export function searchOf(
  question: Pick<NearbyQuestion, "point" | "from" | "to"> & {
    radius_m?: number | null
  }
): NearbySearch | null {
  if (!question.point) return null
  const { lat, lon } = question.point
  return readNearby({
    // As it was asked: rounding it would make it another question.
    at: `${lat}, ${lon}`,
    km: (question.radius_m ?? DEFAULT_KM * 1000) / 1000,
    from: question.from,
    to: question.to,
  })
}

/** Where the results of such a job open. */
export function searchOfJob(job: JobOut): NearbySearch | null {
  if (job.recipe !== "nearby") return null
  const question = job.input.question as NearbyQuestion | undefined
  const search = question ? searchOf(question) : null
  return search && { ...search, job: job.id }
}

/** Whether a job was asked what the page asks. The server ends a window that reaches past now. */
export function sameQuestion(asked: NearbyQuestion, mine: NearbyIn): boolean {
  return (
    asked.point?.lat === mine.point?.lat &&
    asked.point?.lon === mine.point?.lon &&
    asked.radius_m === mine.radius_m &&
    Date.parse(asked.from) === Date.parse(mine.from) &&
    Date.parse(asked.to) <= Date.parse(mine.to)
  )
}

// ---------- where a question starts ----------

/**
 * The window to ask about for something that happened in one of these spans: all of them, and an
 * hour on each side of a short one. Null when they leave it open or are too far apart to ask at once.
 */
export function windowOf(spans: Span[]): { from: string; to: string } | null {
  if (!spans.length) return null
  let from = Infinity
  let to = -Infinity
  for (const { start, end } of spans) {
    if (start === null || end === null) return null
    from = Math.min(from, start)
    to = Math.max(to, end)
  }
  if (to - from < 2 * HOUR) {
    from -= HOUR
    to += HOUR
  }
  return to - from > MAX_DAYS * DAY ? null : { from: iso(from), to: iso(to) }
}

export const spansOf = (windows: TimeSpan[]): Span[] =>
  windows.map((w) => ({
    start: w.start === null ? null : Date.parse(w.start),
    end: w.end === null ? null : Date.parse(w.end),
  }))

/** The question about a place, with the times in `spans` when they say enough. */
export const nearbyAt = (
  point: LngLat,
  spans: Span[],
  more: Pick<NearbySearch, "km" | "name"> = {}
): NearbySearch => ({
  at: formatLatLon(point),
  ...more,
  ...windowOf(spans),
})

/** The date a graph states, whole days in UTC, as FollowTheMoney writes it. */
const stated = (dates: string[], end: boolean): number | null => {
  const day = dates.filter((d) => /^\d{4}-\d{2}-\d{2}/.test(d)).sort()
  const last = end ? day.at(-1) : day[0]
  if (!last) return null
  const ms = Date.parse(last.length === 10 ? `${last}T00:00:00Z` : `${last}Z`)
  return Number.isNaN(ms) ? null : last.length === 10 && end ? ms + DAY : ms
}

/**
 * The question about an incident: a circle that holds every confirmed location of its media, at the
 * time they can all be from, or else its stated dates. What isn't known is left for the operator.
 */
export function nearbyIncident(incident: IncidentOut): NearbySearch {
  const spots = incident.media.flatMap((m) => m.locations)
  const start = [...incident.start_date, ...incident.date]
  const end = [...incident.end_date, ...incident.date]
  const best = spansOf(
    incident.together?.best ??
      incident.media.flatMap((m) => m.media.best.windows)
  )
  const time =
    windowOf(best) ??
    windowOf([
      {
        start: stated(start, false),
        end: stated(end.length ? end : start, true),
      },
    ])
  const search = { name: incident.name, ...time }
  if (!spots.length) return search
  const lats = spots.map((s) => s.latitude)
  const lons = spots.map((s) => s.longitude)
  const [w, e] = [Math.min(...lons), Math.max(...lons)]
  const centre: LngLat =
    e - w > 180
      ? [lons[0], lats[0]]
      : [(w + e) / 2, (Math.min(...lats) + Math.max(...lats)) / 2]
  // Every location is within the spread of the middle.
  const spread = Math.ceil((incident.spread_m ?? 0) / 1000)
  return {
    at: formatLatLon(centre),
    ...(spread > DEFAULT_KM ? { km: Math.min(spread, MAX_KM) } : {}),
    ...search,
  }
}

// ---------- both answers as one list ----------

const startOf = (hit: NearbyHit) =>
  hit.time_basis === "undated"
    ? Infinity
    : Date.parse(hit.from ?? hit.to ?? "") || Infinity

/**
 * What Heimdall held and what the job found, by time, the undated last. The same thing in both is
 * the job's: its evidence is in this case.
 */
export function hitsOf(held?: NearbyOut, job?: NearbyOut): NearbyHit[] {
  const all = new Map<string, NearbyHit>()
  for (const hit of [...(held?.hits ?? []), ...(job?.hits ?? [])])
    all.set(hit.id, hit)
  return [...all.values()].sort((a, b) => {
    const [x, y] = [startOf(a), startOf(b)]
    if (x !== y) return x < y ? -1 : 1
    return (
      Date.parse(a.to ?? "") - Date.parse(b.to ?? "") ||
      a.distance_m - b.distance_m
    )
  })
}

const pairKey = (m: NearbyMeeting) =>
  [
    ...m.pair.map((p) => `${p.kind}:${p.identifier}`).sort(),
    m.from.slice(0, 16),
  ].join(" ")

/** Who stayed near whom, each pair and time once. */
export function meetingsOf(held?: NearbyOut, job?: NearbyOut): NearbyMeeting[] {
  const all = new Map<string, NearbyMeeting>()
  for (const m of [...(job?.meetings ?? []), ...(held?.meetings ?? [])])
    all.set(pairKey(m), m)
  return [...all.values()].sort((a, b) => Number(a.still) - Number(b.still))
}

// ---------- in words ----------

export type Kind = NearbyHit["kind"]

export const KINDS: Kind[] = [
  "aircraft",
  "ship",
  "conflict_event",
  "fire",
  "satellite_scene",
  "media",
]

export const KIND_LABEL: Record<Kind, { one: string; many: string }> = {
  aircraft: { one: "Aircraft", many: "Aircraft" },
  ship: { one: "Ship", many: "Ships" },
  conflict_event: { one: "News report", many: "News reports" },
  fire: { one: "Fire", many: "Fires" },
  satellite_scene: { one: "Satellite picture", many: "Satellite pictures" },
  media: { one: "Image or video", many: "Images and videos" },
}

const BASIS: Record<NearbyHit["position_basis"], string> = {
  sent: "It sent this position itself",
  worked_out: "Receivers or radar worked this position out",
  between: "On the line between two received positions",
  pixel: "The middle of the satellite's pixel",
  named_place: "The middle of the place the report names",
  searched_area: "Somewhere in the searched area",
  mean: "The mean of the ship's positions",
  port: "The port's position",
  covers: "The picture covers the place",
  confirmed: "The location you confirmed",
  file: "As the file's metadata says",
}

export function placeText(hit: NearbyHit): string {
  const basis = BASIS[hit.position_basis]
  const error =
    hit.position_error_m === null
      ? hit.position_basis === "covers" ||
        hit.position_basis === "searched_area"
        ? ""
        : ", which can be off by an unknown distance"
      : hit.position_error_m === 0
        ? ""
        : `, good to ${formatDistance(hit.position_error_m)}`
  return `${basis}${error}.`
}

const TIME_BASIS: Record<NearbyHit["time_basis"], string> = {
  seen: "First and last seen in the place",
  lasted: "How long it lasted",
  moment: "It happened at one moment in this time",
  news_day: "The day of the news report and the day before",
  undated: "Its time isn't known: it existed by then",
}

function errorOfTime(seconds: number): string {
  if (seconds < 120) return `${Math.round(seconds)} s`
  if (seconds < 7200) return `${Math.round(seconds / 60)} min`
  return `${Math.round(seconds / 3600)} h`
}

export function timeText(hit: NearbyHit): string {
  const error = hit.time_error_s
    ? `, good to ${errorOfTime(hit.time_error_s)}`
    : ""
  return `${TIME_BASIS[hit.time_basis]}${error}.`
}

/** What isn't sure about a hit, or null when it was there then. */
export function doubt(hit: NearbyHit): string | null {
  const place = hit.in_place === "maybe"
  const time = hit.in_window === "maybe"
  if (place && time) return "Perhaps elsewhere, perhaps at another time"
  if (place) return "Perhaps outside the place"
  return time ? "Perhaps at another time" : null
}

export const distanceText = (hit: NearbyHit) =>
  hit.position_basis === "covers"
    ? "Covers the place"
    : `${formatDistance(hit.distance_m)} away`

/** One source in the list of what was asked. `failed` is for what the answer lacks through a fault. */
export function sourceLine(source: NearbySource): {
  said: string
  failed: boolean
} {
  const count = source.hits.toLocaleString("en")
  const said = {
    found: `${count} found`,
    empty: "Nothing found",
    incomplete: `${count} found, and not everything was read`,
    not_covered: "Doesn't reach this place or time",
    failed: "Failed",
    running: "Being asked",
    not_asked: "Not asked",
  }[source.state]
  const rest = [
    source.more
      ? `${source.more.toLocaleString("en")} farther away are left out`
      : "",
    source.too_vague
      ? `${source.too_vague.toLocaleString("en")} left out because they are too inexact to place here`
      : "",
    source.message ?? "",
  ].filter(Boolean)
  return {
    said: [said, ...rest]
      .map(
        (s) => `${s.charAt(0).toUpperCase()}${s.slice(1).replace(/\.$/, "")}.`
      )
      .join(" "),
    failed: source.state === "failed" || source.state === "incomplete",
  }
}

/** What an empty list means, by what the sources say: "nothing" only when each was read. */
export function emptyText(sources: NearbySource[]): string {
  if (sources.some((s) => s.state === "running"))
    return "Nothing so far. Some sources are still being asked."
  const many = (state: NearbySource["state"], did: string) => {
    const n = sources.filter((s) => s.state === state).length
    return n ? [`${n === 1 ? "one source" : `${n} sources`} ${did}`] : []
  }
  const out = [
    ...many("failed", "failed"),
    ...many("incomplete", "couldn't be read to the end"),
  ]
  return out.length
    ? `Nothing found, but ${out.join(" and ")}, so there can be more.`
    : "Nothing was found in this place and time. The sources below say how far each of them reaches."
}

/** What kind of ship it is: a register's word, or the number the ship sends. */
export function typeOfShip({ details: d }: NearbyHit): string | null {
  if (typeof d.vessel_type === "string" && d.vessel_type) return d.vessel_type
  return typeof d.ship_type === "number"
    ? (shipType(d.ship_type) ?? null)
    : null
}

/** Facts worth a line of their own, in the source's words. */
export function facts(hit: NearbyHit): { label: string; value: string }[] {
  const d = hit.details
  const said = (key: string, unit = "") => {
    const v = d[key]
    if (Array.isArray(v)) return v.filter((x) => x !== null).join(", ")
    if (typeof v === "string") return v ? v + unit : ""
    return typeof v === "number" ? v.toLocaleString("en") + unit : ""
  }
  const id = (key: string) => (d[key] == null ? "" : String(d[key]))
  const rows: [string, string][] = {
    aircraft: (): [string, string][] => [
      ["ICAO address", id("icao24")],
      ["Registration", id("registration")],
      ["Type", id("type_code")],
      ["Callsign", said("callsigns") || id("callsign")],
      ["Altitude", said("alt_ft", " ft")],
      ["Military", d.military === true ? "Yes" : ""],
    ],
    ship: (): [string, string][] => [
      ["MMSI", id("mmsi")],
      ["IMO number", id("imo")],
      ["Callsign", id("callsign")],
      ["Flag", id("flag")],
      ["Type", typeOfShip(hit) ?? ""],
      ["Length", said("length_m", " m")],
      ["Port", id("port")],
    ],
    conflict_event: (): [string, string][] => [
      ["Actors", said("actors")],
      ["Place named", id("place")],
      ["Mentions", said("mentions")],
    ],
    fire: (): [string, string][] => [
      ["Satellite", id("satellite")],
      ["Confidence", id("confidence")],
      ["Power", said("power_mw", " MW")],
    ],
    satellite_scene: (): [string, string][] => [
      ["Collection", id("collection")],
      ["Clouds", said("cloud_cover", "%")],
    ],
    media: (): [string, string][] => [["File type", id("mime")]],
  }[hit.kind]()
  return rows
    .filter(([, value]) => value)
    .map(([label, value]) => ({ label, value }))
}

/** A web page about it, when the source gives one. */
export function pageOf(hit: NearbyHit): string | null {
  const url = hit.details.url ?? hit.details.source_url
  return typeof url === "string" && /^https?:\/\//.test(url) ? url : null
}

// ---------- on the map ----------

export type NearbyColors = Record<Exclude<Kind, "satellite_scene">, string> & {
  place: string
  ring: string
}

/** A satellite picture covers the place, so a dot for it would point at nothing. */
export const onMap = (hit: NearbyHit) => hit.kind !== "satellite_scene"

/** The place asked about, each hit as a dot (hollow: perhaps not there then) and how exact it is. */
export function nearbyOverlay(
  circle: { point: LngLat; radiusM: number } | null,
  hits: NearbyHit[],
  selected: string | null,
  colors: NearbyColors
): FeatureCollection {
  const features: Feature[] = []
  if (circle)
    features.push({
      type: "Feature",
      geometry: circlePolygon(circle.point, circle.radiusM, 96),
      properties: { color: colors.place, fillOpacity: 0.06, lineWidth: 2 },
    })
  // Many reports name one town: one circle says how exact they all are.
  const errors = new Set<string>()
  const dots: Feature[] = []
  for (const hit of hits) {
    if (!onMap(hit)) continue
    const color = colors[hit.kind as keyof NearbyColors]
    const at: LngLat = [hit.lon, hit.lat]
    const chosen = hit.id === selected
    const error = `${hit.lat},${hit.lon},${hit.position_error_m}`
    if (hit.position_error_m && (chosen || !errors.has(error))) {
      errors.add(error)
      features.push({
        type: "Feature",
        geometry: circlePolygon(at, hit.position_error_m),
        properties: {
          color,
          fillOpacity: chosen ? 0.12 : 0,
          lineWidth: chosen ? 2 : 1,
          dashed: true,
        },
      })
    }
    const sure = doubt(hit) === null
    dots.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: at },
      properties: {
        key: hit.id,
        color: sure ? color : colors.ring,
        radius: chosen ? 8 : 5,
        strokeColor: sure ? colors.ring : color,
        strokeWidth: chosen ? 3 : 2,
      },
    })
  }
  // The chosen one on top.
  dots.sort(
    (a, b) =>
      Number(a.properties?.key === selected) -
      Number(b.properties?.key === selected)
  )
  return { type: "FeatureCollection", features: [...features, ...dots] }
}
