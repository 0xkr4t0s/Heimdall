// Geolocate workspace (UI-006, docs/13-geolocation.md §11): pure helpers over an investigation's
// clues, candidates and trail. Unit-tested; nothing here touches the DOM or the network.
import type { Feature, FeatureCollection, Polygon, Position } from "geojson"

import type {
  CandidateView,
  ClueView,
  EvidenceOut,
  InvestigationView,
  StepView,
  Wait,
} from "@/api/gen/types.gen"
import { MARK_LABEL, type MarkState } from "@/components/state-mark"
import type { Transcript } from "@/features/jobs/results/language-prompt"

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

/** What the operator can say about a clue on the check screen (UI-008). */
export const VERDICTS = ["same", "different", "cant_tell"] as const
export type Verdict = (typeof VERDICTS)[number]

export const VERDICT_LABEL: Record<Verdict, string> = {
  same: "Same",
  different: "Different",
  cant_tell: "Can't tell",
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
  notChecked: string
  checked: string
  ruledOut: string
  draft: string
  ring: string
  space: string
  hits: string
  sun: string
  street: string
}

export type CandidateStatus =
  "proposed" | "confirmed" | "rejected" | "eliminated"

/** The mark of a clue's or a candidate's status (12 §6), whoever proposed it. */
export function markOf(status: string): Exclude<MarkState, "needs_you"> {
  if (status === "accepted" || status === "confirmed") return "checked"
  if (status === "rejected" || status === "eliminated") return "ruled_out"
  return "not_checked"
}

const markColor = (
  mark: Exclude<MarkState, "needs_you">,
  colors: OverlayColors
): string =>
  ({
    checked: colors.checked,
    not_checked: colors.notChecked,
    ruled_out: colors.ruledOut,
  })[mark]

