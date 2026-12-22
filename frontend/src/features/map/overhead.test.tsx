import { screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { JobOut, MapConfig, ResultOut } from "@/api/gen/types.gen"
import { api, makeCase, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import type { MapViewProps } from "./map-view"
import {
  formatArea,
  isOverheadJob,
  overheadOverlay,
  overheadSearch,
  overheadTitle,
  type OverheadLayer,
} from "./overhead"

// MapLibre needs WebGL, which jsdom doesn't have; the stand-in lists what the view puts on the map.
vi.mock("./map-view", () => ({
  MapView: ({ overlay, picture, imagery, onMapClick }: MapViewProps) => (
    <div data-testid="map">
      <output data-testid="picture">{JSON.stringify(picture)}</output>
      <output data-testid="imagery">{String(imagery)}</output>
      <output data-testid="overlay">
        {JSON.stringify(overlay?.features.map((f) => f.properties))}
      </output>
      <button
        type="button"
        onClick={() =>
          onMapClick?.({ lng: 0, lat: 0, features: [{ key: "match:2" }] })
        }
      >
        click second place
      </button>
    </div>
  ),
}))

const CASE = makeCase().id
const SHA = "ab".repeat(32)

const layer: OverheadLayer = {
  mode: "similar",
  year: 2024,
  compare_year: null,
  patch_latitude: 35.37,
  patch_longitude: -120.05,
  size_m: 100,
  resolution_m: 20,
  heat_sha256: SHA,
  corners: [
    [-120.1, 35.4],
    [-119.9, 35.4],
    [-119.9, 35.3],
    [-120.1, 35.3],
  ],
  scale: [0.31, 0.93],
  median: 0.12,
  best: 0.93,
  covered_pct: 100,
  places: 2,
  attribution: "Embeddings by Example, CC BY 4.0",
}

function match(rank: number, latitude: number, run_id = "RUN2"): ResultOut {
  return {
    id: `${run_id}-M${rank}`,
    run_id,
    kind: "OverheadMatch",
    created_at: "2026-12-22T10:00:00Z",
    payload: {
      rank,
      mode: "similar",
      latitude,
      longitude: -119.91,
      score: 0.95 - rank / 50,
      percentile: 99.9,
      area_km2: rank === 1 ? 2.24 : 0.0055,
      size_m: 100,
      heat_sha256: SHA,
    },
  }
}

function heat(over: Partial<OverheadLayer> = {}, run_id = "RUN2"): ResultOut {
  return {
    ...match(0, 0, run_id),
    id: `${run_id}-L`,
    kind: "OverheadLayer",
    payload: { ...layer, ...over },
  }
}

const job = (over: Partial<JobOut> = {}) =>
  makeJob({
    status: "succeeded",
    input: { mode: "similar", year: 2024 },
    runs: [{ ...makeJob().runs[0], adapter: "geo_embed", status: "succeeded" }],
    ...over,
  })

describe("overhead search helpers (GEO-027)", () => {
  it("knows its jobs", () => {
    expect(isOverheadJob(job())).toBe(true)
    expect(isOverheadJob(makeJob())).toBe(false)
  })

  it("takes the newest run's layer with its own places, best first", () => {
    const search = overheadSearch([
      heat({ year: 2020 }, "RUN1"),
      match(1, 1, "RUN1"),
      heat(),
      match(2, 35.32),
      match(1, 35.31),
    ])
    expect(search?.layer.year).toBe(2024)
    expect(search?.matches.map((m) => m.latitude)).toEqual([35.31, 35.32])
    expect(overheadSearch([match(1, 1)])).toBeNull()
  })

  it("says what was looked for", () => {
    expect(overheadTitle(layer)).toBe("Places that look like the patch in 2024")
    expect(
      overheadTitle({ ...layer, mode: "change", compare_year: 2019 })
    ).toBe("What changed between 2019 and 2024")
    expect(formatArea(0.0055)).toBe("5,500 m²")
    expect(formatArea(2.24)).toBe("2.2 km²")
  })

  it("draws the patch below the places and the best place on top", () => {
    const search = overheadSearch([heat(), match(1, 35.31), match(2, 35.32)])!
    const colors = { match: "blue", patch: "black", ring: "white" }
    const drawn = (s: typeof search) =>
      overheadOverlay(s, "match:2", colors).features.map((f) => [
        f.properties?.key,
        f.properties?.radius,
      ])
    expect(drawn(search)).toEqual([
      [undefined, 6],
      ["match:2", 9],
      ["match:1", 5],
    ])
    const change = { ...layer, patch_latitude: null, patch_longitude: null }
    expect(drawn({ ...search, layer: change })).toHaveLength(2)
  })
})

describe("overhead search page (GEO-027)", () => {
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

  async function open(results: ResultOut[], j = job()) {
    server.use(
      http.get(api("/map/config"), () => HttpResponse.json(config)),
      http.get(api("/jobs/:id"), () => HttpResponse.json(j)),
      http.get(api("/jobs/:id/results"), () => HttpResponse.json(results))
    )
    await renderApp(`/cases/${CASE}/jobs/${j.id}`)
  }

  it("lays the heat layer on the map and lists the places, with the attribution", async () => {
    await open([heat(), match(1, 35.31), match(2, 35.32)])
    const places = await screen.findByRole("complementary", {
      name: "Best places",
    })
    expect(
      JSON.parse((await screen.findByTestId("picture")).textContent)
    ).toEqual({
      url: `/api/evidence/${SHA}/content?case_id=${CASE}`,
      corners: layer.corners,
    })
    expect(screen.getByTestId("imagery")).toHaveTextContent("sat")
    expect(screen.getByText(layer.attribution)).toBeInTheDocument()
    expect(
      within(places)
        .getAllByRole("button")
        .map((b) => b.textContent)
    ).toEqual([
      "135.31000, -119.910002.2 km²0.93",
      "235.32000, -119.910005,500 m²0.91",
    ])
    expect(
      within(places).getByText(/Half of the area scores below 0.12/)
    ).toBeInTheDocument()
  })

  it("selects a place from the list or the map, and hides the layer", async () => {
    await open([heat(), match(1, 35.31), match(2, 35.32)])
    const user = userEvent.setup()
    const first = await screen.findByRole("button", { name: /35\.31000/ })
    await user.click(first)
    expect(first).toHaveAttribute("aria-pressed", "true")
    await user.click(screen.getByText("click second place"))
    expect(first).toHaveAttribute("aria-pressed", "false")
    expect(screen.getByRole("button", { name: /35\.32000/ })).toHaveAttribute(
      "aria-pressed",
      "true"
    )
    await user.click(screen.getByRole("switch", { name: "Heat layer" }))
    expect(screen.getByTestId("picture")).toHaveTextContent("null")
  })

  it("says when nothing stands out or part of the area has no data", async () => {
    await open([heat({ covered_pct: 61.5, places: 0 })])
    expect(await screen.findByText(/No place stands out/)).toBeInTheDocument()
    expect(
      screen.getByText(/Only 61.5% of the area has data/)
    ).toBeInTheDocument()
  })

  it("shows the job alone while there is no layer", async () => {
    await open([], job({ status: "failed" }))
    expect(
      await screen.findByText("Overhead search results")
    ).toBeInTheDocument()
    expect(await screen.findByText("Run again")).toBeInTheDocument()
    expect(screen.queryByTestId("map")).toBeNull()
  })
})
