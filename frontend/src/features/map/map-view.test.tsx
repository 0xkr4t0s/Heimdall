import { render, waitFor } from "@testing-library/react"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type { MapConfig } from "@/api/gen/types.gen"

// A stand-in for MapLibre (jsdom has no WebGL) that records what the view asks of it.
const calls = vi.hoisted(() => ({
  workerUrl: "" as string,
  protocols: [] as string[],
  styles: [] as { sources: Record<string, unknown> }[],
  overlay: [] as unknown[],
  removed: 0,
}))

vi.mock("maplibre-gl", () => {
  class FakeMap {
    handlers: Record<string, () => void> = {}
    constructor(opts: { style: { sources: Record<string, unknown> } }) {
      calls.styles.push(opts.style)
    }
    addControl() {}
    once(event: string, fn: () => void) {
      if (event === "style.load") fn()
    }
    setStyle(style: { sources: Record<string, unknown> }) {
      calls.styles.push(style)
    }
    getSource() {
      return { setData: (d: unknown) => calls.overlay.push(d) }
    }
    resize() {}
    remove() {
      calls.removed += 1
    }
  }
  return {
    Map: FakeMap,
    NavigationControl: class {},
    ScaleControl: class {},
    setWorkerUrl: (u: string) => {
      calls.workerUrl = u
    },
    addProtocol: (name: string) => calls.protocols.push(name),
  }
})
vi.mock("maplibre-gl/dist/maplibre-gl-worker.mjs?url", () => ({
  default: "/assets/maplibre-gl-worker.mjs",
}))
vi.mock("maplibre-gl/dist/maplibre-gl.css", () => ({}))

const { MapView } = await import("./map-view")

const config: MapConfig = {
  basemap: null,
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
  attribution: "",
}

class RO {
  observe() {}
  disconnect() {}
}
vi.stubGlobal("ResizeObserver", RO)

describe("MapView", () => {
  beforeEach(() => {
    calls.styles = []
    calls.overlay = []
  })

  it("serves its worker from our origin and reads the basemap through the pmtiles protocol", () => {
    render(<MapView config={config} imagery="sat" />)
    expect(calls.workerUrl).toBe("/assets/maplibre-gl-worker.mjs")
    expect(calls.protocols).toEqual(["pmtiles"])
    expect(Object.keys(calls.styles[0].sources)).toContain("imagery-sat")
  })

  it("restyles when the theme changes and pushes overlay data", async () => {
    const overlay = {
      type: "FeatureCollection" as const,
      features: [
        {
          type: "Feature" as const,
          properties: {},
          geometry: { type: "Point" as const, coordinates: [13.4, 52.5] },
        },
      ],
    }
    const { unmount } = render(<MapView config={config} overlay={overlay} />)
    const before = calls.styles.length
    document.documentElement.classList.add("dark")
    await waitFor(() => expect(calls.styles.length).toBeGreaterThan(before))
    expect(calls.overlay).toContainEqual(overlay)
    unmount()
    expect(calls.removed).toBeGreaterThan(0)
  })
})
