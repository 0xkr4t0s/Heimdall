import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it } from "vitest"

import type { AlertOut, MonitorKind, MonitorOut } from "@/api/gen/types.gen"
import { api, demoAdapter, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  intervalText,
  reasonOf,
  reportsText,
  valueText,
  watchSchema,
} from "./model"

const monitor: MonitorOut = {
  id: "mon1",
  case_id: "c1",
  case_title: "Harbour fire",
  name: "Harbour news",
  adapter: "demo_echo",
  input: { message: "harbour fire" },
  every_s: 3600,
  severity: "info",
  media: "keep",
  media_waiting: 0,
  active: true,
  paused_by: null,
  created_at: "2026-12-20T08:00:00Z",
  last_run_at: "2026-12-22T08:00:00Z",
  last_ok_at: "2026-12-22T08:00:00Z",
  next_run_at: "2026-12-22T09:00:00Z",
  last_job_id: "job1",
  job_id: null,
  failures: 0,
  error_class: null,
  last_error: null,
  items: 12,
  unseen_alerts: 2,
}

const alert: AlertOut = {
  id: "al1",
  ts: "2026-12-22T08:00:00Z",
  kind: "changes",
  severity: "warning",
  title: "Harbour news: 1 new page, 1 changed page",
  payload: {
    job_id: "job1",
    counts: { new: 1, changed: 1, gone: 0 },
    changes: [
      {
        change: "new",
        title: "Fire at the harbour",
        url: "https://news.example/fire",
        evidence_sha256: null,
        fields: [],
      },
      {
        change: "changed",
        title: "harbour.example",
        url: "javascript:alert(1)",
        evidence_sha256: null,
        fields: [
          { field: "expires_at", before: null, after: ["2027", "2028"] },
        ],
      },
    ],
  },
  monitor_id: "mon1",
  case_id: "c1",
  case_title: "Harbour fire",
  times: 2,
  seen_at: null,
  pushed_at: null,
  push_error: null,
  rule_start_id: null,
}

const kind: MonitorKind = {
  adapter: "demo_echo",
  noun: "page",
  nouns: "pages",
  new: true,
  changed: false,
  gone: false,
  watched: [],
  unused: [],
  media: false,
}

let monitors: MonitorOut[]
let alerts: AlertOut[]
beforeEach(() => {
  monitors = [monitor]
  alerts = [alert]
  server.use(
    http.get(api("/monitors"), () => HttpResponse.json({ items: monitors })),
    http.get(api("/monitor-kinds"), () =>
      HttpResponse.json({
        items: [kind, { ...kind, adapter: "not_here" }],
        min_every_s: 900,
        max_every_s: 7_776_000,
      })
    ),
    http.get(api("/alerts"), ({ request }) => {
      const unseen = alerts.filter((a) => !a.seen_at)
      const only = new URL(request.url).searchParams.get("seen") === "false"
      return HttpResponse.json({
        items: only ? unseen : alerts,
        next_cursor: null,
        unseen_total: unseen.length,
      })
    }),
    http.get(api("/cases"), () =>
      HttpResponse.json({
        items: [makeCase({ id: "c1", title: "Harbour fire" })],
        next_cursor: null,
      })
    )
  )
})

/** The new picture of a watched place, with what the comparison came to. */
const looked = (id: string, verdict: string, title: string): AlertOut => ({
  ...alert,
  id,
  title: `Harbour news: ${title}`,
  payload: {
    job_id: "job1",
    counts: { new: 1 },
    changes: [],
    look: {
      verdict,
      summary: `About ${id}.`,
      job_id: `look-${id}`,
      since: "2026-12-14T10:20:21Z",
    },
  },
})

