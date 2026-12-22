import * as React from "react"

import { usePreference } from "@/hooks/use-preference"
import { readPreference, writePreference } from "@/lib/preferences"

// UI-007: "until the next visit" and "since your last visit". A visit ends once the app hasn't been
// used for a while, in any tab, so a tab that stays open for days still starts new ones. Kept per
// browser: two times, and the ids of what was put off.

/** Not using the app for this long ends a visit. */
export const VISIT_GAP_MS = 30 * 60_000
/** An app nobody uses stops asking the server after this long, so that its session can end (06 §5). */
export const ASK_FOR_MS = 4 * 3_600_000
const NOTE_EVERY_MS = 60_000

const VISIT = "inbox:visit"
const SEEN = "inbox:seen"

export type Visit = {
  /** When the last visit ended; null when there was none. */
  since: string | null
  /** What was put off in this visit: the item's id, and since when it waited then. */
  later: Record<string, string>
}

type Waits = { id: string; since: string }

function parseVisit(raw: string | null): Visit {
  try {
    const visit = JSON.parse(raw ?? "") as Partial<Visit> | null
    return {
      since: typeof visit?.since === "string" ? visit.since : null,
      later: visit?.later ?? {},
    }
  } catch {
    return { since: null, later: {} }
  }
}

function lastSeen(): number {
  return Number(readPreference(SEEN)) || 0
}

/** The operator is using the app: goes on with this visit, or starts one after a gap. */
export function noteActivity(now = Date.now()): void {
  const seen = lastSeen()
  const gap = Math.abs(now - seen)
  if (gap < NOTE_EVERY_MS) return
  if (gap > VISIT_GAP_MS)
    writePreference(
      VISIT,
      JSON.stringify({
        since: seen && seen < now ? new Date(seen).toISOString() : null,
        later: {},
      })
    )
  writePreference(SEEN, String(now))
}

/** Whether the app was used recently enough to keep asking what waits. */
export function inUse(now = Date.now()): boolean {
  return now - lastSeen() < ASK_FOR_MS
}

export function useVisit(): Visit {
  const raw = usePreference(VISIT)
  return React.useMemo(() => parseVisit(raw), [raw])
}

/** Something that waits again since a later time is new, also under the same id. */
export function isLater(visit: Visit, item: Waits): boolean {
  return visit.later[item.id] === item.since
}

export function setLater(item: Waits, put: boolean): void {
  const visit = parseVisit(readPreference(VISIT))
  const later = { ...visit.later }
  if (put) later[item.id] = item.since
  else delete later[item.id]
  writePreference(VISIT, JSON.stringify({ ...visit, later }))
}

/** Notes that the operator uses the app, from what they do in it. */
export function useActivity(): void {
  React.useEffect(() => {
    const note = () => {
      if (!document.hidden) noteActivity()
    }
    const events = ["pointermove", "pointerdown", "keydown", "wheel"] as const
    note()
    for (const e of events)
      window.addEventListener(e, note, { capture: true, passive: true })
    document.addEventListener("visibilitychange", note)
    return () => {
      for (const e of events)
        window.removeEventListener(e, note, { capture: true })
      document.removeEventListener("visibilitychange", note)
    }
  }, [])
}
