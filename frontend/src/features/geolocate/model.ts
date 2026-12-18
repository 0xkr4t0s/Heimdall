// Geolocate workspace (UI-006, docs/13-geolocation.md §11): pure helpers over an investigation's
// clues, candidates and trail. Unit-tested; nothing here touches the DOM or the network.
import type { Feature, FeatureCollection, Polygon, Position } from "geojson"

import type { CandidateView, ClueView, StepView } from "@/api/gen/types.gen"

/** The closed list of clue types (13 §5.3), in the doc's order. */
export const CLUE_TYPES = [
  "script",
  "language",
  "text",
  "house_number_address",
  "phone_domain_currency",
  "driving_side",
  "road_marking",
  "road_surface",
  "bollard",
  "utility_pole",
  "street_sign",
  "traffic_light",
  "licence_plate",
  "vehicle",
  "architecture",
  "roof",
  "fence_wall",
  "vegetation",
  "crop_agriculture",
  "soil_terrain",
  "coastline_water",
  "mountain_skyline",
  "landmark",
  "brand_business",
  "infrastructure",
  "sun_shadow",
  "weather_season",
  "change_over_time",
  "clothing_people",
  "camera_media",
  "audio",
  "other",
] as const
export type ClueType = (typeof CLUE_TYPES)[number]

const LABEL_OVERRIDES: Record<string, string> = {
  text: "Readable text",
  house_number_address: "House number or address",
  phone_domain_currency: "Phone, domain or currency",
  crop_agriculture: "Crops and agriculture",
  soil_terrain: "Soil and terrain",
  coastline_water: "Coastline and water",
  mountain_skyline: "Mountains and skyline",
  brand_business: "Brand or business",
  sun_shadow: "Sun and shadows",
  weather_season: "Weather and season",
  clothing_people: "Clothing and people",
  camera_media: "Camera and media",
  fence_wall: "Fence or wall",
}

/** "road_marking" → "Road marking". */
export function label(id: string): string {
  const known = LABEL_OVERRIDES[id]
  if (known) return known
  const words = id.replaceAll("_", " ").replaceAll(".", " ")
  return words.charAt(0).toUpperCase() + words.slice(1)
}

export function evidenceUrl(sha256: string, caseId: string): string {
  return `/api/evidence/${sha256}/content?case_id=${encodeURIComponent(caseId)}`
}

// ---------- clue boxes ----------

/** A clue's region, normalised to the picture: [x0, y0, x1, y1] in 0…1. */
export type Bbox = [number, number, number, number]

/** The smallest side a drawn box may have, as a share of the picture. */
export const MIN_BOX = 0.01

const clamp01 = (v: number) => Math.min(1, Math.max(0, v))
const round4 = (v: number) => Math.round(v * 10_000) / 10_000

/** The box between two corners, clamped to the picture; null when it is too small to mean anything. */
export function boxBetween(
  a: { x: number; y: number },
  b: { x: number; y: number }
): Bbox | null {
  const x0 = round4(clamp01(Math.min(a.x, b.x)))
  const y0 = round4(clamp01(Math.min(a.y, b.y)))
  const x1 = round4(clamp01(Math.max(a.x, b.x)))
  const y1 = round4(clamp01(Math.max(a.y, b.y)))
  return x1 - x0 >= MIN_BOX && y1 - y0 >= MIN_BOX ? [x0, y0, x1, y1] : null
}

/** A box typed as percentages (left, top, right, bottom); null unless it is a real box in the picture. */
export function boxFromPercent(values: string[]): Bbox | null {
  if (values.length !== 4 || values.some((v) => v.trim() === "")) return null
  const n = values.map((v) => Number(v) / 100)
  if (n.some((v) => !Number.isFinite(v) || v < 0 || v > 1)) return null
  if (n[0] >= n[2] || n[1] >= n[3]) return null
  return boxBetween({ x: n[0], y: n[1] }, { x: n[2], y: n[3] })
}

