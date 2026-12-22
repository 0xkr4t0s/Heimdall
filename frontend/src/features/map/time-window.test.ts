import { describe, expect, it } from "vitest"

import {
  canBeFrom,
  clipped,
  daySpan,
  fromField,
  played,
  PLAY_STEPS,
  sliderStep,
  toField,
  windowFault,
} from "./time-window"

const DAY = 86_400_000
const from = Date.parse("2026-12-20T00:00:00Z")
const window = { from, to: from + 3 * DAY, at: from + DAY }

describe("the time on the case map (GEO-003)", () => {
  it("shows what can be from the window's start up to its moment", () => {
    const span = (start: number | null, end: number | null) => ({
      start: start === null ? null : from + start,
      end: end === null ? null : from + end,
    })
    expect(canBeFrom([span(-DAY, -1)], window)).toBe(false)
    expect(canBeFrom([span(-DAY, 0)], window)).toBe(true)
    expect(canBeFrom([span(DAY, 2 * DAY)], window)).toBe(true)
    expect(canBeFrom([span(DAY + 1, 2 * DAY)], window)).toBe(false)
    // "By some date" and "after some date" leave one side open.
    expect(canBeFrom([span(null, 5 * DAY)], window)).toBe(true)
    expect(canBeFrom([span(null, -1)], window)).toBe(false)
    expect(canBeFrom([span(2 * DAY, null)], window)).toBe(false)
    // One of several possible times is enough; none known rules nothing out.
    expect(canBeFrom([span(-DAY, -1), span(1, 2)], window)).toBe(true)
    expect(canBeFrom([], window)).toBe(true)
    expect(canBeFrom([span(-DAY, -1)], null)).toBe(true)
  })

  it("takes a report's day as the whole day in UTC", () => {
    expect(daySpan("2026-12-20")).toEqual({ start: from, end: from + DAY - 1 })
    expect(daySpan("soon")).toEqual({ start: null, end: null })
  })

  it("cuts a span to the window", () => {
    const all = [window.from, window.to] as [number, number]
    expect(clipped({ start: null, end: from + 5 }, all)).toEqual([
      from,
      from + 5,
    ])
    expect(clipped({ start: from - 9, end: from - 5 }, all)).toBeNull()
  })

  it("plays any window in the same number of steps, up to its end", () => {
    let time = { ...window, at: window.from }
    for (let i = 0; i < PLAY_STEPS; i++) time = { ...time, at: played(time) }
    expect(time.at).toBeCloseTo(window.to, -1)
    expect(played({ ...window, at: window.to })).toBe(window.to)
    expect(sliderStep({ ...window, to: from + DAY })).toBe(60_000)
    expect(sliderStep({ ...window, to: from + 30 * DAY })).toBe(22 * 60_000)
  })

  it("reads and writes the date fields in the zone the app shows", () => {
    expect(toField(from, true)).toBe("2026-12-20T00:00")
    expect(fromField("2026-12-20T00:00", true)).toBe(from)
    expect(fromField(toField(from, false), false)).toBe(from)
    expect(fromField("", true)).toBeNull()
  })

  it("says what is wrong with chosen dates", () => {
    expect(windowFault(null, from)).toMatch(/both/)
    expect(windowFault(from, from)).toMatch(/before/)
    expect(windowFault(from, from + 367 * DAY)).toMatch(/366 days/)
    expect(windowFault(from, from + 366 * DAY)).toBeNull()
  })
})
