import type { JobOut, ResultOut } from "@/api/gen/types.gen"

// Satellite pictures over time (GEO-005, adapters `geo_satellite_history` and `geo_compare`) and the
// scenes a `geo_cdse` search found: pure helpers, unit-tested.

export const HISTORY_ADAPTER = "geo_satellite_history"
export const COMPARE_ADAPTER = "geo_compare"
export const SCENES_ADAPTER = "geo_cdse"

/** The most pictures one history draws (`MAX_PICTURES` in the adapter). */
export const MAX_PICTURES = 6

const runs = (job: JobOut, adapter: string) =>
  job.runs.some((r) => r.adapter === adapter)

export type SatelliteJob = "history" | "comparison" | "scenes"

/** Which satellite page a job has; null for every other job. */
export function satelliteJob(job: JobOut): SatelliteJob | null {
  if (job.recipe === "nearby") return null // scenes are a part of what it found (GEO-030)
  if (runs(job, HISTORY_ADAPTER)) return "history"
  if (runs(job, COMPARE_ADAPTER)) return "comparison"
  if (runs(job, SCENES_ADAPTER) && job.input.mode !== "render") return "scenes"
  return null
}

export const SATELLITE_TITLE: Record<SatelliteJob, string> = {
  history: "Satellite pictures over time",
  comparison: "Before and after",
  scenes: "Satellite scenes",
}

// ---- pictures ----

/** One picture from above, as the swipe view needs it. */
export type Picture = {
  sha256: string
  scene_id: string
  acquired_at: string
  style: string
  resolution_m: number
  credit: string
  /** Percent of the whole scene; null for radar and where it isn't known. */
  cloud_cover: number | null
  /** The share of the picture that has data, 0 to 1. */
  data_share: number | null
}

export type History = { pictures: Picture[]; width: number; height: number }

type SentinelRender = Omit<Picture, "acquired_at"> & {
  acquired_at: string | null
  width: number
  height: number
}

/** A history's pictures, oldest first, each once. All of them are on one frame. */
export function historyOf(results: ResultOut[]): History | null {
  const bySha = new Map<string, Picture & { width: number; height: number }>()
  for (const r of results) {
    if (r.kind !== "SentinelRender") continue
    const picture = r.payload as unknown as SentinelRender
    if (picture.acquired_at)
      bySha.set(picture.sha256, {
        ...picture,
        acquired_at: picture.acquired_at,
      })
  }
  const pictures = [...bySha.values()].sort(byTime)
  const [first] = pictures
  return first ? { pictures, width: first.width, height: first.height } : null
}

const byTime = (a: { acquired_at: string }, b: { acquired_at: string }) =>
  Date.parse(a.acquired_at) - Date.parse(b.acquired_at)

export type Pair = { before: Picture; after: Picture }

/** The pictures to compare: the chosen ones, else the oldest and the newest. "After" is always
 * later than "before". */
export function pairOf(
  pictures: Picture[],
  before: string | null,
  after: string | null
): Pair | null {
  if (pictures.length < 2) return null
  const last = pictures.length - 1
  const at = (sha: string | null) => pictures.findIndex((p) => p.sha256 === sha)
  const first = Math.min(Math.max(at(before), 0), last - 1)
  const second = at(after)
  return {
    before: pictures[first],
    after: pictures[second > first ? second : last],
  }
}

export type Comparison = {
  sha256: string
  before: Picture
  after: Picture
  days_apart: number
  layout: { picture_width: number; picture_height: number }
}

/** The saved comparison of a `geo_compare` job. */
export function comparisonOf(results: ResultOut[]): Comparison | null {
  const found = results.findLast((r) => r.kind === "SatelliteComparison")
  if (!found) return null
  const saved = found.payload as unknown as Comparison
  // The comparison keeps what its picture says; cloud and coverage stay with the history.
  const side = (p: Picture): Picture => ({
    ...p,
    cloud_cover: null,
    data_share: null,
  })
  return { ...saved, before: side(saved.before), after: side(saved.after) }
}

// ---- what changed ----

export type FoundChange = {
  what: string
  before: string
  after: string
  /** Left, top, right, bottom as fractions of either picture. */
  box: [number, number, number, number]
  /** Width and height on the ground, metres. */
  size_m: [number, number]
}