export function boxToPercent(box: Bbox): string[] {
  return box.map((v) => String(Math.round(v * 1000) / 10))
}

export function isBbox(value: unknown): value is Bbox {
  return (
    Array.isArray(value) &&
    value.length === 4 &&
    value.every((v) => typeof v === "number")
  )
}

// ---------- geometry ----------

export type LngLat = [number, number]

const EARTH_RADIUS_M = 6_371_008.8
const rad = (d: number) => (d * Math.PI) / 180
const deg = (r: number) => (r * 180) / Math.PI

/** A circle of `radiusM` around a point, as a polygon the map can fill. */
export function circlePolygon(
  [lon, lat]: LngLat,
  radiusM: number,
  steps = 48
): Polygon {
  const d = radiusM / EARTH_RADIUS_M
  const lat1 = rad(lat)
  const ring: Position[] = []
  for (let i = 0; i < steps; i++) {
    const bearing = (2 * Math.PI * i) / steps
    const lat2 = Math.asin(
      Math.sin(lat1) * Math.cos(d) +
        Math.cos(lat1) * Math.sin(d) * Math.cos(bearing)
    )
    const lon2 =
      rad(lon) +
      Math.atan2(
        Math.sin(bearing) * Math.sin(d) * Math.cos(lat1),
        Math.cos(d) - Math.sin(lat1) * Math.sin(lat2)
      )
    ring.push([round6(((deg(lon2) + 540) % 360) - 180), round6(deg(lat2))])
  }
  ring.push(ring[0])
  return { type: "Polygon", coordinates: [ring] }
}

const round6 = (v: number) => Math.round(v * 1e6) / 1e6

/** Every position of a GeoJSON geometry (points, polygons and multipolygons). */
function positions(geom: unknown): LngLat[] {
  const out: LngLat[] = []
  const walk = (v: unknown) => {
    if (!Array.isArray(v)) return
    if (typeof v[0] === "number" && typeof v[1] === "number")
      out.push([v[0], v[1]])
    else v.forEach(walk)
  }
  walk((geom as { coordinates?: unknown } | null)?.coordinates)
  return out
}

/** [west, south, east, north] of a geometry, or null when it has no positions. */
export function boundsOf(
  geom: unknown
): [number, number, number, number] | null {
  const pts = positions(geom)
  if (!pts.length) return null
  let [w, s, e, n] = [pts[0][0], pts[0][1], pts[0][0], pts[0][1]]
  for (const [x, y] of pts) {
    w = Math.min(w, x)
    s = Math.min(s, y)
    e = Math.max(e, x)
    n = Math.max(n, y)
  }
  return [w, s, e, n]
}

/** Where a candidate sits: its point, or the middle of its area's bounds. */
export function centreOf(geom: unknown): LngLat | null {
  const b = boundsOf(geom)
  return b ? [(b[0] + b[2]) / 2, (b[1] + b[3]) / 2] : null
}

/** "48.85837, 2.29448": latitude first, as people write it. */
export function formatLatLon([lon, lat]: LngLat): string {
  return `${lat.toFixed(5)}, ${lon.toFixed(5)}`
}

export function formatDistance(m: number): string {
  return m >= 1000
    ? `${(m / 1000).toFixed(m >= 10_000 ? 0 : 1)} km`
    : `${Math.round(m)} m`
}

export type Parsed<T> = { ok: true; value: T } | { ok: false; error: string }

function parseLatLon(text: string): LngLat | null {
  const parts = text
    .trim()
    .split(/[\s,;]+/)
    .filter(Boolean)
  if (parts.length !== 2) return null
  const [lat, lon] = parts.map(Number)
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return null
  if (lat < -90 || lat > 90 || lon < -180 || lon > 180) return null
  return [lon, lat]
}

/** One "latitude, longitude" pair as typed or pasted. */
export function parsePoint(text: string): Parsed<LngLat> {
  const p = parseLatLon(text)
  return p
    ? { ok: true, value: p }
    : {
        ok: false,
        error: "Write latitude, then longitude, like 48.85837, 2.29448.",
      }
}

