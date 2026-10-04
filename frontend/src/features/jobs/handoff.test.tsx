import { act, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type { HandoffOut, JobOut } from "@/api/gen/types.gen"
import { api, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

// noVNC needs a real canvas and WebSocket; the tests check how the page drives it.
const rfb = vi.hoisted(() => {
  class FakeRFB extends EventTarget {
    static instances: FakeRFB[] = []
    scaleViewport = false
    resizeSession = false
    background = ""
    disconnected = false
    readonly target: HTMLElement
    readonly url: string
    readonly options: { wsProtocols?: string[] }
    constructor(
      target: HTMLElement,
      url: string,
      options: { wsProtocols?: string[] }
    ) {
      super()
      this.target = target
      this.url = url
      this.options = options
      FakeRFB.instances.push(this)
    }
    disconnect() {
      this.disconnected = true
    }
    focus() {}
  }
  return FakeRFB
})
vi.mock("@novnc/novnc", () => ({ default: rfb }))

const CASE = "01K6CASE000000000000000001"
const base = makeJob()
const waiting: JobOut = {
  ...base,
  runs: [
    {
      ...base.runs[0],
      adapter: "revimg_test",
      queue: "browser",
      status: "needs_human",
    },
  ],
}
const run = waiting.runs[0]
const url = `/cases/${CASE}/jobs/${waiting.id}/handoff/${run.id}`
const handoff: HandoffOut = {
  run_id: run.id,
  ws_path: `/api/runs/${run.id}/live-view?token=one-time`,
  expires_in_s: 60,
  profile: "test/0",
}

function serve(job: JobOut, onHandoff = () => HttpResponse.json(handoff)) {
  server.use(
    http.get(api("/jobs/:id"), () => HttpResponse.json(job)),
    http.post(api("/runs/:id/handoff"), onHandoff)
  )
}

beforeEach(() => {
  rfb.instances.length = 0
})

describe("challenge hand-off (UI-003)", () => {
  it("opens the live browser over the one-time WebSocket and resumes the job", async () => {
    let resumed = ""
    serve(waiting)
    server.use(
      http.post(api("/runs/:id/resume"), ({ params }) => {
        resumed = String(params.id)
        return HttpResponse.json(
          { run_id: params.id, status: "resuming" },
          { status: 202 }
        )
      })
    )
    const { router } = await renderApp(url)
    await waitFor(() => expect(rfb.instances).toHaveLength(1))
    const client = rfb.instances[0]
    expect(client.url).toBe(
      `ws://localhost:3000/api/runs/${run.id}/live-view?token=one-time`
    )
    expect(client.options.wsProtocols).toEqual(["binary"])
    expect(client.scaleViewport).toBe(true)
    expect(screen.getByTestId("live-browser")).toBe(client.target)
    expect(screen.getByText("test/0")).toBeInTheDocument()

    act(() => {
      client.dispatchEvent(new Event("connect"))
    })
    expect(screen.getByRole("status")).toHaveTextContent("Connected")

    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Resume job" }))
    await waitFor(() => expect(resumed).toBe(run.id))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/jobs`)
    )
    await waitFor(() => expect(client.disconnected).toBe(true)) // left the page: VNC closed
  })

  it("explains when the live view can't open, and reconnects with a new link", async () => {
    let calls = 0
    serve(waiting, () => {
      calls += 1
      return calls === 1
        ? HttpResponse.json(
            {
              title: "Conflict",
              status: 409,
              detail: "this run's browser isn't available for a live view",
            },
            {
              status: 409,
              headers: { "content-type": "application/problem+json" },
            }
          )
        : HttpResponse.json(handoff)
    })
    await renderApp(url)
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Can't open the live view: this run's browser isn't available for a live view"
    )
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Reconnect" }))
    await waitFor(() => expect(rfb.instances).toHaveLength(1))
    expect(calls).toBe(2)
  })

  it("says so when the run no longer needs you", async () => {
    serve({ ...waiting, runs: [{ ...run, status: "running" }] })
    await renderApp(url)
    expect(
      await screen.findByText("This run isn't waiting for you")
    ).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Resume job" })).toBeDisabled()
    expect(rfb.instances).toHaveLength(0)
  })

  it("links browser runs that need you from the jobs panel", async () => {
    const plain = {
      ...run,
      id: "01K6RUN0000000000000000002",
      adapter: "demo_echo",
      queue: "default",
    }
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({
          items: [{ ...waiting, runs: [run, plain] }],
          next_cursor: null,
        })
      )
    )
    await renderApp(`/cases/${CASE}/jobs`)
    const links = await screen.findAllByRole("link", {
      name: "Open live browser",
    })
    expect(links).toHaveLength(1)
    expect(links[0]).toHaveAttribute("href", url)
    expect(screen.getAllByRole("button", { name: "Resume" })).toHaveLength(2)
  })
})
