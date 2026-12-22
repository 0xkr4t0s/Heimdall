import type {
  MediaTimeline,
  TimeClaim,
  TimeEstimate,
  TimeSpan,
} from "@/api/gen/types.gen"
import { formatDate, formatTime } from "@/lib/format"
import { readPreference } from "@/lib/preferences"

// The Timeline tab without React (MV-018): the shared time axis, where a claim sits on it, and what
// it says in words. The rules behind the claims are the server's (docs/03 §7).

export type Trust = TimeClaim["trust"]

/** First and last moment the axis shows, in milliseconds. */
export type Domain = [number, number]

export const KIND: Record<TimeClaim["kind"], string> = {
  capture: "Saved in Heimdall",
  upload: "Posted",
  first_seen: "Seen on a page",
  file_metadata: "Date in the file",
  sun_window: "Sun position",
  scene_clue: "Clue in the picture",
  imagery: "Street view date",
}

export const TRUST: Record<Trust, string> = {
  high: "High trust",
  medium: "Medium trust",
  low: "Low trust",
}

const ms = (iso: string) => Date.parse(iso)
const MINUTE = 60_000
const DAY = 86_400_000

/**
 * The range that shows every estimate and every claim it takes into account. Claims that were set
 * aside and dates that only serve as a comparison can lie years away; they don't stretch it.
 */
export function domainOf(items: MediaTimeline[]): Domain | null {
  const points = items
    .flatMap((item) => [
      item.best.earliest,
      item.best.latest,
      ...item.claims
        .filter((c) => c.used && c.relation !== "reference")
        .flatMap((c) => c.windows.flatMap((w) => [w.start, w.end])),
    ])
    .filter((t) => t !== null)
    .map(ms)
  if (points.length === 0) return null
  const from = Math.min(...points)
  const to = Math.max(...points)
  const margin = Math.max((to - from) * 0.04, 10 * MINUTE)
  return [from - margin, to + margin]
}

/** Where a moment sits on the axis, in percent of its width. */
export const position = ([from, to]: Domain, at: number) =>
  ((at - from) / (to - from)) * 100

export type Mark =
  /** A moment, or a window too short to see. */
  | { shape: "point"; at: number }
  | { shape: "span"; from: number; to: number }
  /** Off the axis, on that side. */
  | { shape: "outside"; side: "before" | "after" }

/** Below this share of the axis (percent) a window is drawn as a point. */
const SHORT = 0.8

/**
 * What a lane draws for one claim. "Existed by" is a point: only its end says something. Where the
 * lane is shared (`compact`), so is "made after": a bar to the edge would run through the others.
 */
export function marks(
  claim: TimeClaim,
  domain: Domain,
  compact = false
): Mark[] {
  const [from, to] = domain
  const out = claim.windows.map((w): Mark => {
    const end =
      w.end !== null
        ? ms(w.end)
        : compact && w.start !== null
          ? ms(w.start)
          : to
    const start =
      claim.relation === "before" || (compact && w.start === null)
        ? end
        : w.start === null
          ? from
          : ms(w.start)
    if (end < from) return { shape: "outside", side: "before" }
    if (start > to) return { shape: "outside", side: "after" }
    const left = Math.max(position(domain, start), 0)
    const right = Math.min(position(domain, end), 100)
    return right - left < SHORT
      ? { shape: "point", at: (left + right) / 2 }
      : { shape: "span", from: left, to: right }
  })
  // One arrow per side says enough.
  return out.filter(
    (m, i) =>
      m.shape !== "outside" ||
      out.findIndex((o) => o.shape === "outside" && o.side === m.side) === i
  )
}

/** The parts of the axis an estimate leaves possible, in percent. */
export function bands(estimate: Pick<TimeEstimate, "windows">, domain: Domain) {
  return estimate.windows
    .map((w) => ({
      from: w.start === null ? 0 : position(domain, ms(w.start)),
      to: w.end === null ? 100 : position(domain, ms(w.end)),
      open: w.start === null,
    }))
    .map((b) => ({ ...b, from: Math.max(b.from, 0), to: Math.min(b.to, 100) }))
    .filter((b) => b.to >= b.from)
}

type Step = { unit: "year" | "month" | "day" | "minute"; n: number; ms: number }

const STEPS: Step[] = [
  ...[1, 5, 10, 15, 30, 60, 120, 180, 360, 720].map((n) => ({
    unit: "minute" as const,
    n,
    ms: n * MINUTE,
  })),
  ...[1, 2, 5, 10].map((n) => ({ unit: "day" as const, n, ms: n * DAY })),
  ...[1, 2, 3, 6].map((n) => ({ unit: "month" as const, n, ms: n * 30 * DAY })),
  ...[1, 2, 5, 10, 25, 50, 100].map((n) => ({
    unit: "year" as const,
    n,
    ms: n * 365 * DAY,
  })),
]

