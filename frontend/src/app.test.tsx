import { screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import { aiStatus, api, makeEntry, makeGroup, me, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

describe("app shell (UI-001)", () => {
  it("opens on what waits when signed in", async () => {
    await renderApp("/")
    expect(
      await screen.findByRole("heading", { level: 1, name: "Waiting for you" })
    ).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Adapter health" })
    ).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Sign out" })).toBeInTheDocument()
  })

  it("shows the case tabs with the case title and marks the open one", async () => {
    await renderApp("/cases/01K6CASE000000000000000001/evidence")
    expect(
      await screen.findByRole("heading", {
        level: 1,
        name: "Grain terminal fire",
      })
    ).toBeInTheDocument()
    const nav = screen.getByRole("navigation", { name: "Case sections" })
    expect(
      Array.from(nav.querySelectorAll("a")).map((a) => a.textContent)
    ).toEqual([
      "Overview",
      "Graph",
      "Explorer",
      "Ask",
      "Proposals",
      "Map",
      "Timeline",
      "Incidents",
      "Evidence",
      "Jobs",
      "Notes",
      "Dossiers",
      "Report",
    ])
    expect(screen.getByRole("link", { name: "Evidence" })).toHaveAttribute(
      "aria-current",
      "page"
    )
    expect(await screen.findByText("No evidence yet")).toBeInTheDocument()
  })
})

describe("an error in one screen (UI-009)", () => {
  it("leaves the rail and the case tabs, and Try again reads the data afresh", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    vi.spyOn(console, "warn").mockImplementation(() => {})
    let broken = true
    server.use(
      http.get(api("/cases/:id/evidence/groups"), () =>
        HttpResponse.json({
          // A date that can't be read makes the screen throw while it draws.
          items: [
            makeGroup([makeEntry(broken ? { captured_at: "not a date" } : {})]),
          ],
          total: 1,
          next_cursor: null,
        })
      )
    )
    await renderApp("/cases/01K6CASE000000000000000001/evidence")
    const alert = await screen.findByRole("alert")
    expect(alert).toHaveTextContent("This screen couldn't be shown")
    expect(
      screen.getByRole("link", { name: "Adapter health" })
    ).toBeInTheDocument()
    const user = userEvent.setup()

    // The other tabs still work.
    await user.click(screen.getByRole("link", { name: "Jobs" }))
    expect(await screen.findByText("No jobs yet")).toBeInTheDocument()
    await user.click(screen.getByRole("link", { name: "Evidence" }))
    await screen.findByText("This screen couldn't be shown")

    broken = false
    await user.click(screen.getByRole("button", { name: "Try again" }))
    expect(
      await screen.findByRole("complementary", { name: "Selected evidence" })
    ).toBeInTheDocument()
    expect(screen.queryByText("This screen couldn't be shown")).toBeNull()
  })
})

