import { screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import { api, demoAdapter, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { adapterHealth } from "./adapter-health-page"

describe("adapter health (CORE-012)", () => {
  it("turns an adapter off", async () => {
    let body: unknown
    server.use(
      http.patch(api("/adapters/demo_echo"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({
          ...demoAdapter,
          enabled: false,
          off_reason: "turned off",
        })
      })
    )
    await renderApp("/adapters")
    await userEvent
      .setup()
      .click(
        await screen.findByRole("switch", { name: "Turn Demo echo on or off" })
      )
    await waitFor(() => expect(body).toEqual({ enabled: false }))
  })

  it("derives status from enablement and the latest runs", () => {
    expect(
      adapterHealth({
        ...demoAdapter,
        enabled: false,
        off_reason: "missing configuration: KEY",
      }).status
    ).toBe("not_configured")
    expect(
      adapterHealth({
        ...demoAdapter,
        enabled: false,
        off_reason: "turned off",
      }).status
    ).toBe("off")
    expect(adapterHealth(demoAdapter).label).toBe("No runs yet")
    expect(
      adapterHealth({
        ...demoAdapter,
        last_success_at: "2026-10-03T08:00:00Z",
        last_failure_at: "2026-10-03T09:00:00Z",
      }).label
    ).toBe("Last run failed")
    expect(
      adapterHealth({
        ...demoAdapter,
        last_success_at: "2026-10-03T10:00:00Z",
        last_failure_at: "2026-10-03T09:00:00Z",
      }).status
    ).toBe("healthy")
  })
})