export type AreaConstraint = {
  clueId: string
  status: string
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
        status: clue.status,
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
 * Everything the workspace puts on the map: the tool layers, constraint areas, candidates with the
 * mark of their state (a point with its uncertainty circle, or an area), the selected one larger, and
 * what is being drawn. An outline is dashed until the operator has checked what it stands for; an
 * area the picture can't be in is hatched.
 */
export function buildOverlay(
  candidates: CandidateView[],
  clues: ClueView[],
  selectedId: string | null,
  colors: OverlayColors,
  draft: Draft = null,
  under: Feature[] = []
): FeatureCollection {
  const features: Feature[] = [...under]
  for (const a of areaConstraints(clues)) {
    const mark = markOf(a.status)
    features.push({
      type: "Feature",
      geometry: a.geometry,
      properties: {
        kind: "constraint",
        clueId: a.clueId,
        color: markColor(mark, colors),
        fillOpacity: a.kind === "within" ? 0.08 : 0.04,
        ...(a.kind === "not_within" ? { hatch: true } : {}),
        dashed: mark === "not_checked",
        lineWidth: 1.5,
      },
    })
  }
  // Decided-against candidates first, so the ones still in play draw on top.
  const order = (c: CandidateView) =>
    c.status === "confirmed" ? 2 : c.status === "proposed" ? 1 : 0
  for (const c of [...candidates].sort((a, b) => order(a) - order(b))) {
    const mark = markOf(c.status)
    const selected = c.id === selectedId
    const quiet = mark === "ruled_out"
    const props = {
      kind: "candidate",
      candidateId: c.id,
      color: markColor(mark, colors),
    }
    const dashed = mark === "not_checked"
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
            lineWidth: 1.5,
            dashed,
          },
        })
      features.push({
        type: "Feature",
        geometry: { type: "Point", coordinates: point },
        properties: {
          ...props,
          mark,
          selected,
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
          dashed,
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

/** Ruled out or rejected: kept for the record, out of the shortlist. */
export function isOut(c: CandidateView): boolean {
  return c.status === "eliminated" || c.status === "rejected"
}

/** The clue and the kind of constraint in "<clue id>#<position>:<kind>" (13 §4.1). */
export function eliminatedBy(ref: string): { clueId: string; kind: string } {
  const [clueId, rest = ""] = ref.split("#", 2)
  return { clueId, kind: rest.split(":", 2)[1] ?? "" }
}

/** Why a constraint of this kind rules a place out, in words. */
const CONSTRAINT_NAME: Record<string, string> = {
  country_in: "not in the countries it allows",
  country_not_in: "in a country it excludes",
  within: "outside its area",
  not_within: "inside the area it excludes",
  lat_band: "outside its latitudes",
  biome: "wrong kind of landscape",
  near_feature: "too far from the feature it names",
  sun: "the sun doesn't fit",
  driving_side: "wrong side of the road",
  time_range: "the time doesn't fit",
  viewpoint: "not visible from there",
}

export function constraintName(kind: string): string {
  return CONSTRAINT_NAME[kind] ?? (kind ? label(kind).toLowerCase() : "")
}

const SCORE_PART: Record<string, string> = {
  support: "Clues for it",
  contradict: "Clues against it",
  soft_constraints: "Softer hints it breaks",
  confidence: "Proposer's confidence",
  challenge: "Challenge pass",
  prior: "Learned prior",
}

/**
 * The top of the score's scale: what a place would score if every clue that stands spoke for it and
 * its proposer were certain (13 §4.1). It doesn't depend on the other candidates, so a bar drawn
 * against it says how good a place is, not only that it is the best one.
 */
export function topScore(clues: ClueView[]): number {
  return clues.reduce(
    (sum, c) =>
      c.status === "rejected"
        ? sum
        : sum + (c.status === "accepted" ? 1 : 0.5 * c.confidence),
    1
  )
}

/** What the score is made of, without the parts that add nothing. */
export function scoreParts(
  c: CandidateView
): { name: string; value: number }[] {
  return Object.entries(c.score_parts).flatMap(([key, value]) =>
    typeof value === "number" && value !== 0
      ? [{ name: SCORE_PART[key] ?? label(key), value }]
      : []
  )
}

export type Lead = { url: string; title: string; sha256: string | null }

/** The web page a lead candidate came from (GEO-023), when it is one. */
export function leadOf(c: CandidateView): Lead | null {
  const url = c.ai_meta?.lead
  if (typeof url !== "string" || !url) return null
  const title = c.ai_meta?.lead_title
  const sha = c.ai_meta?.lead_evidence
  return {
    url,
    title: typeof title === "string" && title ? title : url,
    sha256: typeof sha === "string" && sha ? sha : null,
  }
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

// ---------- a video's frames (GEO-019) ----------

/** A frame of the subject, opened by the agent or by hand. */
export type VideoFrame = {
  sha256: string
  /** Seconds from the start of the video; null when nothing says. */
  atS: number | null
  /** How many clues that aren't rejected were read on it. */
  clues: number
}

/** The moment of the video a clue belongs to, in seconds. */
export function clueMoment(clue: ClueView): number | null {
  const at = clue.value.at_s
  return typeof at === "number" && Number.isFinite(at) && at >= 0 ? at : null
}

/** The transcript a tool's step brought, for its question about the language (AI-019). */
export function stepTranscript(step: StepView): Transcript | null {
  if (step.kind !== "tool_result" || step.payload.tool !== "media_transcribe")
    return null
  const found = records(step.payload.results)[0]?.payload as
    Partial<Transcript> | undefined
  // A long result reaches the trail as cut text.
  return found?.media_sha256 && Array.isArray(found.language_models)
    ? (found as Transcript)
    : null
}

/** The single frames of the video that the trail opened or a clue was read on, in the video's order. */
export function videoFrames(
  video: string,
  steps: StepView[],
  clues: ClueView[]
): VideoFrame[] {
  const at = new Map<string, number | null>()
  for (const { kind, payload: p } of steps) {
    if (kind !== "tool_result") continue
    const input = (p.input ?? {}) as Record<string, unknown>
    for (const result of records(p.results)) {
      const r = (result.payload ?? {}) as Record<string, unknown>
      // media_watch saves a single frame at full size, and more of them as one sheet.
      const [sha, time] =
        p.tool === "media_watch" &&
        input.frames === 1 &&
        r.media_sha256 === video
          ? [str(r.sheet_sha256), list(r.times_s)[0]]
          : p.tool === "media_keyframes" && r.video_sha256 === video
            ? [str(r.sha256), r.timestamp_s]
            : []
      if (sha) at.set(sha, typeof time === "number" ? time : null)
    }
  }
  const count = new Map<string, number>()
  for (const clue of clues) {
    const sha = clue.frame_sha256
    if (!sha) continue
    if (at.get(sha) == null) at.set(sha, clueMoment(clue))
    if (clue.status !== "rejected") count.set(sha, (count.get(sha) ?? 0) + 1)
  }
  return [...at]
    .map(([sha256, atS]) => ({ sha256, atS, clues: count.get(sha256) ?? 0 }))
    .sort((a, b) => (a.atS ?? Infinity) - (b.atS ?? Infinity) || 0)
}

/** The pictures cut straight from the video that are still evidence: what a bundle takes as its frame. */
export function framesOf(evidence: EvidenceOut[], video: string): Set<string> {
  return new Set(
    evidence
      .filter(
        (e) => e.derived_from_sha256 === video && e.mime.startsWith("image/")
      )
      .map((e) => e.sha256)
  )
}

// ---------- trail ----------

export type TrailEntry = {
  /** Who or what acted: "You", "Agent", "Tool", "Solver". */
  actor: string
  title: string
  detail?: string
  /** Shorter facts under the detail, one line each. */
  notes?: string[]
  /** Something went wrong, or was refused. */
  failed?: boolean
}

export type TrailNames = {
  clue: (id: string) => string
  candidate: (id: string) => string
  tool: (id: string) => string
}

const STEP_ACTOR: Record<string, string> = {
  operator: "You",
  triage: "Agent",
  round: "Agent",
  runtime: "Agent",
  tool_call: "Tool",
  tool_result: "Tool",
  solver: "Solver",
}

const AI_STEPS = new Set(["triage", "round"])

const str = (v: unknown): string | undefined =>
  typeof v === "string" && v ? v : undefined
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : [])
const records = (v: unknown): Record<string, unknown>[] =>
  list(v).filter(
    (x): x is Record<string, unknown> => typeof x === "object" && x !== null
  )
const count = (n: number, one: string, many = `${one}s`) =>
  `${n.toLocaleString("en")} ${n === 1 ? one : many}`

/** The round a step belongs to, when it says so (the scripted demo agent calls it `n`). */
export function stepRound(step: StepView): number | null {
  const p = step.payload
  const n = p.round ?? (AI_STEPS.has(step.kind) ? p.n : undefined)
  return typeof n === "number" ? n : null
}

function describeRound(step: StepView): TrailEntry {
  const p = step.payload
  const added = [
    [list(p.clue_ids).length, "clue"],
    [list(p.candidate_ids).length, "candidate"],
    [list(p.tool_calls).length, "tool call"],
  ] as const
  const said = added.flatMap(([n, one]) => (n ? [count(n, one)] : []))
  const skills = list(p.skills_loaded).map(String)
  const dropped = records(p.dropped)
  return {
    actor: "Agent",
    title:
      step.kind === "triage"
        ? "First look"
        : `Round ${stepRound(step) ?? ""}`.trim(),
    detail: str(p.reasoning) ?? str(p.note),
    notes: [
      ...(said.length ? [`Added ${said.join(", ")}`] : []),
      ...(skills.length
        ? [`Skills used: ${skills.map((s) => label(s)).join(", ")}`]
        : []),
      ...(str(p.done) ? [`Finished: ${str(p.done)}`] : []),
      ...(dropped.length
        ? [
            `Left out ${count(dropped.length, "item")}: ${dropped
              .slice(0, 3)
              .map((d) => str(d.why) ?? str(d.what) ?? "no reason given")
              .join("; ")}${dropped.length > 3 ? "…" : ""}`,
          ]
        : []),
    ],
  }
}

const RESULT_TITLE: Record<string, (tool: string) => string> = {
  succeeded: (tool) => `Result from ${tool}`,
  failed: (tool) => `${tool} failed`,
  cancelled: (tool) => `${tool} was cancelled`,
  refused: (tool) => `${tool} wasn't run`,
}

function describeResult(step: StepView, names: TrailNames): TrailEntry {
  const p = step.payload
  const tool = names.tool(str(p.tool) ?? str(p.adapter) ?? "a tool")
  if ("solver" in p)
    return {
      actor: "Agent",
      title: `Used what ${tool} found`,
      detail: str(p.summary),
    }
  const status = str(p.status) ?? "succeeded"
  const total = typeof p.results_total === "number" ? p.results_total : 0
  const summary = str(p.summary)
  return {
    actor: "Tool",
    title: (RESULT_TITLE[status] ?? RESULT_TITLE.succeeded)(tool),
    detail: status === "succeeded" ? summary : (str(p.detail) ?? summary),
    notes:
      status === "succeeded" && !summary ? [count(total, "result")] : undefined,
    failed: status === "failed",
  }
}

function describeSolver(step: StepView, names: TrailNames): TrailEntry {
  const p = step.payload
  const out = new Set(list(p.newly_eliminated).map(String))
  const eliminated = records(p.eliminated).filter((e) => out.has(String(e.id)))
  const restored = list(p.restored).map(String)
  const conflicts = records(p.conflicts)
  return {
    actor: "Solver",
    title: "Candidates re-ranked",
    detail: str(p.text),
    notes: [
      ...eliminated
        .slice(0, 5)
        .map(
          (e) =>
            `Ruled out ${names.candidate(String(e.id))}: ${constraintName(String(e.kind))} (${names.clue(String(e.clue_id))})`
        ),
      ...(eliminated.length > 5
        ? [`…and ${eliminated.length - 5} more ruled out`]
        : []),
      ...(restored.length
        ? [`Back in play: ${restored.map(names.candidate).join("; ")}`]
        : []),
      ...conflicts.map((c) => {
        const clue = (ref: unknown) =>
          names.clue(eliminatedBy(String(ref)).clueId)
        return `These can't both hold: ${clue(c.a)}; ${clue(c.b)}`
      }),
    ],
  }
}

const WAITING: Record<string, string> = {
  step: "Waits for you after the round",
  done: "Finished: the shortlist is yours to check",
  paused: "Paused",
  outside_tools: "Asks to use outside tools",
  private_values: "Asks before it sends private details of the case",
  "budget.rounds": "Stopped: no rounds left",
  "budget.tool_calls": "Stopped: no tool calls left",
  "budget.input_tokens": "Stopped: no input tokens left",
  "budget.usd": "Stopped by the budget in dollars",
  "budget.minutes": "Stopped by the budget in minutes",
  round_failed: "Stopped after a failed round",
}

function describeRuntime(step: StepView, names: TrailNames): TrailEntry {
  const p = step.payload
  const actor = "Agent"
  switch (p.event) {
    case "waiting":
      return {
        actor,
        title: WAITING[String(p.reason)] ?? "Waits for you",
        detail: str(p.detail),
        notes: records(p.calls).map((c) =>
          [
            names.tool(String(c.tool)),
            p.reason === "private_values"
              ? records(c.private)
                  .map((v) =>
                    v.kind === "evidence"
                      ? "a file of the case that isn't part of this investigation"
                      : str(v.value)
                  )
                  .filter(Boolean)
                  .join(", ")
              : str(c.reason),
          ]
            .filter(Boolean)
            .join(": ")
        ),
      }
    case "outside_read": {
      const tool = names.tool(String(p.tool))
      if (p.failed)
        return {
          actor,
          title: `Couldn't read what ${tool} found`,
          detail: "Nothing of it was passed on to the agent",
          failed: true,
        }
      const withheld = Number(p.withheld ?? 0)
      return {
        actor,
        title: `Read what ${tool} found`,
        detail: `Quoted from ${Number(p.quoted ?? 0)} of ${Number(p.texts ?? 0)} texts`,
        notes: withheld
          ? [
              `Held back ${withheld} ${withheld === 1 ? "text that gives" : "texts that give"} the agent instructions`,
            ]
          : undefined,
      }
    }
    case "round_failed":
      return {
        actor,
        title: `Round ${stepRound(step) ?? ""} failed`.replace("  ", " "),
        detail: str(p.error),
        failed: true,
      }
    case "stopped":
      return { actor, title: "Stopped", detail: str(p.reason) }
    case "overview":
      return {
        actor,
        title: "Looks through the video first",
        detail: "Asked for a sheet of its frames and what is said in it",
      }
    case "leads":
      return {
        actor,
        title: "Followed leads from web pages",
        notes: records(p.leads).map((l) =>
          [str(l.place), str(l.outcome), str(l.title) ?? str(l.page)]
            .filter(Boolean)
            .join(": ")
        ),
      }
    case "challenge": {
      const about = names.candidate(String(p.candidate_id))
      if (str(p.error))
        return {
          actor,
          title: `Couldn't challenge ${about}`,
          detail: str(p.error),
          failed: true,
        }
      const against = records(p.contradictions)
      return {
        actor,
        title: `Challenged ${about}`,
        detail: str(p.assessment),
        notes: against.length
          ? against.map((c) =>
              [label(str(c.severity) ?? "weak"), str(c.text)]
                .filter(Boolean)
                .join(": ")
            )
          : ["Found nothing that speaks against it"],
      }
    }
    default:
      return {
        actor,
        title: label(str(p.event) ?? "runtime"),
        detail: str(p.detail) ?? str(p.message),
      }
  }
}

/** One trail step as a line a person reads (13 §11). Unknown shapes fall back to the step kind. */
export function describeStep(step: StepView, names: TrailNames): TrailEntry {
  const p = step.payload
  const actor = STEP_ACTOR[step.kind] ?? label(step.kind)
  switch (step.kind) {
    case "operator":
      return describeOperator(step, names)
    case "triage":
    case "round":
      return describeRound(step)
    case "tool_call": {
      const tool = str(p.tool) ?? str(p.adapter)
      return {
        actor,
        title: tool ? `Started ${names.tool(tool)}` : "Started a tool",
        detail: str(p.reason),
      }
    }
    case "tool_result":
      return describeResult(step, names)
    case "solver":
      return describeSolver(step, names)
    case "runtime":
      return describeRuntime(step, names)
    default:
      return {
        actor,
        title: label(step.kind),
        detail: str(p.summary) ?? str(p.message) ?? str(p.text),
      }
  }
}

const AGENT_ACTION: Record<string, string> = {
  "session.budget": "Changed the session's budget",
  "session.end": "Ended the session",
  "agent.start": "Started the agent",
  "agent.next": "Asked for one more round",
  "agent.pause": "Paused the agent",
  "agent.resume": "Let the agent go on",
  "agent.cancel": "Stopped the agent",
  "outside_tools.allow": "Allowed outside tools",
  "outside_tools.withdraw": "Withdrew outside tools",
  "private.release": "Let private details of the case go out",
}

function describeOperator(step: StepView, names: TrailNames): TrailEntry {
  const p = step.payload
  const actor = "You"
  const ids = (key: string) => list(p[key]).map(String)
  const known = AGENT_ACTION[String(p.action)]
  if (known)
    return {
      actor,
      title: known,
      detail:
        p.outside_tools === "declined"
          ? "Without outside tools"
          : p.not_sent
            ? "Without sending the private details"
            : p.action === "private.release"
              ? records(p.calls)
                  .map((c) => names.tool(String(c.tool)))
                  .join(", ")
              : undefined,
    }
  switch (p.action) {
    case "open":
      return { actor, title: "Opened the investigation" }
    case "update": {
      const changed = Object.keys(p).filter((k) => k !== "action")
      if (p.status === "closed")
        return { actor, title: "Closed the investigation" }
      if (p.status === "open")
        return { actor, title: "Reopened the investigation" }
      if (str(p.mode))
        return {
          actor,
          title: `Switched to ${p.mode === "step" ? "step mode" : "autopilot"}`,
        }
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
        notes: [
          ...(str(p.note) ? [`Note: ${str(p.note)}`] : []),
          ...VERDICTS.flatMap((v) => {
            const marked = records(p.marks).filter((m) => m.verdict === v)
            const clues = marked.map((m) => names.clue(String(m.clue_id)))
            return clues.length
              ? [`${VERDICT_LABEL[v]}: ${clues.join("; ")}`]
              : []
          }),
          ...(list(p.bundle).length ? ["Verification bundle saved"] : []),
        ],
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

export type StepEvidence = {
  sha256: string
  mime: string
  /** What it is, where the step says so. */
  name?: string
}

/** The evidence a step saved: a tool's captures, or the bundle of a confirmed location. */
export function stepEvidence(step: StepView): StepEvidence[] {
  const p = step.payload
  const bundle = records(p.bundle)
  const items = bundle.length
    ? [
        {
          sha256: p.evidence_sha256,
          mime: "application/json",
          role: "manifest",
        },
        ...bundle,
      ]
    : records(p.evidence)
  return items.flatMap((e) =>
    str(e.sha256)
      ? [
          {
            sha256: str(e.sha256)!,
            mime: str(e.mime) ?? "",
            ...(str(e.role) ? { name: label(str(e.role)!) } : {}),
          },
        ]
      : []
  )
}

export type ReferencePicture = StepEvidence & { from: string }

/** Pictures the tools brought in, newest first: what a confirmed place is usually compared with. */
export function toolPictures(
  steps: StepView[],
  subject: string,
  tool: (id: string) => string
): ReferencePicture[] {
  const out = new Map<string, ReferencePicture>()
  for (let i = steps.length - 1; i >= 0; i--) {
    const step = steps[i]
    if (step.kind !== "tool_result") continue
    for (const e of stepEvidence(step))
      if (
        e.mime.startsWith("image/") &&
        e.sha256 !== subject &&
        !out.has(e.sha256)
      )
        out.set(e.sha256, { ...e, from: tool(String(step.payload.tool)) })
  }
  return [...out.values()]
}

/**
 * The subject and every file made from the same picture: its crops, their crops, and for a subject
 * that is itself a crop, the picture it was cut from. They can't show that a place matches. The
 * climb stops at a video, so other frames of the subject's video aren't in it.
 */
export function sameSource(
  evidence: EvidenceOut[],
  subject: string
): Set<string> {
  const byHash = new Map(evidence.map((e) => [e.sha256, e]))
  const found = new Set([subject])
  for (let at = byHash.get(subject); at?.derived_from_sha256;) {
    const parent = byHash.get(at.derived_from_sha256)
    if (!parent?.mime.startsWith("image/") || found.has(parent.sha256)) break
    found.add(parent.sha256)
    at = parent
  }
  // A set visits what is added while it is walked, so this reaches files made from made files.
  for (const sha of found)
    for (const e of evidence)
      if (e.derived_from_sha256 === sha) found.add(e.sha256)
  return found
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

const INVESTIGATION_STATUS: Record<string, string> = {
  open: "Open",
  running: "Agent running",
  waiting: "Waiting for you",
  confirmed: MARK_LABEL.checked,
  closed: "Closed",
}

/** Reasons the recorded API doesn't know: a session's budgets (AI-012), and calls that would send
 * something of the case (AI-013). */
export type WaitReason =
  Wait["reason"] | "budget.usd" | "budget.minutes" | "private_values"

/** What a waiting investigation waits for (UI-009); the agent bar has the whole sentence. */
const WAITING_FOR: Record<WaitReason, string> = {
  done: "Ready to check",
  step: "Round ready to check",
  outside_tools: "Needs an answer",
  private_values: "Needs an answer",
  "budget.rounds": "Out of budget",
  "budget.tool_calls": "Out of budget",
  "budget.input_tokens": "Out of budget",
  "budget.usd": "Out of budget",
  "budget.minutes": "Out of budget",
  paused: "Paused",
  round_failed: "Round failed",
}

/** Nothing moves until the operator acts. An agent the operator paused isn't asking for anything. */
export function needsYou(
  inv: Pick<InvestigationView, "status" | "agent">
): boolean {
  return inv.status === "waiting" && inv.agent?.wait?.reason !== "paused"
}

/** An investigation's status in words. */
export function statusText(
  inv: Pick<InvestigationView, "status" | "agent">
): string {
  const reason = inv.status === "waiting" ? inv.agent?.wait?.reason : undefined
  return (
    (reason && WAITING_FOR[reason]) ??
    INVESTIGATION_STATUS[inv.status] ??
    inv.status
  )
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
