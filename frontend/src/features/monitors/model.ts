import type { QueryClient } from "@tanstack/react-query"

import {
  listAlertsQueryKey,
  listMonitorsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AlertOut, MonitorKind, MonitorOut } from "@/api/gen/types.gen"

// CORE-008/009: what the Monitors screen says, from what the API gives it.

export const SEVERITY: Record<AlertOut["severity"], string> = {
  info: "Info",
  warning: "Warning",
  critical: "Critical",
}

/** What can happen to the photos and videos of new posts (CORE-015). Nothing leaves with the first. */
export const MEDIA: Record<MonitorOut["media"], string> = {
  keep: "Only save them",
  search: "Search them on the reverse image engines",
  geolocate: "Search them and open a geolocation",
}

export const INTERVALS: { value: number; label: string }[] = [
  { value: 900, label: "Every 15 minutes" },
  { value: 3600, label: "Every hour" },
  { value: 21_600, label: "Every 6 hours" },
  { value: 86_400, label: "Every day" },
  { value: 604_800, label: "Every week" },
]

const UNITS: [number, string][] = [
  [86_400, "days"],
  [3600, "hours"],
  [60, "minutes"],
]

/** An interval in words, also one the form doesn't offer. */
export function intervalText(seconds: number): string {
  const offered = INTERVALS.find((i) => i.value === seconds)
  if (offered) return offered.label
  const [size, unit] = UNITS.find(([n]) => seconds % n === 0) ?? [1, "seconds"]
  return `Every ${seconds / size} ${unit}`
}

/** What a monitor on this tool tells the operator about. */
export function reportsText(kind: MonitorKind): string {
  const parts = [
    kind.new ? `new ${kind.nouns}` : null,
    kind.changed
      ? `changes to ${kind.watched.map((f) => f.replaceAll("_", " ")).join(", ")}`
      : null,
    kind.gone ? `${kind.nouns} that are gone` : null,
  ].filter(Boolean)
  const first = kind.media
    ? "The first check only saves what is there now."
    : "The first check only records what is there now."
  return `Alerts you to ${parts.join(" and ")}. ${first}`
}

/** A tool's form without the fields that a check doesn't use. */
export function watchSchema(
  schema: Record<string, unknown>,
  kind: MonitorKind
): Record<string, unknown> {
  const properties = Object.entries(schema.properties ?? {}).filter(
    ([name]) => !kind.unused.includes(name)
  )
  return { ...schema, properties: Object.fromEntries(properties) }
}

/** What a monitor looks at: its input's texts. */
export function inputText(input: MonitorOut["input"]): string {
  return Object.values(input)
    .filter((v) => typeof v === "string" && v !== "")
    .join(", ")
}

export type FieldChange = { field: string; before: unknown; after: unknown }
export type Change = {
  change: "new" | "changed" | "gone"
  title: string
  url: string | null
  evidence_sha256: string | null
  fields: FieldChange[]
  /** What identifies the result and what is watched in it: what a rule can take. */
  values?: Record<string, unknown>
  /** The saved photos of it, by hash (CORE-015); absent when it has none. */
  photos?: string[]
}
export type DamagedFile = {
  sha256: string
  detail: string | null
  cases: { id: string; title: string }[]
}

const list = <T>(value: unknown): T[] =>
  Array.isArray(value) ? (value as T[]) : []

export const changesOf = (alert: AlertOut) =>
  list<Change>(alert.payload.changes)
export const filesOf = (alert: AlertOut) =>
  list<DamagedFile>(alert.payload.files)

const text = (value: unknown): string | null =>
  typeof value === "string" && value !== "" ? value : null

/** What an aircraft or ship did in an area (GEO-007). */
export type AreaEvent = {
  what: "enter" | "leave" | "dark" | "back" | "loiter"
  how: "crossed" | "edge" | "appeared" | null
  kind: "aircraft" | "vessel"
  id: string
  name: string
  ts: string
  lat: number
  lon: number
  speed_kt: number | null
  silent_s: number | null
}

export const eventsOf = (alert: AlertOut) =>
  list<AreaEvent>(alert.payload.events)

/** "Entered", and how that is known when it wasn't heard on both sides of the border. */
export function eventText(event: AreaEvent): string {
  switch (event.what) {
    case "enter":
      return event.how === "appeared" ? "First heard inside" : "Entered"
    case "leave":
      return event.how === "edge" ? "Left, last heard on its way out" : "Left"
    case "dark":
      return `Not heard for ${silenceText(event.silent_s)}`
    case "back":
      return `Heard again after ${silenceText(event.silent_s)}`
    case "loiter":
      return "Loitering"
  }
}

function silenceText(seconds: number | null): string {
  const minutes = Math.round((seconds ?? 0) / 60)
  return minutes < 120
    ? `${minutes} minutes`
    : `${Math.round(minutes / 60)} hours`
}

/** The check that raised the alert. */
export const jobOf = (alert: AlertOut) => text(alert.payload.job_id)

/** The rule an alert is about, when it says that one started nothing (CORE-016). */
export const ruleOf = (alert: AlertOut) =>
  alert.kind === "rule" ? text(alert.payload.rule_id) : null

/** What a watched place's new picture came to (GEO-031, `look` in docs/03 §4). */
export type Look = {
  verdict: "changed" | "no_visible_change" | "cant_tell" | "first" | "failed"
  summary: string
  /** The comparison. */
  job_id: string
  since: string | null
}

export const lookOf = (alert: AlertOut) =>
  (alert.payload.look as Look | undefined) ?? null

/** How many changes the alert counts beyond those it names. */
export function unnamed(alert: AlertOut): number {
  const counts = Object.values(
    (alert.payload.counts ?? {}) as Record<string, number>
  )
  const total = counts.reduce((sum, n) => sum + n, 0)
  return Math.max(0, total - changesOf(alert).length - eventsOf(alert).length)
}

/** Why a monitor stopped or keeps failing, or what is wrong with the audit log. */
export function reasonOf(alert: AlertOut): string | null {
  if (alert.kind === "audit") {
    const id = alert.payload.broken_at_id
    return `First break at entry ${String(id)}${text(alert.payload.reason) ? `: ${text(alert.payload.reason)}` : ""}`
  }
  return text(alert.payload.error) ?? text(alert.payload.error_class)
}

/** A field's value as words: a list joined, an object as its texts. */
export function valueText(value: unknown): string {
  if (value === null || value === undefined || value === "") return "none"
  if (Array.isArray(value))
    return value.length ? value.map(valueText).join(", ") : "none"
  if (typeof value === "object")
    return valueText(
      Object.values(value).filter((v) => v !== null && v !== "" && v !== false)
    )
  return String(value)
}

/** After anything here changes. The list of what waits is read again by itself (router.tsx). */
export async function invalidateMonitors(queryClient: QueryClient) {
  // Every list of alerts, paged or not, whatever its filter.
  const [alerts] = listAlertsQueryKey()
  await Promise.all([
    queryClient.invalidateQueries({ queryKey: listMonitorsQueryKey() }),
    queryClient.invalidateQueries({
      predicate: ({ queryKey }) =>
        (queryKey[0] as { _id?: string } | undefined)?._id === alerts._id,
    }),
  ])
}
