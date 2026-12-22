import { describe, expect, it } from "vitest"

import { readPreference } from "@/lib/preferences"
import {
  ASK_FOR_MS,
  inUse,
  isLater,
  noteActivity,
  setLater,
  VISIT_GAP_MS,
  type Visit,
} from "./visit"

const visit = () => JSON.parse(readPreference("inbox:visit")!) as Visit
const START = Date.parse("2026-10-03T08:00:00Z")
const MINUTE = 60_000

describe("visits (UI-007)", () => {
  it("starts the first one without a last visit", () => {
    noteActivity(START)
    expect(visit()).toEqual({ since: null, later: {} })
  })

  it("goes on while the app is used, and starts a new one after a gap", () => {
    noteActivity(START)
    setLater({ id: "run:1", since: "s" }, true)
    // Used now and then for longer than the gap: still the same visit.
    let now = START
    for (let i = 0; i < 4; i++) noteActivity((now += 20 * MINUTE))
    expect(visit().later).toEqual({ "run:1": "s" })

    noteActivity(now + VISIT_GAP_MS + MINUTE)
    expect(visit()).toEqual({ since: new Date(now).toISOString(), later: {} })
  })

  it("doesn't take a clock that was set back for the end of the last visit", () => {
    noteActivity(START)
    noteActivity(START - 5 * 60 * MINUTE)
    expect(visit().since).toBeNull()
  })

  it("puts an item off only for the time it waits now, and takes it back", () => {
    noteActivity(START)
    const item = { id: "investigation:1", since: "2026-10-03T07:00:00Z" }
    setLater(item, true)
    expect(isLater(visit(), item)).toBe(true)
    expect(isLater(visit(), { ...item, since: "2026-10-03T07:30:00Z" })).toBe(
      false
    )
    setLater(item, false)
    expect(isLater(visit(), item)).toBe(false)
  })

  it("stops asking the server when nobody has used the app for hours", () => {
    noteActivity(START)
    expect(inUse(START + ASK_FOR_MS - 1)).toBe(true)
    expect(inUse(START + ASK_FOR_MS)).toBe(false)
  })
})
