import { render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { MapStreaming } from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { MapStreamingSection } from "./map-streaming"

function show(first: MapStreaming) {
  let now = first
  const sent: unknown[] = []
  server.use(
    http.get(api("/map/streaming"), () => HttpResponse.json(now)),
    http.put(api("/map/streaming"), async ({ request }) => {
      const body = (await request.json()) as { on: boolean }
      sent.push(body)
      now = { on: body.on, state: "ready", detail: null }
      return HttpResponse.json(now)
    })
  )
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MapStreamingSection />
    </QueryClientProvider>
  )
  return sent
}

describe("Maps in Settings (GEO-003)", () => {
  it("switches to download only", async () => {
    const sent = show({ on: true, state: "ready", detail: null })
    const toggle = await screen.findByRole("switch", {
      name: "Load maps as I look around",
    })
    expect(toggle).toBeChecked()
    await userEvent.setup().click(toggle)
    expect(
      await screen.findByText(/only what is already on your server/)
    ).toBeInTheDocument()
    expect(sent).toEqual([{ on: false }])
    expect(toggle).not.toBeChecked()
  })

  it("says why the world map isn't there yet", async () => {
    show({ on: true, state: "failed", detail: "route vpn is down" })
    expect(await screen.findByText(/route vpn is down/)).toBeInTheDocument()
  })
})