describe("alerts (CORE-009)", () => {
  it("shows a change with its pictures, and what was no alert under the monitor (GEO-031)", async () => {
    const user = userEvent.setup()
    alerts = [
      looked("one", "changed", "something changed since 2026-12-14"),
      {
        ...looked("two", "no_visible_change", "no visible change"),
        seen_at: "2026-12-20T08:00:00Z",
      },
    ]
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: alerts[0].title })
    expect(card).toHaveTextContent("About one.")
    expect(
      within(card).getByRole("link", { name: "See before and after" })
    ).toHaveAttribute("href", "/cases/c1/jobs/look-one")
    expect(screen.queryByText("About two.")).toBeNull()
    await user.click(screen.getByRole("button", { name: "Show what it found" }))
    const list = await screen.findByRole("list", {
      name: "What Harbour news found",
    })
    expect(within(list).getByText("About two.")).toBeInTheDocument()
    expect(within(list).getByText(/^no visible change/)).toBeInTheDocument()
  })

  it("says what is new and what changed, and links only to web pages", async () => {
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: alert.title })
    expect(
      within(card).getByRole("link", { name: "Fire at the harbour" })
    ).toHaveAttribute("href", "https://news.example/fire")
    expect(
      within(card).queryByRole("link", { name: "harbour.example" })
    ).toBeNull()
    expect(card).toHaveTextContent("expires at: none, now 2027, 2028")
    expect(card).toHaveTextContent("raised 2 times")
    expect(
      within(card).getByRole("link", { name: "Open the check" })
    ).toHaveAttribute("href", "/cases/c1/jobs/job1")
  })

  it("takes an alert off the list once it is seen, and keeps it under All", async () => {
    const user = userEvent.setup()
    let body: unknown
    server.use(
      http.post(api("/alerts/seen"), async ({ request }) => {
        body = await request.json()
        alerts = [{ ...alert, seen_at: "2026-12-22T09:00:00Z" }]
        return HttpResponse.json({ seen: 1, unseen_total: 0 })
      })
    )
    await renderApp("/monitors")
    await user.click(
      await screen.findByRole("button", { name: "Mark as seen" })
    )
    expect(await screen.findByText("No new alerts.")).toBeInTheDocument()
    expect(body).toEqual({ ids: ["al1"] })
    await user.click(screen.getByRole("button", { name: "All" }))
    expect(
      await screen.findByRole("listitem", { name: alert.title })
    ).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Mark as seen" })).toBeNull()
  })

  it("says who did what in an area (GEO-007)", async () => {
    const event = {
      what: "enter",
      how: "crossed",
      kind: "vessel",
      id: "244000001",
      name: "NORDIC STAR",
      ts: "2026-12-22T08:00:00Z",
      lat: 53.4,
      lon: -6.2,
      speed_kt: 12,
      silent_s: null,
    }
    alerts = [
      {
        ...alert,
        kind: "area",
        title: "Dublin bay: 7 entered, 1 went dark",
        monitor_id: null,
        payload: {
          area: "Dublin bay",
          area_id: "A1",
          counts: { enter: 7, dark: 1 },
          events: [
            event,
            { ...event, name: "EIN12", what: "dark", silent_s: 5400 },
            ...Array.from({ length: 4 }, (_, i) => ({
              ...event,
              name: `Ship ${i}`,
            })),
          ],
        },
      },
    ]
    const user = userEvent.setup()
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: alerts[0].title })
    expect(card).toHaveTextContent("NORDIC STAREntered")
    expect(card).toHaveTextContent("Not heard for 90 minutes")
    expect(card).not.toHaveTextContent("Ship 3")
    expect(
      within(card).getByRole("link", { name: "Open the map" })
    ).toHaveAttribute("href", "/cases/c1/map")
    await user.click(within(card).getByRole("button", { name: "Show 1 more" }))
    expect(card).toHaveTextContent("Ship 3")
    expect(card).toHaveTextContent("And 2 more.")
  })

  it("names the damaged files of an integrity alert and opens them in their case", async () => {
    const sha = "a".repeat(64)
    alerts = [
      {
        ...alert,
        kind: "integrity",
        severity: "critical",
        title: "1 evidence file failed its integrity check",
        monitor_id: null,
        case_id: null,
        case_title: null,
        payload: {
          checked: 9,
          failed: 1,
          files: [
            {
              sha256: sha,
              detail: "the hash is different",
              cases: [{ id: "c1", title: "Harbour fire" }],
            },
          ],
        },
      },
    ]
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: /integrity/ })
    expect(card).toHaveTextContent("the hash is different")
    expect(
      within(card).getByRole("link", { name: "Harbour fire" })
    ).toHaveAttribute("href", `/cases/c1/evidence?sha=${sha}`)
  })
})

describe("monitors (CORE-008)", () => {
  it("pauses a monitor and starts a check now", async () => {
    const user = userEvent.setup()
    let patch: unknown
    let checked = false
    server.use(
      http.patch(api("/monitors/mon1"), async ({ request }) => {
        patch = await request.json()
        monitors = [{ ...monitor, active: false, paused_by: "operator" }]
        return HttpResponse.json(monitors[0])
      }),
      http.post(api("/monitors/mon1/check"), () => {
        checked = true
        return HttpResponse.json(monitor, { status: 202 })
      })
    )
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: "Harbour news" })
    expect(card).toHaveTextContent("Every hour")
    expect(card).toHaveTextContent("12 known")
    expect(card).toHaveTextContent("2 new alerts")
    await user.click(within(card).getByRole("button", { name: "Check now" }))
    await waitFor(() => expect(checked).toBe(true))
    await user.click(within(card).getByRole("button", { name: "Pause" }))
    expect(
      await within(card).findByRole("button", { name: "Resume" })
    ).toBeInTheDocument()
    expect(patch).toEqual({ active: false })
    expect(within(card).queryByRole("button", { name: "Check now" })).toBeNull()
  })

  it("says that a monitor stopped by itself needs the operator, and why", async () => {
    monitors = [
      {
        ...monitor,
        active: false,
        paused_by: "system",
        error_class: "Blocked",
        last_error: "The site refused the request.",
      },
    ]
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: "Harbour news" })
    expect(card).toHaveTextContent("Stopped, needs you")
    expect(card).toHaveTextContent("The site refused the request.")
  })

  it("asks before it deletes a monitor", async () => {
    const user = userEvent.setup()
    let deleted = false
    server.use(
      http.delete(api("/monitors/mon1"), () => {
        deleted = true
        monitors = []
        return new HttpResponse(null, { status: 204 })
      })
    )
    await renderApp("/monitors")
    await user.click(await screen.findByRole("button", { name: "Delete" }))
    expect(deleted).toBe(false)
    await user.click(
      await screen.findByRole("button", { name: "Delete monitor" })
    )
    expect(
      await screen.findByText("Nothing is watched yet")
    ).toBeInTheDocument()
  })

  it("creates a monitor with a tool that can be watched and is on", async () => {
    const user = userEvent.setup()
    let body: unknown
    monitors = []
    server.use(
      http.post(api("/monitors"), async ({ request }) => {
        body = await request.json()
        monitors = [monitor]
        return HttpResponse.json(monitor, { status: 201 })
      })
    )
    await renderApp("/monitors")
    await user.click(await screen.findByRole("button", { name: "New monitor" }))
    await user.type(await screen.findByLabelText("Name"), "Harbour news")
    const tool = screen.getByLabelText("Tool")
    expect(within(tool).getAllByRole("option")).toHaveLength(1)
    expect(within(tool).getByRole("option")).toHaveTextContent(
      demoAdapter.title
    )
    await user.type(screen.getByLabelText(/^Message/), "harbour fire")
    await user.selectOptions(screen.getByLabelText("Check"), "Every hour")
    await user.click(screen.getByRole("button", { name: "Start watching" }))
    expect(
      await screen.findByRole("listitem", { name: "Harbour news" })
    ).toBeInTheDocument()
    expect(body).toMatchObject({
      case_id: "c1",
      name: "Harbour news",
      adapter: "demo_echo",
      input: { message: "harbour fire" },
      every_s: 3600,
      severity: "info",
    })
  })
})

