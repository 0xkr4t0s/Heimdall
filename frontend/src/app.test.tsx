import { screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { describe, expect, it } from "vitest"

import { renderApp } from "@/test/render-app"

describe("app shell (UI-001)", () => {
  it("sends / to the case list", async () => {
    const { router } = await renderApp("/")
    await waitFor(() => expect(router.state.location.pathname).toBe("/cases"))
    expect(
      await screen.findByRole("heading", { level: 1, name: "Cases" })
    ).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Adapter health" })
    ).toBeInTheDocument()
    expect(screen.getByRole("link", { name: "Settings" })).toBeInTheDocument()
  })

  it("shows the case tabs and marks the open one", async () => {
    await renderApp("/cases/c1/evidence")
    const nav = await screen.findByRole("navigation", { name: "Case sections" })
    const tabs = Array.from(nav.querySelectorAll("a")).map((a) => a.textContent)
    expect(tabs).toEqual([
      "Overview",
      "Graph",
      "Map",
      "Evidence",
      "Jobs",
      "Notes",
    ])
    expect(screen.getByRole("link", { name: "Evidence" })).toHaveAttribute(
      "aria-current",
      "page"
    )
    expect(screen.getByRole("link", { name: "Overview" })).not.toHaveAttribute(
      "aria-current"
    )
    expect(screen.getByText("No evidence yet")).toBeInTheDocument()
  })

  it("signs in to the case list", async () => {
    const { router } = await renderApp("/login")
    const user = userEvent.setup()
    await user.type(await screen.findByLabelText("Username"), "operator")
    await user.type(screen.getByLabelText("Password"), "test-password")
    await user.click(screen.getByRole("button", { name: "Sign in" }))
    await waitFor(() => expect(router.state.location.pathname).toBe("/cases"))
  })
})

describe("themes (UI-005)", () => {
  it("switches to dark and remembers it", async () => {
    await renderApp("/settings")
    const user = userEvent.setup()
    await user.click(await screen.findByRole("radio", { name: "Dark" }))
    await waitFor(() => expect(document.documentElement).toHaveClass("dark"))
    expect(window.localStorage.getItem("heimdall:theme")).toBe("dark")
  })
})
