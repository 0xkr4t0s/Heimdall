import { describe, expect, it } from "vitest"

import { fitTabs } from "./fit-tabs"

describe("fitTabs (UI-001)", () => {
  const tabs = [80, 60, 70, 50]

  it("shows every tab when they fit, without room for More", () => {
    expect(fitTabs({ line: 260, tabs, more: 60 }, 0)).toBe(4)
  })

  it("leaves room for More when they don't", () => {
    expect(fitTabs({ line: 259, tabs, more: 60 }, 0)).toBe(2)
    expect(fitTabs({ line: 200, tabs, more: 60 }, 0)).toBe(2)
    expect(fitTabs({ line: 199, tabs, more: 60 }, 0)).toBe(1)
  })

  it("leaves room for the open tab's name on More", () => {
    expect(fitTabs({ line: 200, tabs, more: 60 }, 3)).toBe(1)
    expect(fitTabs({ line: 200, tabs, more: 60 }, 1)).toBe(2)
    expect(fitTabs({ line: 200, tabs, more: 60 }, -1)).toBe(2)
  })

  it("puts everything under More on a line too short for one tab", () => {
    expect(fitTabs({ line: 100, tabs, more: 60 }, 0)).toBe(0)
  })
})
