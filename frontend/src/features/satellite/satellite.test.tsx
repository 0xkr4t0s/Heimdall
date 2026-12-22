import { fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { AdapterOut, JobOut, ResultOut } from "@/api/gen/types.gen"
import { api, demoAdapter, makeCase, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  apart,
  comparisonOf,
  historyOf,
  pairOf,
  satelliteJob,
  satelliteName,
  scenesOf,
  searchBox,
  takenAt,
} from "./model"

const CASE = makeCase().id
const sha = (n: number) => String(n).repeat(64)

function result(kind: string, payload: object): ResultOut {
  return {
    id: `${kind}-${JSON.stringify(payload).length}-${Math.random()}`,
    run_id: "RUN1",
    kind,
    created_at: "2026-12-22T10:00:00Z",
    payload: { ...payload },
  }
}

const render = (n: number, day: string, over: object = {}) =>
  result("SentinelRender", {
    sha256: sha(n),
    scene_id: `SCENE_${n}`,
    acquired_at: `${day}T10:05:59.024000Z`,
    style: "true_color",
    resolution_m: 10,
    credit: `Contains modified Copernicus Sentinel data ${day.slice(0, 4)}`,
    cloud_cover: 3.4,
    data_share: 1,
    width: 500,
    height: 400,
    ...over,
  })

const scene = (id: string, at: string, over: object = {}) =>
  result("SentinelScene", {
    id,
    collection: "sentinel-2-l2a",
    platform: "sentinel-2b",
    acquired_at: at,
    cloud_cover: 12.3,
    coverage: 1,
    ...over,
  })

const job = (adapter: string, input: Record<string, unknown> = {}): JobOut =>
  makeJob({
    status: "succeeded",
    input,
    runs: [{ ...makeJob().runs[0], adapter, status: "succeeded" }],
  })

const three = [
  render(3, "2026-06-14"),
  render(1, "2024-05-12"),
  render(2, "2025-04-02"),
]

describe("satellite helpers (GEO-005)", () => {
  it("knows its jobs", () => {
    expect(satelliteJob(job("geo_satellite_history"))).toBe("history")
    expect(satelliteJob(job("geo_compare"))).toBe("comparison")
    expect(satelliteJob(job("geo_cdse"))).toBe("scenes")
    expect(satelliteJob(job("geo_cdse", { mode: "render" }))).toBeNull()
    expect(satelliteJob(makeJob())).toBeNull()
    expect(satelliteJob({ ...job("geo_cdse"), recipe: "nearby" })).toBeNull()
  })

  it("lists pictures oldest first, each once, and leaves out undated ones", () => {
    const history = historyOf([
      ...three,
      three[0],
      render(4, "2026-01-01", { acquired_at: null }),
    ])
    expect(history?.pictures.map((p) => p.sha256)).toEqual([
      sha(1),
      sha(2),
      sha(3),
    ])
    expect([history?.width, history?.height]).toEqual([500, 400])
    expect(historyOf([])).toBeNull()
  })

  it("compares the oldest and the newest until told otherwise, after always later", () => {
    const { pictures } = historyOf(three)!
    const pair = (before: string | null, after: string | null) => {
      const p = pairOf(pictures, before, after)!
      return [p.before.sha256[0], p.after.sha256[0]].join("")
    }
    expect(pair(null, null)).toBe("13")
    expect(pair(null, sha(2))).toBe("12")
    expect(pair(sha(2), sha(2))).toBe("23")
    expect(pair(sha(3), sha(1))).toBe("23")
    expect(pairOf(pictures.slice(0, 1), null, null)).toBeNull()
  })

  it("says how far apart two pictures are", () => {
    const { pictures } = historyOf(three)!
    expect(apart(pairOf(pictures, null, null)!)).toBe("763 days")
    const [before] = pictures
    const later = (at: string) => ({
      before,
      after: { ...before, acquired_at: at },
    })
    expect(apart(later("2024-05-13T10:05:59.024Z"))).toBe("1 day")
    expect(apart(later("2024-05-12T15:05:59.024Z"))).toBe("5 hours")
    expect(takenAt(before.acquired_at)).toBe("12 May 2024, 10:05 UTC")
  })

  it("lists each pass once, by its square that covers most, newest first", () => {
    const at = "2026-11-14T22:17:59.024000Z"
    const scenes = scenesOf([
      scene("old", "2026-11-09T22:17:31.025000Z"),
      scene("edge", at, { coverage: 0.2 }),
      scene("whole", at, { coverage: 0.9 }),
      scene("radar", at, { collection: "sentinel-1-grd", platform: null }),
    ])
    expect(scenes.map((s) => s.id)).toEqual(["whole", "radar", "old"])
    expect(scenes.map(satelliteName)).toEqual([
      "Sentinel-2B",
      "Sentinel-1",
      "Sentinel-2B",
    ])
  })

  it("draws over the searched box, or the box around the searched polygon", () => {
    expect(searchBox({ bbox: [1, 2, 3, 4] })).toEqual([1, 2, 3, 4])
    const ring = [
      [5, 1],
      [9, 2],
      [7, 6],
      [5, 1],
    ]
    expect(
      searchBox({
        bbox: null,
        polygon: { type: "Polygon", coordinates: [ring] },
      })
    ).toEqual([5, 1, 9, 6])
    expect(searchBox({})).toBeNull()
  })
})

async function open(j: JobOut, results: ResultOut[], adapters?: AdapterOut[]) {
  const started: unknown[] = []
  server.use(
    http.get(api("/jobs/:id"), ({ params }) =>
      HttpResponse.json({ ...j, id: String(params.id) })
    ),
    http.get(api("/jobs/:id/results"), () => HttpResponse.json(results)),
    http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
      started.push(await request.json())
      return HttpResponse.json({ job_id: "NEWJOB" }, { status: 202 })
    }),
    ...(adapters
      ? [http.get(api("/adapters"), () => HttpResponse.json(adapters))]
      : [])
  )
  const { router } = await renderApp(`/cases/${CASE}/jobs/${j.id}`)
  return { started, router, user: userEvent.setup() }
}

