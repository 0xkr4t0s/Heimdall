import { screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { MapConfig } from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

// MapLibre needs WebGL, which jsdom doesn't have; the page around it is what we test.
vi.mock("./map-view", () => ({
  MapView: ({ imagery }: { imagery: string | null }) => (
    <div data-testid="map">imagery: {imagery ?? "none"}</div>
  ),
}))

const withBasemap: MapConfig = {
  basemap: {
    url: "/api/map/basemap.pmtiles",
    min_zoom: 0,
    max_zoom: 15,
    bounds: [-180, -85, 180, 85],
    center: [13.4, 52.5, 10],
    detail_bbox: [13.3, 52.45, 13.5, 52.55],
    build: "20261217.pmtiles",
    fetched_at: null,
    glyphs: null,
    sprite: null,
    sprites: [],
  },
  imagery: [
    {
      name: "sat",
      title: "Satellite",
      attribution: "",
      min_zoom: 0,
      max_zoom: 19,
      tiles: "/api/map/tiles/sat/{z}/{x}/{y}",
    },
  ],
  attribution: "© OpenStreetMap contributors · Protomaps",
}

describe("Map page", () => {
  it("explains how to fetch the basemap when there is none", async () => {
    server.use(
      http.get(api("/map/config"), () =>
        HttpResponse.json({
          basemap: null,
          imagery: [],
          attribution: "",
        } satisfies MapConfig)
      )
    )
    await renderApp("/map")
    expect(await screen.findByText("No basemap yet")).toBeInTheDocument()
    expect(screen.getByText(/heimdall map fetch-basemap/)).toBeInTheDocument()
    expect(screen.queryByTestId("map")).not.toBeInTheDocument()
  })

  it("shows the basemap and switches to imagery, remembering the choice", async () => {
    server.use(
      http.get(api("/map/config"), () => HttpResponse.json(withBasemap))
    )
    const user = userEvent.setup()
    await renderApp("/map")
    expect(await screen.findByTestId("map")).toHaveTextContent("imagery: none")
    expect(screen.getByText(/street level to z15/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Satellite" }))
    expect(screen.getByTestId("map")).toHaveTextContent("imagery: sat")
    expect(window.localStorage.getItem("heimdall:map.layer")).toBe("sat")
  })

  it("says that the world map installs itself, and why it can't", async () => {
    let detail: string | null = null
    server.use(
      http.get(api("/map/config"), () =>
        HttpResponse.json({
          basemap: null,
          imagery: withBasemap.imagery,
          attribution: "",
          stream: {
            tiles: "/api/map/streets/{z}/{x}/{y}",
            max_zoom: 15,
            state: detail ? "failed" : "installing",
            detail,
          },
        } satisfies MapConfig)
      )
    )
    const { unmount } = await renderApp("/map")
    expect(
      await screen.findByText("Installing the world map")
    ).toBeInTheDocument()
    expect(screen.queryByTestId("map")).not.toBeInTheDocument()
    unmount()
    detail = "route vpn is down"
    await renderApp("/map")
    expect(await screen.findByText(/route vpn is down/)).toBeInTheDocument()
  })

  it("is in the navigation", async () => {
    server.use(
      http.get(api("/map/config"), () => HttpResponse.json(withBasemap))
    )
    await renderApp("/map")
    expect(await screen.findByRole("link", { name: "Map" })).toBeInTheDocument()
  })
})
