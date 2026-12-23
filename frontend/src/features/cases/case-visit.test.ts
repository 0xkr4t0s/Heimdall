import { beforeEach, describe, expect, it } from "vitest"

import { leaveCase, openCase } from "./case-visit"

const at = (time: string) => Date.parse(`2026-12-23T${time}:00Z`)
const iso = (time: string) => `2026-12-23T${time}:00.000Z`

beforeEach(() => localStorage.clear())

describe("visits to a case (UI-013)", () => {
  it("counts from when the case was left, each case for itself", () => {
    expect(openCase("A", at("08:00"))).toBeNull()
    leaveCase("A", at("08:10"))
    expect(openCase("B", at("09:00"))).toBeNull()
    expect(openCase("A", at("10:00"))).toBe(iso("08:10"))
  })

  it("goes on with a visit after a glance elsewhere or a reload", () => {
    openCase("A", at("08:00"))
    leaveCase("A", at("08:10"))
    openCase("A", at("10:00"))
    leaveCase("A", at("10:05"))
    expect(openCase("A", at("10:30"))).toBe(iso("08:10"))
    leaveCase("A", at("10:31"))
    expect(openCase("A", at("12:00"))).toBe(iso("10:31"))
  })

  it("keeps what was new when a page was in view for hours", () => {
    openCase("A", at("08:00"))
    leaveCase("A", at("08:10"))
    openCase("A", at("10:00"))
    leaveCase("A", at("14:00"))
    expect(openCase("A", at("14:05"))).toBe(iso("08:10"))
  })

  it("starts over with a clock set back or a broken entry", () => {
    openCase("A", at("12:00"))
    expect(openCase("A", at("08:00"))).toBeNull()
    localStorage.setItem("heimdall:case-visits", "[1")
    expect(openCase("A", at("09:00"))).toBeNull()
    localStorage.setItem("heimdall:case-visits", '{"A":{"seen":"soon"}}')
    expect(openCase("A", at("09:00"))).toBeNull()
  })

  it("forgets the case that was looked at longest ago", () => {
    for (let n = 0; n < 301; n++) openCase(`C${n}`, at("08:00"))
    const kept = Object.keys(
      JSON.parse(localStorage.getItem("heimdall:case-visits") ?? "")
    )
    expect(kept).toHaveLength(300)
    expect(kept).not.toContain("C0")
    expect(kept.at(-1)).toBe("C300")
  })
})