describe("sign-in (NFR-002)", () => {
  it("sends a signed-out visitor to sign in, then back where they were", async () => {
    let signedIn = false
    server.use(
      http.get(api("/auth/me"), () =>
        signedIn
          ? HttpResponse.json(me)
          : HttpResponse.json(
              { status: 401, detail: "sign in to continue" },
              { status: 401 }
            )
      ),
      http.post(api("/auth/login"), async ({ request }) => {
        const body = (await request.json()) as {
          username: string
          totp: string
        }
        expect(body).toMatchObject({ username: "operator", totp: "123456" })
        signedIn = true
        return HttpResponse.json(me)
      })
    )
    const { router } = await renderApp("/adapters")
    await waitFor(() => expect(router.state.location.pathname).toBe("/login"))
    expect(router.state.location.search).toEqual({ redirect: "/adapters" })

    const user = userEvent.setup()
    await user.type(await screen.findByLabelText("Username"), "operator")
    await user.type(screen.getByLabelText("Password"), "a test password")
    await user.click(screen.getByLabelText("Authenticator code"))
    await user.keyboard("123456")
    await user.click(screen.getByRole("button", { name: "Sign in" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe("/adapters")
    )
  })

  it("shows the server's reason when sign-in fails", async () => {
    server.use(
      http.get(api("/auth/me"), () =>
        HttpResponse.json({ status: 401 }, { status: 401 })
      ),
      http.post(api("/auth/login"), () =>
        HttpResponse.json(
          {
            title: "Too many requests",
            status: 429,
            detail: "too many failed sign-ins; wait 15 minutes and try again",
          },
          { status: 429 }
        )
      )
    )
    await renderApp("/login")
    const user = userEvent.setup()
    await user.type(await screen.findByLabelText("Username"), "operator")
    await user.type(screen.getByLabelText("Password"), "x")
    await user.click(screen.getByLabelText("Authenticator code"))
    await user.keyboard("000000")
    await user.click(screen.getByRole("button", { name: "Sign in" }))
    expect(
      await screen.findByText(/too many failed sign-ins/)
    ).toBeInTheDocument()
  })

  it("sends the CSRF token on changes (06 §5)", async () => {
    document.cookie = "heimdall_csrf=csrf-token"
    let header: string | null = null
    server.use(
      http.post(api("/auth/logout"), ({ request }) => {
        header = request.headers.get("X-CSRF-Token")
        return new HttpResponse(null, { status: 204 })
      })
    )
    const { router } = await renderApp("/cases")
    await userEvent
      .setup()
      .click(await screen.findByRole("button", { name: "Sign out" }))
    await waitFor(() => expect(router.state.location.pathname).toBe("/login"))
    expect(header).toBe("csrf-token")
  })
})

describe("themes (UI-005)", () => {
  it("switches to dark and remembers it", async () => {
    await renderApp("/settings")
    await userEvent
      .setup()
      .click(await screen.findByRole("radio", { name: "Dark" }))
    await waitFor(() => expect(document.documentElement).toHaveClass("dark"))
    expect(window.localStorage.getItem("heimdall:theme")).toBe("dark")
  })
})

describe("AI settings (AI-006)", () => {
  it("shows which providers are configured, never a key", async () => {
    await renderApp("/settings")
    expect(await screen.findByText("Ready")).toBeInTheDocument()
    expect(screen.getByText("Not set up")).toBeInTheDocument()
    expect(screen.getByText(/claude-opus-5-6, high effort/)).toBeInTheDocument()
  })
})

describe("Anthropic key in Settings (NFR-008, ADR-0028)", () => {
  it("saves a key write-only and then shows only its last 4 characters", async () => {
    let sent: unknown = null
    server.use(
      http.put(api("/ai/anthropic-key"), async ({ request }) => {
        sent = await request.json()
        return HttpResponse.json({
          ...aiStatus,
          hosted: {
            ...aiStatus.hosted,
            api_key_source: "settings",
            api_key_hint: "Q7rT",
          },
        })
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const input = await screen.findByLabelText("New Anthropic API key")
    expect(input).toHaveAttribute("type", "password")
    await user.type(input, "sk-ant-api03-secret-Q7rT")
    await user.click(screen.getByRole("button", { name: "Save key" }))
    expect(
      await screen.findByText(/A key ending in Q7rT was entered here/)
    ).toBeInTheDocument()
    expect(sent).toEqual({ api_key: "sk-ant-api03-secret-Q7rT" })
    expect(screen.queryByLabelText("New Anthropic API key")).toBeNull()
    expect(screen.queryByText(/sk-ant-api03-secret/)).toBeNull()
    expect(
      screen.getByRole("button", { name: "Replace key" })
    ).toBeInTheDocument()
  })

  it("explains how to turn key storage on when it is off", async () => {
    server.use(
      http.get(api("/ai/status"), () =>
        HttpResponse.json({
          ...aiStatus,
          hosted: { ...aiStatus.hosted, key_storage_ready: false },
        })
      )
    )
    await renderApp("/settings")
    expect(
      await screen.findByText(/set HEIMDALL_SECRETS_KEY in deploy\/.env/)
    ).toBeInTheDocument()
    expect(screen.queryByLabelText("New Anthropic API key")).toBeNull()
  })
})
