import type { Domain } from "@/features/timeline/model"

// The time of the case map, without React (GEO-003): which stretch the operator looks at, and what
// of the case can be from it.

const MINUTE = 60_000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

/** The server tells a track of at most this long. */
export const MAX_WINDOW_MS = 366 * DAY

/** The stretches offered by name; they end when they are chosen. */
export const LAST = {
  day: { label: "24 hours", ms: DAY },
  week: { label: "7 days", ms: 7 * DAY },
  month: { label: "30 days", ms: 30 * DAY },
} as const

/**
 * A stretch of time and the moment the slider stands at, in milliseconds. The map shows what
 * happened from its start up to that moment. `null` in its place means now, and the whole case.
 */
export type TimeWindow = { from: number; to: number; at: number }

/** The slider's step: a minute, or in a long stretch a two-thousandth of it, in whole minutes. */
export const sliderStep = ({ from, to }: TimeWindow) =>
  Math.max(1, Math.round((to - from) / 2000 / MINUTE)) * MINUTE

/** Playing goes through any stretch in this many steps, whatever its length. */
export const PLAY_STEPS = 300
export const PLAY_EVERY_MS = 200

/** The next moment while playing, the end at the latest. */
export const played = ({ from, to, at }: TimeWindow) =>
  Math.min(to, at + (to - from) / PLAY_STEPS)

/** A possible time; `null` leaves that side open. */
export type Span = { start: number | null; end: number | null }

/** A calendar day as its source gave it, in UTC. */
export function daySpan(date: string): Span {
  const start = Date.parse(`${date.slice(0, 10)}T00:00:00Z`)
  return Number.isNaN(start)
    ? { start: null, end: null }
    : { start, end: start + DAY - 1 }
}

/** Whether something with these possible times can be from the window, up to its moment. */
export function canBeFrom(spans: Span[], time: TimeWindow | null): boolean {
  // Without a known time nothing rules it out.
  if (!time || spans.length === 0) return true
  return spans.some(
    ({ start, end }) =>
      (start ?? -Infinity) <= time.at && (end ?? Infinity) >= time.from
  )
}

/** The part of a span inside the window, or null. */
export function clipped(
  { start, end }: Span,
  [from, to]: Domain
): Domain | null {
  const a = Math.max(start ?? from, from)
  const b = Math.min(end ?? to, to)
  return a <= b ? [a, b] : null
}

// ---------- the date fields ----------

/** What a `datetime-local` field holds for a moment, in the zone the app shows times in. */
export function toField(ms: number, utc: boolean): string {
  const shift = utc ? 0 : new Date(ms).getTimezoneOffset() * MINUTE
  return new Date(ms - shift).toISOString().slice(0, 16)
}

/** The moment a field holds, or null. */
export function fromField(text: string, utc: boolean): number | null {
  const ms = text ? Date.parse(utc ? `${text}Z` : text) : NaN
  return Number.isNaN(ms) ? null : ms
}

/** What is wrong with a chosen stretch, in words, or null. */
export function windowFault(
  from: number | null,
  to: number | null
): string | null {
  if (from === null || to === null) return "Fill in both times."
  if (from >= to) return "The first time has to be before the last."
  if (to - from > MAX_WINDOW_MS) return "Choose at most 366 days."
  return null
}
