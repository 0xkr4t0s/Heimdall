import { readPreference } from "@/lib/preferences"

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  const units = ["KB", "MB", "GB", "TB"]
  let value = bytes / 1024
  let unit = 0
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024
    unit += 1
  }
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`
}

export function shortHash(sha256: string): string {
  return `${sha256.slice(0, 8)}…${sha256.slice(-4)}`
}

export function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms} ms`
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`
  return `${Math.floor(ms / 60_000)} m ${Math.round((ms % 60_000) / 1000)} s`
}

const UTC = new Intl.DateTimeFormat("en-GB", {
  dateStyle: "medium",
  timeStyle: "medium",
  timeZone: "UTC",
})
const LOCAL = new Intl.DateTimeFormat("en-GB", {
  dateStyle: "medium",
  timeStyle: "short",
})

/** docs/12-ui-design.md §4: local time with UTC on hover, unless Settings says UTC everywhere. */
export function formatTime(iso: string): { text: string; title: string } {
  const date = new Date(iso)
  const utc = `${UTC.format(date)} UTC`
  if (readPreference("time-display") === "utc") return { text: utc, title: utc }
  return { text: LOCAL.format(date), title: utc }
}

const DATE = new Intl.DateTimeFormat("en-GB", {
  dateStyle: "medium",
  timeZone: "UTC",
})

/** A calendar date a source reported (e.g. a page's publish date), shown as it was given: UTC. */
export function formatDate(iso: string): string {
  return DATE.format(new Date(iso))
}