/** Corner points, one "latitude, longitude" per line, as a closed polygon. */
export function parseArea(text: string): Parsed<Polygon> {
  const lines = text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean)
  const pts: LngLat[] = []
  for (const [i, line] of lines.entries()) {
    const p = parseLatLon(line)
    if (!p)
      return {
        ok: false,
        error: `Line ${i + 1} isn't a latitude, longitude pair.`,
      }
    pts.push(p)
  }
  if (pts.length < 3)
    return { ok: false, error: "An area needs at least three corners." }
  return { ok: true, value: polygonOf(pts) }
}

export function polygonOf(points: LngLat[]): Polygon {
  return { type: "Polygon", coordinates: [[...points, points[0]]] }
}

export function formatPoints(points: LngLat[]): string {
  return points.map(formatLatLon).join("\n")
}

// ---------- map overlay ----------

/** Colours the workspace draws with, already resolved to rgb() from the theme tokens. */
export type OverlayColors = {
  proposed: string
  ai: string
  confirmed: string
  rejected: string
  eliminated: string
  within: string
  notWithin: string
  draft: string
  ring: string
}

export type CandidateStatus =
  "proposed" | "confirmed" | "rejected" | "eliminated"

export const CANDIDATE_STATUS: Record<string, string> = {
  proposed: "Proposed",
  confirmed: "Confirmed",
  rejected: "Rejected",
  eliminated: "Ruled out",
}

export function candidateColor(
  c: CandidateView,
  colors: OverlayColors
): string {
  if (c.status === "confirmed") return colors.confirmed
  if (c.status === "rejected") return colors.rejected
  if (c.status === "eliminated") return colors.eliminated
  return c.origin === "ai" ? colors.ai : colors.proposed
}

export type AreaConstraint = {
  clueId: string
  kind: "within" | "not_within"
  geometry: Polygon | GeoJSON.MultiPolygon
  summary: string
}

/** The areas that clues still in play (not rejected) say the picture is, or is not, inside. */
export function areaConstraints(clues: ClueView[]): AreaConstraint[] {
  const out: AreaConstraint[] = []
  for (const clue of clues) {
    if (clue.status === "rejected") continue
    for (const c of clue.constraints) {
      if (c.kind !== "within" && c.kind !== "not_within") continue
      const geometry = c.value as AreaConstraint["geometry"] | undefined
      if (geometry?.type !== "Polygon" && geometry?.type !== "MultiPolygon")
        continue
      out.push({
        clueId: clue.id,
        kind: c.kind,
        geometry,
        summary: clue.summary,
      })
    }
  }
  return out
}

export type Draft =
  | { tool: "candidate"; point: LngLat | null; radiusM: number | null }
  | { tool: "area"; points: LngLat[] }
  | null

/**
 * Everything the workspace puts on the map: constraint areas, candidates coloured by status (a
 * point with its uncertainty circle, or an area), the selected one ringed, and what is being drawn.
 */