/** What a model made of two pictures (`ai_scene_change`, docs/13 §6.10). */
export type SceneChange = {
  verdict: "changed" | "no_visible_change" | "cant_tell"
  /** Why the verdict isn't the model's own. */
  verdict_note: string | null
  summary: string
  changes: FoundChange[]
  not_counted: string[]
  /** The share of the place that can't be compared, 0 to 1. */
  hidden_share: number
  before: { sha256: string }
  after: { sha256: string }
  model: string | null
}

export const VERDICT: Record<SceneChange["verdict"], string> = {
  changed: "Something changed",
  no_visible_change: "No visible change",
  cant_tell: "Can't tell what changed",
}

export function sceneChangeOf(results: ResultOut[]): SceneChange | null {
  const found = results.findLast((r) => r.kind === "SceneChange")
  return found ? (found.payload as unknown as SceneChange) : null
}

const metres = (m: number) =>
  m >= 1000 ? `${(m / 1000).toFixed(1)} km` : `${Math.round(m)} m`

export const groundSize = ([width, height]: FoundChange["size_m"]) =>
  `${metres(width)} by ${metres(height)}`

// ---- scenes ----

export type Scene = {
  id: string
  collection: "sentinel-1-grd" | "sentinel-2-l2a"
  platform: string | null
  acquired_at: string | null
  cloud_cover: number | null
  /** The share of the search area the scene covers, 0 to 1. */
  coverage: number | null
}

/** The scenes a search found, newest first. A pass over the area comes as several squares taken at
 * the same moment, and drawing one draws them all, so each pass is listed once. */
export function scenesOf(results: ResultOut[]): Scene[] {
  const passes = new Map<string, Scene>()
  for (const r of results) {
    if (r.kind !== "SentinelScene") continue
    const scene = r.payload as unknown as Scene
    const pass = scene.acquired_at
      ? `${scene.collection} ${scene.platform} ${scene.acquired_at}`
      : scene.id
    const known = passes.get(pass)
    if (!known || (scene.coverage ?? 0) > (known.coverage ?? 0))
      passes.set(pass, scene)
  }
  const time = (s: Scene) => (s.acquired_at ? Date.parse(s.acquired_at) : 0)
  return [...passes.values()].sort((a, b) => time(b) - time(a))
}

export type Bbox = [west: number, south: number, east: number, north: number]

/** The box of a search: what it was given, or the box around its polygon. */
export function searchBox(input: Record<string, unknown>): Bbox | null {
  if (Array.isArray(input.bbox) && input.bbox.length === 4)
    return input.bbox as Bbox
  const polygon = input.polygon as { coordinates?: number[][][] } | null
  const ring = polygon?.coordinates?.[0]
  if (!ring?.length) return null
  const lon = ring.map((p) => p[0])
  const lat = ring.map((p) => p[1])
  return [
    Math.min(...lon),
    Math.min(...lat),
    Math.max(...lon),
    Math.max(...lat),
  ]
}

// ---- words ----

export const STYLE_LABEL: Record<string, string> = {
  true_color: "True colour",
  false_color: "Plants in red",
  swir: "Fires and burnt ground",
  radar: "Radar",
  radar_gray: "Radar, grey",
}

/** `sentinel-2b` as `Sentinel-2B`. */
export function satelliteName(scene: Scene): string {
  const name = scene.platform ?? scene.collection.slice(0, 10)
  return `S${name.slice(1, -1)}${name.slice(-1).toUpperCase()}`
}

const DAY = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  year: "numeric",
  timeZone: "UTC",
})
const CLOCK = new Intl.DateTimeFormat("en-GB", {
  hour: "2-digit",
  minute: "2-digit",
  timeZone: "UTC",
})

/** The day and time a picture was taken. UTC, as in the saved picture and at Copernicus. */
export function takenAt(iso: string): string {
  const date = new Date(iso)
  return `${DAY.format(date)}, ${CLOCK.format(date)} UTC`
}

export const takenOn = (iso: string) => DAY.format(new Date(iso))

/** How long lies between two pictures. */
export function apart({ before, after }: Pair): string {
  const ms = Date.parse(after.acquired_at) - Date.parse(before.acquired_at)
  const days = Math.floor(ms / 86_400_000)
  if (days >= 1)
    return days === 1 ? "1 day" : `${days.toLocaleString("en")} days`
  const hours = Math.round(ms / 3_600_000)
  return hours === 1 ? "1 hour" : `${hours} hours`
}
