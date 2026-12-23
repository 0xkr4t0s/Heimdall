import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { renderApp } from "@/test/render-app"

const CASE = "/cases/01K6CASE000000000000000001"

// jsdom has no layout: every tab is 80 px wide, More is 60 and the line is as wide as a test says.
let line = 0
const observers = new Set<() => void>()

beforeEach(() => {
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
    function (this: Element) {
      const width =
        this.tagName === "NAV"
          ? line
          : this.hasAttribute("data-case-tab")
            ? 80
            : this.getAttribute("data-slot") === "dropdown-menu-trigger"
              ? 60
              : 0
      return new DOMRect(0, 0, width, 0)
    }
  )
  vi.stubGlobal(
    "ResizeObserver",
    class {
      callback: () => void
      constructor(callback: () => void) {
        this.callback = callback
      }
      observe(el: Element) {
        if (!el.hasAttribute("data-case-tab") && el.tagName !== "NAV") return
        observers.add(this.callback)
        queueMicrotask(this.callback)
      }
      unobserve() {}
      disconnect() {
        observers.delete(this.callback)
      }
    }
  )
})
afterEach(() => {
  vi.restoreAllMocks()
  observers.clear()
})

describe("case tabs (UI-001)", () => {
  it("puts the tabs that don't fit under More, in order", async () => {
    line = 800
    const user = userEvent.setup()
    const { router } = await renderApp(CASE)
    const nav = await screen.findByRole("navigation", { name: "Case sections" })
    await user.click(await within(nav).findByRole("button", { name: "More" }))
    const items = await screen.findAllByRole("menuitem")
    expect(items.map((item) => item.textContent)).toEqual([
      "Jobs",
      "Notes",
      "Dossiers",
      "Report",
    ])

    await user.click(items[1])
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`${CASE}/notes`)
    )
    // The button names the open tab, and its item is the current page.
    await user.click(
      await within(nav).findByRole("button", { name: "More: Notes" })
    )
    expect(
      await screen.findByRole("menuitem", { name: "Notes" })
    ).toHaveAttribute("aria-current", "page")
  })

  it("names the tab of a page under it", async () => {
    line = 300
    await renderApp(`${CASE}/evidence/import`)
    expect(
      await screen.findByRole("button", { name: "More: Evidence" })
    ).toBeInTheDocument()
  })
})
