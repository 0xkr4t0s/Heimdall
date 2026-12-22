import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type {
  IncidentOut,
  IncidentSummary,
  MediaTimeline,
} from "@/api/gen/types.gen"
import { writePreference } from "@/lib/preferences"
import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import type { Place } from "./model"
import { makeIncident, makeItem, makeLocation } from "./testing"

// MapLibre needs WebGL, which jsdom doesn't have; the stand-in lists the places it is given.
vi.mock("./incident-map", () => ({
  IncidentMap: ({
    places,
    selected,
    onSelect,
  }: {
    places: Place[]
    selected: string | null
    onSelect: (sha256: string) => void
  }) => (
    <div role="region" aria-label="Map">
      {places.map((p) => (
        <button
          key={p.location.entity_id}
          type="button"
          aria-pressed={p.sha256 === selected}
          onClick={() => onSelect(p.sha256)}
        >
          marker {p.number}
        </button>
      ))}
    </div>
  ),
}))

const CASE = makeCase().id
const URL = `/cases/${CASE}/incidents`

const quay = makeItem("a", "quay.jpg", "2026-10-01T10:00:00Z", {
  locations: [makeLocation()],
  apart_from: ["c".repeat(64)],
})
const clip = makeItem("b", "clip.mp4", "2026-10-02T10:00:00Z", {
  locations: [
    makeLocation({
      entity_id: "geo-2",
      name: "Footbridge",
      latitude: 51.91,
      investigation_id: null,
      evidence_sha256: "e".repeat(64),
      subject_sha256: "f".repeat(64),
    }),
  ],
})
const late = makeItem("c", "late.png", "2026-10-03T10:00:00Z", {
  apart_from: ["a".repeat(64)],
})
const fire = makeIncident({
  summary: ["Smoke over the port"],
  media: [quay, clip, late],
  together: { best: [], firm: [] },
  spread_m: 1112,
})

const summary = (
  i: IncidentOut,
  over: Partial<IncidentSummary> = {}
): IncidentSummary => ({
  entity_id: i.entity_id,
  schema: i.schema,
  name: i.name,
  media: i.media.length,
  located: i.media.filter((m) => m.locations.length > 0).length,
  updated_at: "2026-10-08T00:00:00Z",
  ...over,
})

/** A server that holds these incidents; `media` is the case's timeline. */
function serve(initial: IncidentOut[], media: MediaTimeline[] = []) {
  const held = new Map(initial.map((i) => [i.entity_id, i]))
  const sent: { method: string; path: string; body: unknown }[] = []
  const item = (sha: string) => media.find((m) => m.sha256 === sha)!
  const wrap = (shas: string[]) =>
    shas.map((sha) => ({ media: item(sha), locations: [], apart_from: [] }))
  server.use(
    http.get(api("/map/config"), () =>
      HttpResponse.json({ basemap: null, imagery: [], attribution: "" })
    ),
    http.get(api(`/cases/${CASE}/timeline`), () =>
      HttpResponse.json({
        case_id: CASE,
        items: media,
        computed_at: "2026-10-06T00:00:00Z",
      })
    ),
    http.get(api(URL), () =>
      HttpResponse.json({
        case_id: CASE,
        items: [...held.values()].map((i) => summary(i)),
        total: held.size,
      })
    ),
    http.get(api(`${URL}/:id`), ({ params }) => {
      const found = held.get(String(params.id))
      return found
        ? HttpResponse.json(found)
        : HttpResponse.json(
            { status: 404, detail: "incident not found" },
            { status: 404 }
          )
    }),
    http.post(api(URL), async ({ request }) => {
      const body = (await request.json()) as {
        name: string
        summary: string | null
        media: string[]
      }
      sent.push({ method: "POST", path: "", body })
      const made = makeIncident({
        entity_id: "hd-u-new",
        name: body.name,
        media: wrap(body.media),
      })
      held.set(made.entity_id, made)
      return HttpResponse.json(made, { status: 201 })
    }),
    http.post(api(`${URL}/:id/media`), async ({ request, params }) => {
      const body = (await request.json()) as { media: string[] }
      sent.push({ method: "POST", path: String(params.id), body })
      const before = held.get(String(params.id))!
      const after = {
        ...before,
        media: [...before.media, ...wrap(body.media)],
      }
      held.set(after.entity_id, after)
      return HttpResponse.json(after)
    }),
    http.delete(api(`${URL}/:id/media/:sha`), ({ params }) => {
      sent.push({ method: "DELETE", path: String(params.sha), body: null })
      const before = held.get(String(params.id))!
      const after = {
        ...before,
        media: before.media.filter((m) => m.media.sha256 !== params.sha),
      }
      held.set(after.entity_id, after)
      return HttpResponse.json(after)
    })
  )
  return sent
}

const row = (name: string) =>
  within(
    screen
      .getByRole("button", { name: new RegExp(name), expanded: false })
      .closest("li")!
  )

beforeEach(() => writePreference("time-display", "utc"))