export function buildOverlay(
  candidates: CandidateView[],
  clues: ClueView[],
  selectedId: string | null,
  colors: OverlayColors,
  draft: Draft = null
): FeatureCollection {
  const features: Feature[] = []
  for (const a of areaConstraints(clues)) {
    features.push({
      type: "Feature",
      geometry: a.geometry,
      properties: {
        kind: "constraint",
        clueId: a.clueId,
        color: a.kind === "within" ? colors.within : colors.notWithin,
        fillOpacity: a.kind === "within" ? 0.08 : 0.22,
        lineWidth: 1.5,
      },
    })
  }
  // Decided-against candidates first, so the ones still in play draw on top.
  const order = (c: CandidateView) =>
    c.status === "confirmed" ? 2 : c.status === "proposed" ? 1 : 0
  for (const c of [...candidates].sort((a, b) => order(a) - order(b))) {
    const color = candidateColor(c, colors)
    const selected = c.id === selectedId
    const quiet = c.status === "rejected" || c.status === "eliminated"
    const props = { kind: "candidate", candidateId: c.id, color }
    const geomType = (c.geom as { type?: string }).type
    if (geomType === "Point") {
      const point = centreOf(c.geom)
      if (!point) continue
      if (c.radius_m)
        features.push({
          type: "Feature",
          geometry: circlePolygon(point, c.radius_m),
          properties: {
            ...props,
            fillOpacity: quiet ? 0.04 : 0.14,
            lineWidth: 1,
          },
        })
      features.push({
        type: "Feature",
        geometry: { type: "Point", coordinates: point },
        properties: {
          ...props,
          radius: selected ? 8 : quiet ? 5 : 6.5,
          ...(selected ? { strokeColor: colors.ring, strokeWidth: 3 } : {}),
        },
      })
    } else if (geomType === "Polygon" || geomType === "MultiPolygon") {
      features.push({
        type: "Feature",
        geometry: c.geom as unknown as Polygon,
        properties: {
          ...props,
          fillOpacity: quiet ? 0.05 : 0.2,
          lineWidth: selected ? 3 : 1.5,
        },
      })
    }
  }
  if (draft?.tool === "candidate" && draft.point) {
    if (draft.radiusM)
      features.push({
        type: "Feature",
        geometry: circlePolygon(draft.point, draft.radiusM),
        properties: { kind: "draft", color: colors.draft, fillOpacity: 0.12 },
      })
    features.push({
      type: "Feature",
      geometry: { type: "Point", coordinates: draft.point },
      properties: {
        kind: "draft",
        color: colors.draft,
        radius: 7,
        strokeColor: colors.ring,
        strokeWidth: 3,
      },
    })
  }
  if (draft?.tool === "area") {
    const pts = draft.points
    if (pts.length >= 3)
      features.push({
        type: "Feature",
        geometry: polygonOf(pts),
        properties: {
          kind: "draft",
          color: colors.draft,
          fillOpacity: 0.15,
          lineWidth: 2,
        },
      })
    else if (pts.length === 2)
      features.push({
        type: "Feature",
        geometry: { type: "LineString", coordinates: pts },
        properties: { kind: "draft", color: colors.draft, lineWidth: 2 },
      })
    for (const p of pts)
      features.push({
        type: "Feature",
        geometry: { type: "Point", coordinates: p },
        properties: { kind: "draft", color: colors.draft, radius: 4 },
      })
  }
  return { type: "FeatureCollection", features }
}

/** Candidates in the order the operator checks them: confirmed, then ranked proposals, then the rest. */
export function sortCandidates(candidates: CandidateView[]): CandidateView[] {
  const group = (c: CandidateView) =>
    c.status === "confirmed" ? 0 : c.status === "proposed" ? 1 : 2
  return [...candidates].sort(
    (a, b) =>
      group(a) - group(b) ||
      (a.rank ?? Number.MAX_SAFE_INTEGER) -
        (b.rank ?? Number.MAX_SAFE_INTEGER) ||
      a.created_at.localeCompare(b.created_at)
  )
}

export function candidateName(c: CandidateView): string {
  if (c.label) return c.label
  const centre = centreOf(c.geom)
  return centre ? formatLatLon(centre) : "Candidate"
}

export function clueName(clue: ClueView): string {
  if (clue.summary) return clue.summary
  const text = clue.value.text
  return typeof text === "string" && text ? text : label(clue.type)
}

// ---------- trail ----------

export type TrailEntry = {
  /** Who or what acted: "You", "Agent", "Tool", "Solver". */
  actor: string
  title: string
  detail?: string
}

const STEP_ACTOR: Record<string, string> = {
  operator: "You",
  triage: "Agent",
  round: "Agent",
  tool_call: "Tool",
  tool_result: "Tool",
  solver: "Solver",
}

const str = (v: unknown): string | undefined =>
  typeof v === "string" && v ? v : undefined