export const showsUtc = () => readPreference("time-display") === "utc"

/** Round moments along the axis, at most `count`, in the time zone the app shows times in. */
export function ticks(domain: Domain, count: number, utc = showsUtc()) {
  const [from, to] = domain
  const step =
    STEPS.find((s) => (to - from) / s.ms <= count) ?? STEPS[STEPS.length - 1]!
  const start = new Date(from)
  const [year, month, day] = utc
    ? [start.getUTCFullYear(), start.getUTCMonth(), start.getUTCDate()]
    : [start.getFullYear(), start.getMonth(), start.getDate()]
  const at = (y: number, m: number, d: number, min: number) =>
    utc ? Date.UTC(y, m, d, 0, min) : new Date(y, m, d, 0, min).getTime()
  const nth = (k: number) => {
    switch (step.unit) {
      case "year":
        return at((Math.floor(year / step.n) + k) * step.n, 0, 1, 0)
      case "month":
        return at(year, k * step.n, 1, 0)
      case "day":
        return at(year, month, 1 + k * step.n, 0)
      case "minute":
        return at(year, month, day, k * step.n)
    }
  }
  const format = (options: Intl.DateTimeFormatOptions) =>
    new Intl.DateTimeFormat("en-GB", {
      ...options,
      timeZone: utc ? "UTC" : undefined,
    })
  const label = {
    year: format({ year: "numeric" }),
    month: format({ month: "short", year: "numeric" }),
    day: format({ day: "numeric", month: "short" }),
    minute: format({ hour: "2-digit", minute: "2-digit" }),
  }
  const out: { at: number; label: string }[] = []
  for (let k = 0, t = nth(0); t <= to; t = nth(++k)) {
    if (t < from) continue
    const text = label[step.unit].format(t)
    // Midnight says which day starts.
    out.push({
      at: position(domain, t),
      label:
        step.unit === "minute" && text === "00:00" ? label.day.format(t) : text,
    })
  }
  return out
}

const time = (iso: string) => formatTime(iso).text

export function spanText({ start, end }: TimeSpan): string {
  if (start === null) return end === null ? "at any time" : `by ${time(end)}`
  if (end === null) return `after ${time(start)}`
  return start === end
    ? `at ${time(start)}`
    : `between ${time(start)} and ${time(end)}`
}

/** "Made by …", "Made between … and …". */
export function estimateText(estimate: TimeEstimate): string {
  const span = { start: estimate.earliest, end: estimate.latest }
  const more = estimate.windows.length
  return `Made ${spanText(span)}${more > 1 ? `, in one of ${more} windows` : ""}`
}

const WALL = new Intl.DateTimeFormat("en-GB", {
  dateStyle: "medium",
  timeStyle: "medium",
  timeZone: "UTC",
})
const MONTH = new Intl.DateTimeFormat("en-GB", {
  month: "long",
  year: "numeric",
  timeZone: "UTC",
})

/** A time as its source gave it: without an offset it is a clock reading, shown unshifted. */
export function statedText(claim: TimeClaim): string {
  const { stated, zone } = claim
  if (stated === null) return ""
  if (/^\d{4}-\d{2}$/.test(stated)) return MONTH.format(ms(`${stated}-01`))
  if (/^\d{4}-\d{2}-\d{2}$/.test(stated)) return formatDate(stated)
  if (!Number.isNaN(ms(stated))) {
    if (/(Z|[+-]\d{2}:?\d{2})$/.test(stated))
      return zone === "assumed_utc"
        ? `${time(stated)}, read as UTC`
        : time(stated)
    const wall = WALL.format(ms(`${stated}Z`))
    return `${wall}, time zone not given`
  }
  // A sentence of the server's with times in it.
  return stated.replace(/\d{4}-\d{2}-\d{2}T[\d:.]+(Z|[+-]\d{2}:\d{2})/g, time)
}

/** What the claim says about when the media was made, in a sentence. */
export function claimText(claim: TimeClaim): string {
  switch (claim.relation) {
    case "at":
      return `Made at ${statedText(claim)}`
    case "before":
      return `Existed by ${statedText(claim)}`
    case "reference":
      return claim.kind === "sun_window"
        ? statedText(claim)
        : `Dated ${statedText(claim)}`
    case "within": {
      const [first, ...rest] = claim.windows
      if (first === undefined) return statedText(claim)
      return rest.length === 0
        ? `Made ${spanText(first)}`
        : `Made in one of ${claim.windows.length} windows: ${claim.windows
            .slice(0, 3)
            .map(spanText)
            .join("; ")}${claim.windows.length > 3 ? "; …" : ""}`
    }
  }
}

/** The estimate without low-trust claims, where it says something else. */
export function firmText({ best, firm }: MediaTimeline): string | null {
  return JSON.stringify(best.windows) === JSON.stringify(firm.windows)
    ? null
    : estimateText(firm)
}
