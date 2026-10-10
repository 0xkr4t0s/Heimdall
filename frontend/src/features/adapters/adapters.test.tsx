import { screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import { api, demoAdapter, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { adapterHealth, canaryCell, metricCells } from "./adapter-health-page"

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

  it("shows success rate and latency for the window (NFR-006)", async () => {
    expect(metricCells(demoAdapter.metrics)).toEqual({
      success: "No runs",
      latency: "None",
    })
    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([
          {
            ...demoAdapter,
            metrics: {
              ...demoAdapter.metrics,
              runs: 6,
              succeeded: 4,
              failed: 1,
              success_rate: 0.8,
              latency_p50_ms: 250,
              latency_p95_ms: 12_400,
            },
          },
        ])
      )
    )
    await renderApp("/adapters")
    expect(await screen.findByText("80% of 5")).toBeInTheDocument()
    expect(screen.getByText("250 ms / 12 s")).toBeInTheDocument()
  })

  it("shows canary results and flags two failures in a row (08 §5)", async () => {
    const failing = {
      last_status: "failed" as const,
      last_run_at: "2026-10-10T03:00:00Z",
      last_duration_ms: 42_000,
      last_pass_at: "2026-10-08T03:00:00Z",
      last_failure_at: "2026-10-10T03:00:00Z",
      consecutive_failures: 2,
      alert: true,
      message: "test_canary: assert 0 >= 3",
    }
    expect(canaryCell(null)).toEqual({ text: "Not run" })
    expect(
      canaryCell({
        ...failing,
        last_status: "passed",
        consecutive_failures: 0,
        alert: false,
        message: null,
      })
    ).toEqual({
      text: "Passed",
      at: "2026-10-10T03:00:00Z",
      detail: undefined,
    })
    expect(canaryCell(failing).detail).toBe(
      "2 failures in a row. test_canary: assert 0 >= 3"
    )
    expect(
      adapterHealth({
        ...demoAdapter,
        last_success_at: "2026-10-10T10:00:00Z",
        canary: failing,
      }).status
    ).toBe("canary_failing")
    expect(
      adapterHealth({
        ...demoAdapter,
        enabled: false,
        off_reason: "turned off",
        canary: failing,
      }).status
    ).toBe("off")

    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([{ ...demoAdapter, canary: failing }])
      )
    )
    await renderApp("/adapters")
    expect(await screen.findByText("Canary failing")).toBeInTheDocument()
    expect(
      screen.getByText("2 failures in a row. test_canary: assert 0 >= 3")
    ).toBeInTheDocument()
  })
})