/** One trail step as a line a person reads (13 §11). Unknown shapes fall back to the step kind. */
export function describeStep(
  step: StepView,
  names: { clue: (id: string) => string; candidate: (id: string) => string }
): TrailEntry {
  const p = step.payload
  const actor = STEP_ACTOR[step.kind] ?? label(step.kind)
  if (step.kind !== "operator") {
    const detail =
      str(p.reasoning) ?? str(p.summary) ?? str(p.message) ?? str(p.text)
    const tool = str(p.tool) ?? str(p.adapter)
    const titles: Record<string, string> = {
      triage: "First look",
      round: typeof p.round === "number" ? `Round ${p.round}` : "Round",
      tool_call: tool ? `Asked for ${tool}` : "Asked for a tool",
      tool_result: tool ? `Result from ${tool}` : "Tool result",
      solver: "Candidates re-ranked",
    }
    return { actor, title: titles[step.kind] ?? label(step.kind), detail }
  }
  const ids = (key: string) =>
    Array.isArray(p[key]) ? (p[key] as unknown[]).map(String) : []
  switch (p.action) {
    case "open":
      return { actor, title: "Opened the investigation" }
    case "update": {
      const changed = Object.keys(p).filter((k) => k !== "action")
      if (p.status === "closed")
        return { actor, title: "Closed the investigation" }
      if (p.status === "open")
        return { actor, title: "Reopened the investigation" }
      return {
        actor,
        title: `Changed ${changed.map((k) => k.replaceAll("_", " ")).join(", ") || "settings"}`,
      }
    }
    case "feedback":
      return { actor, title: "Note for the next round", detail: str(p.text) }
    case "clue.add":
      return {
        actor,
        title: "Added a clue",
        detail: ids("clue_ids").map(names.clue).join("; ") || undefined,
      }
    case "clue.accept":
      return {
        actor,
        title: "Accepted a clue",
        detail: names.clue(String(p.clue_id)),
      }
    case "clue.reject":
      return {
        actor,
        title: "Rejected a clue",
        detail: names.clue(String(p.clue_id)),
      }
    case "candidate.add":
      return {
        actor,
        title: "Added a candidate",
        detail:
          ids("candidate_ids").map(names.candidate).join("; ") || undefined,
      }
    case "candidate.confirm":
      return {
        actor,
        title: "Confirmed the location",
        detail:
          typeof p.latitude === "number" && typeof p.longitude === "number"
            ? formatLatLon([p.longitude, p.latitude])
            : names.candidate(String(p.candidate_id)),
      }
    case "candidate.reject":
      return {
        actor,
        title: "Rejected a candidate",
        detail: [names.candidate(String(p.candidate_id)), str(p.reason)]
          .filter(Boolean)
          .join(": "),
      }
    default:
      return { actor, title: label(String(p.action ?? "Step")) }
  }
}

/** Jobs the trail refers to, newest first: their event streams carry the `geoint` events (07 §4). */
export function trailJobIds(steps: StepView[], limit = 4): string[] {
  const seen = new Set<string>()
  for (let i = steps.length - 1; i >= 0 && seen.size < limit; i--) {
    const id = steps[i].job_id
    if (id) seen.add(id)
  }
  return [...seen]
}

export const INVESTIGATION_STATUS: Record<string, string> = {
  open: "Open",
  running: "Agent running",
  waiting: "Waiting for you",
  confirmed: "Confirmed",
  closed: "Closed",
}

export const SUBJECT_KIND: Record<string, string> = {
  image: "Image",
  frame: "Video frame",
  video: "Video",
}

/** "3 of 8" for one budget line; the limit may be missing on an old investigation. */
export function budgetLine(used: unknown, max: unknown): string {
  const u = typeof used === "number" ? used : 0
  return typeof max === "number"
    ? `${u.toLocaleString("en")} of ${max.toLocaleString("en")}`
    : u.toLocaleString("en")
}
