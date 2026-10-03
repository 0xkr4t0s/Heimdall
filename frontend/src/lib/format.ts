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