it("leaves out of the form what a check doesn't use (TI-006)", () => {
  const schema = {
    properties: { domain: { type: "string" }, max: { type: "integer" } },
    required: ["domain"],
  }
  expect(watchSchema(schema, { ...kind, unused: ["max"] })).toEqual({
    properties: { domain: { type: "string" } },
    required: ["domain"],
  })
})
describe("followed channels (CORE-015)", () => {
  const channelKind: MonitorKind = {
    ...kind,
    noun: "post",
    nouns: "posts",
    media: true,
  }

  beforeEach(() => {
    server.use(
      http.get(api("/monitor-kinds"), () =>
        HttpResponse.json({
          items: [channelKind],
          min_every_s: 900,
          max_every_s: 7_776_000,
        })
      )
    )
  })

  it("asks what to do with new photos, and only saves them unless told otherwise", async () => {
    const user = userEvent.setup()
    const bodies: unknown[] = []
    server.use(
      http.post(api("/monitors"), async ({ request }) => {
        bodies.push(await request.json())
        return HttpResponse.json(monitor, { status: 201 })
      })
    )
    monitors = []
    await renderApp("/monitors")
    for (const choice of [null, "Search them and open a geolocation"]) {
      await user.click(screen.getByRole("button", { name: "New monitor" }))
      await user.type(await screen.findByLabelText("Name"), "Harbour")
      await user.type(screen.getByLabelText(/^Message/), "@harbour")
      const media = screen.getByLabelText("New photos and videos")
      if (choice) await user.selectOptions(media, choice)
      await user.click(screen.getByRole("button", { name: "Start watching" }))
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    }
    expect(bodies).toMatchObject([{ media: "keep" }, { media: "geolocate" }])
  })

  it("shows how many wait and changes what happens to them", async () => {
    const user = userEvent.setup()
    let patch: unknown
    monitors = [{ ...monitor, media: "geolocate", media_waiting: 3 }]
    server.use(
      http.patch(api("/monitors/mon1"), async ({ request }) => {
        patch = await request.json()
        monitors = [{ ...monitor, media: "keep", media_waiting: 0 }]
        return HttpResponse.json(monitors[0])
      })
    )
    await renderApp("/monitors")
    const card = await screen.findByRole("listitem", { name: "Harbour news" })
    expect(
      await within(card).findByText("3 waiting to be searched")
    ).toBeInTheDocument()
    const media = within(card).getByLabelText("New photos and videos")
    await user.selectOptions(media, "Only save them")
    await waitFor(() => expect(media).toHaveValue("keep"))
    expect(patch).toEqual({ media: "keep" })
    expect(within(card).queryByText(/waiting to be searched/)).toBeNull()
  })
})
describe("the words", () => {
  it("puts intervals, reports, values and reasons in words", () => {
    expect(intervalText(900)).toBe("Every 15 minutes")
    expect(intervalText(172_800)).toBe("Every 2 days")
    expect(intervalText(1000)).toBe("Every 1000 seconds")
    expect(
      reportsText({
        ...kind,
        new: false,
        changed: true,
        watched: ["expires_at"],
      })
    ).toMatch(/^Alerts you to changes to expires at\./)
    expect(valueText({ name: "Ann", org: null })).toBe("Ann")
    expect(valueText([])).toBe("none")
    expect(
      reasonOf({
        ...alert,
        kind: "audit",
        payload: { broken_at_id: 7, reason: "hash mismatch" },
      })
    ).toBe("First break at entry 7: hash mismatch")
  })
})