const images = () =>
  screen.getAllByRole("img").map((i) => i.getAttribute("src")!.split("/")[3][0])

describe("pictures over time (GEO-005)", () => {
  it("swipes between the oldest and the newest picture", async () => {
    await open(job("geo_satellite_history"), three)
    const divider = await screen.findByRole("slider", {
      name: "Divider between before and after",
    })
    expect(images()).toEqual(["1", "3"])
    const [before, after] = screen.getAllByRole("img")
    expect(before).toHaveAccessibleName(
      "Before: the place on 12 May 2024, 10:05 UTC"
    )
    expect(before).toHaveAttribute(
      "src",
      `/api/evidence/${sha(1)}/content?case_id=${CASE}`
    )
    expect(before.style.clipPath).toBe("inset(0 50% 0 0)")
    fireEvent.change(divider, { target: { value: "20" } })
    // Neither picture lies under the other, so missing data stays visible as missing.
    expect(before.style.clipPath).toBe("inset(0 80% 0 0)")
    expect(after.style.clipPath).toBe("inset(0 0 0 20%)")
    expect(divider).toHaveAttribute("aria-valuetext", "20% before")
    expect(screen.getByTestId("divider").style.left).toBe("20%")
    expect(
      screen.getByText(
        "Contains modified Copernicus Sentinel data 2024. Contains modified Copernicus Sentinel data 2026"
      )
    ).toBeInTheDocument()
  })

  it("says what changed between the two and outlines it (GEO-031)", async () => {
    const change = result("SceneChange", {
      verdict: "changed",
      verdict_note: null,
      summary: "A quay was built.",
      changes: [
        {
          what: "A new quay",
          before: "open water",
          after: "a grey strip",
          box: [0.1, 0.2, 0.3, 0.6],
          size_m: [1000, 220.4],
        },
      ],
      not_counted: ["browner fields"],
      hidden_share: 0.12,
      before: { sha256: sha(1) },
      after: { sha256: sha(3) },
      model: "a-model",
    })
    const { user } = await open(
      {
        ...job("geo_satellite_history"),
        recipe: "site_watch",
        recipe_run: {
          phase: "done",
          question: null,
          steps: [
            {
              key: "find",
              title: "The new scene and the last clear one",
              status: "done",
              runs: [],
              notes: [],
              chosen: [],
              investigation_id: null,
            },
          ],
        },
      },
      [...three, change]
    )
    expect(await screen.findByText("Something changed")).toBeInTheDocument()
    expect(
      screen.getByRole("heading", { name: "Site watch" })
    ).toBeInTheDocument()
    // The steps, once: in the job's own card.
    expect(
      screen.getByText("The new scene and the last clear one")
    ).toBeInTheDocument()
    expect(
      screen.getByText("A new quay, about 1.0 km by 220 m")
    ).toBeInTheDocument()
    expect(
      screen.getByText("12% of the place is hidden in one of the pictures.")
    ).toBeInTheDocument()
    const outline = screen.getByTestId("outline")
    expect([outline.style.left, outline.style.height]).toEqual(["10%", "40%"])
    // It is about these two pictures only.
    await user.selectOptions(
      screen.getByRole("combobox", { name: "Before" }),
      sha(2)
    )
    expect(screen.queryByText("Something changed")).toBeNull()
    expect(screen.queryByTestId("outline")).toBeNull()
  })

  it("changes the pair and saves it as evidence", async () => {
    const { user, started, router } = await open(
      job("geo_satellite_history"),
      three
    )
    const before = await screen.findByRole("combobox", { name: "Before" })
    const after = screen.getByRole("combobox", { name: "After" })
    expect(within(before).getAllByRole("option")).toHaveLength(2)
    expect(within(after).getAllByRole("option")).toHaveLength(2)
    await user.selectOptions(before, sha(2))
    expect(within(after).getAllByRole("option")).toHaveLength(1)
    expect(images()).toEqual(["2", "3"])
    expect(screen.getByText("438 days apart")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Save comparison" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/jobs/NEWJOB`)
    )
    expect(started).toEqual([
      {
        adapters: ["geo_compare"],
        input: { before_sha256: sha(2), after_sha256: sha(3) },
      },
    ])
  })

  it("shows the two side by side and larger", async () => {
    const { user } = await open(job("geo_satellite_history"), three)
    await user.click(
      await screen.findByRole("button", { name: "Side by side" })
    )
    expect(screen.queryByRole("slider")).toBeNull()
    expect(images()).toEqual(["1", "3"])
    await user.click(screen.getByRole("button", { name: "4×" }))
    expect(screen.getByRole("button", { name: "4×" })).toHaveAttribute(
      "aria-pressed",
      "true"
    )
  })

  it("shows a single picture without a comparison", async () => {
    await open(job("geo_satellite_history"), [
      render(1, "2024-05-12", { data_share: 0.75 }),
    ])
    expect(await screen.findByText(/Only one picture/)).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Save comparison" })).toBeNull()
    expect(screen.getByText(/data in 75% of the picture/)).toBeInTheDocument()
  })

  it("shows the job alone while there is no picture", async () => {
    await open(job("geo_satellite_history"), [])
    expect(
      await screen.findByRole("heading", {
        name: "Satellite pictures over time",
      })
    ).toBeInTheDocument()
    expect(screen.queryByRole("img")).toBeNull()
  })

  it("says why a comparison couldn't be saved", async () => {
    const { user } = await open(job("geo_satellite_history"), three)
    server.use(
      http.post(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json(
          { detail: "geo_compare: turned off" },
          { status: 409 }
        )
      )
    )
    await user.click(
      await screen.findByRole("button", { name: "Save comparison" })
    )
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "geo_compare: turned off"
    )
  })
})