describe("MV-019 the Incidents tab", () => {
  it("shows each item with its number, confirmed location and time", async () => {
    serve([fire])
    await renderApp(URL)
    expect(
      await screen.findByRole("heading", { level: 2, name: "Terminal fire" })
    ).toBeInTheDocument()
    expect(screen.getByText("Smoke over the port")).toBeInTheDocument()
    const say = screen.getByRole("list", { name: "What they say together" })
    expect(say).toHaveTextContent(
      "2 of 3 have a confirmed location, up to 1.1 km apart."
    )
    expect(say).toHaveTextContent("They can't all be from the same moment.")

    const first = row("quay\\.jpg")
    expect(
      first.getByText("Made by 1 Oct 2026, 10:00:00 UTC")
    ).toBeInTheDocument()
    expect(first.getByRole("button", { name: /North quay/ })).toHaveTextContent(
      "51.90000, 4.40000, good to 40 m"
    )
    expect(first.getByRole("link", { name: "Investigation" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/geolocate/01K6INV0000000000000000001`
    )
    expect(
      first.getByText("Can't be from the same moment as 3")
    ).toBeInTheDocument()

    // Located through a keyframe, by an investigation this case doesn't have.
    const second = row("clip\\.mp4")
    expect(second.getByText("Found from a frame or crop")).toBeInTheDocument()
    expect(second.queryByRole("link", { name: "Investigation" })).toBeNull()
    expect(second.getByRole("link", { name: "Evidence" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/evidence?sha=${"e".repeat(64)}`
    )

    const third = row("late\\.png")
    expect(third.getByText("No confirmed location")).toBeInTheDocument()
    expect(third.getByRole("button", { name: "Geolocate" })).toBeEnabled()
    expect(screen.getByRole("link", { name: "Incidents" })).toHaveAttribute(
      "aria-current",
      "page"
    )
  })

  it("ties the map to the rows by number, both ways", async () => {
    const user = userEvent.setup()
    serve([fire])
    await renderApp(URL)
    const map = await screen.findByRole("region", { name: "Map" })
    const markers = within(map).getAllByRole("button")
    expect(markers.map((m) => m.textContent)).toEqual(["marker 1", "marker 2"])
    await user.click(markers[1]!)
    expect(
      row("clip\\.mp4").getByRole("button", { name: /Footbridge/ })
    ).toHaveAttribute("aria-pressed", "true")
    await user.click(
      row("quay\\.jpg").getByRole("button", { name: /North quay/ })
    )
    expect(markers[0]).toHaveAttribute("aria-pressed", "true")
    expect(markers[1]).toHaveAttribute("aria-pressed", "false")
  })

  it("opens an item to its dates", async () => {
    const user = userEvent.setup()
    serve([fire])
    await renderApp(URL)
    await user.click(
      await screen.findByRole("button", { name: /quay\.jpg.*Made by/ })
    )
    expect(
      screen.getByRole("list", { name: "Dates of quay.jpg" })
    ).toBeInTheDocument()
  })

  it("creates an incident from chosen media and opens it", async () => {
    const user = userEvent.setup()
    const sent = serve([], [quay.media, late.media])
    const { router } = await renderApp(URL)
    expect(await screen.findByText("No incidents yet")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "New incident" }))
    const dialog = within(await screen.findByRole("dialog"))
    await user.type(dialog.getByLabelText("Name"), "Port fire")
    await user.click(await dialog.findByRole("checkbox", { name: /late\.png/ }))
    await user.click(dialog.getByRole("button", { name: "Create incident" }))
    expect(
      await screen.findByRole("heading", { level: 2, name: "Port fire" })
    ).toBeInTheDocument()
    expect(sent).toEqual([
      {
        method: "POST",
        path: "",
        body: { name: "Port fire", summary: null, media: ["c".repeat(64)] },
      },
    ])
    expect(router.state.location.search).toEqual({ event: "hd-u-new" })
    // Nothing is located, so there is no map to show.
    expect(screen.queryByRole("region", { name: "Map" })).toBeNull()
  })

  it("adds what isn't in it yet and takes an item off", async () => {
    const user = userEvent.setup()
    const sent = serve(
      [makeIncident({ media: [quay] })],
      [quay.media, clip.media]
    )
    await renderApp(URL)
    await user.click(await screen.findByRole("button", { name: "Add media" }))
    const dialog = within(await screen.findByRole("dialog"))
    const boxes = await dialog.findAllByRole("checkbox")
    expect(boxes).toHaveLength(1)
    expect(dialog.getByRole("button", { name: "Add" })).toBeDisabled()
    await user.click(boxes[0]!)
    await user.click(dialog.getByRole("button", { name: "Add" }))
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    expect(row("clip\\.mp4")).toBeDefined()

    await user.click(
      screen.getByRole("button", {
        name: "Remove quay.jpg from the incident",
      })
    )
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: /quay\.jpg.*Made by/ })
      ).toBeNull()
    )
    expect(sent.map((s) => [s.method, s.path])).toEqual([
      ["POST", "hd-u-fire"],
      ["DELETE", "a".repeat(64)],
    ])
  })

  it("shows the incident of the address, and says when there is none", async () => {
    const other = makeIncident({
      entity_id: "hd-u-other",
      name: "Another day",
      location: ["Pier 4"],
      other_documents: [
        { entity_id: "doc-1", schema: "Document", caption: "Police report" },
      ],
    })
    serve([fire, other])
    const { unmount } = await renderApp(`${URL}?event=hd-u-other`)
    expect(
      await screen.findByText("No media in this incident")
    ).toBeInTheDocument()
    expect(screen.getByText("Stated place: Pier 4")).toBeInTheDocument()
    expect(screen.getByRole("link", { name: "Police report" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/graph?root=doc-1`
    )
    const nav = within(screen.getByRole("navigation", { name: "Incidents" }))
    expect(nav.getByRole("link", { name: /Another day/ })).toHaveAttribute(
      "aria-current",
      "page"
    )
    unmount()
    await renderApp(`${URL}?event=gone`)
    expect(await screen.findByText("Incident not found")).toBeInTheDocument()
  })

  it("explains a server without the route instead of showing its 404", async () => {
    server.use(
      http.get(api(URL), () =>
        HttpResponse.json({ title: "Not Found", status: 404 }, { status: 404 })
      )
    )
    await renderApp(URL)
    expect(
      await screen.findByText("This server has no incidents yet")
    ).toBeInTheDocument()
  })
})