describe("a saved comparison (GEO-005)", () => {
  const side = (n: number, day: string) => {
    const { sha256, scene_id, acquired_at, style, resolution_m, credit } =
      render(n, day).payload as Record<string, unknown>
    return { sha256, scene_id, acquired_at, style, resolution_m, credit }
  }
  const saved = result("SatelliteComparison", {
    sha256: sha(9),
    before: side(1, "2024-05-12"),
    after: side(3, "2026-06-14"),
    days_apart: 763,
    layout: { picture_width: 500, picture_height: 400 },
  })

  it("opens the pair in the swipe view and links to the evidence", async () => {
    expect(comparisonOf([])).toBeNull()
    await open(job("geo_compare"), [saved])
    expect(await screen.findByRole("slider")).toBeInTheDocument()
    expect(images()).toEqual(["1", "3"])
    const link = screen.getByRole("link", { name: "Comparison in Evidence" })
    expect(link.getAttribute("href")).toContain(sha(9))
    expect(screen.getByText(/763 days apart/)).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Save comparison" })).toBeNull()
  })
})

describe("the scenes of a search (GEO-005)", () => {
  const history: AdapterOut = {
    ...demoAdapter,
    name: "geo_satellite_history",
    title: "Satellite pictures over time",
  }
  const box = [13.35, 52.48, 13.45, 52.54]
  const search = job("geo_cdse", { bbox: box })
  const found = Array.from({ length: 7 }, (_, i) =>
    scene(`S2-${i + 1}`, `2026-06-0${i + 1}T10:05:59Z`)
  )
  const radar = scene("S1-1", "2026-06-09T05:00:00Z", {
    collection: "sentinel-1-grd",
    platform: "sentinel-1c",
    cloud_cover: null,
  })

  it("draws the chosen scenes over the searched box", async () => {
    const { user, started } = await open(search, found, [history])
    const boxes = await screen.findAllByRole("checkbox")
    expect(boxes).toHaveLength(7)
    expect(boxes[0]).toHaveAccessibleName(
      "7 Jun 2026, 10:05 UTC Sentinel-2B, 12% cloud, covers 100% of the area"
    )
    expect(screen.getByRole("button", { name: "Draw scenes" })).toBeDisabled()
    await user.click(boxes[0])
    await user.click(boxes[6])
    await user.selectOptions(
      screen.getByRole("combobox", { name: "Style" }),
      "swir"
    )
    await user.click(screen.getByRole("button", { name: "Draw 2 scenes" }))
    await waitFor(() =>
      expect(started).toEqual([
        {
          adapters: ["geo_satellite_history"],
          input: { bbox: box, scene_ids: ["S2-7", "S2-1"], style: "swir" },
        },
      ])
    )
  })

  it("takes at most six, and asks for no style when the kinds are mixed", async () => {
    const { user } = await open(search, [...found, radar], [history])
    const boxes = await screen.findAllByRole("checkbox")
    await user.click(boxes[0])
    const style = screen.getByRole("combobox", { name: "Style" })
    expect(within(style).getAllByRole("option")).toHaveLength(2)
    await user.click(boxes[1])
    expect(screen.queryByRole("combobox", { name: "Style" })).toBeNull()
    for (const b of boxes.slice(2, 6)) await user.click(b)
    expect(boxes[7]).toBeDisabled()
    expect(boxes[0]).toBeEnabled()
  })

  it("says why drawing is off", async () => {
    const off = {
      ...history,
      enabled: false,
      off_reason:
        "missing configuration: HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID",
    }
    const { user } = await open(search, found, [off])
    await user.click((await screen.findAllByRole("checkbox"))[0])
    expect(screen.getByRole("button", { name: "Draw 1 scene" })).toBeDisabled()
    expect(
      screen.getByText(/missing configuration: HEIMDALL_ADAPTER__GEO_CDSE/)
    ).toBeInTheDocument()
  })
})
