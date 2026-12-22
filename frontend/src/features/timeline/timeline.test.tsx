import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it } from "vitest"

import type { MediaCopy, MediaTimeline } from "@/api/gen/types.gen"
import { writePreference } from "@/lib/preferences"
import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  makeAccount,
  makeClaim,
  makeCopies,
  makeCopy,
  makeCopyDate,
  makeEstimate,
  makeMedia,
} from "./testing"

const CASE = makeCase().id
const URL = `/cases/${CASE}/timeline`

const serve = (items: MediaTimeline[]) =>
  server.use(
    http.get(api(URL), () =>
      HttpResponse.json({
        case_id: CASE,
        items,
        computed_at: "2026-10-06T00:00:00Z",
      })
    )
  )

const video = makeMedia({
  best: makeEstimate(null, "2026-10-01T20:00:00Z", { basis: ["first_seen:1"] }),
  claims: [
    makeClaim({
      id: "upload:r1",
      evidence_sha256: "e".repeat(64),
      job_id: "01K6JOB0000000000000000001",
      url: "https://x.com/a/status/1",
    }),
    ...[1, 2, 3, 4, 5].map((n) =>
      makeClaim({
        id: `first_seen:${n}`,
        kind: "first_seen",
        source: `Page ${n}`,
        stated: `2026-10-0${n}T20:00:00Z`,
        windows: [{ start: null, end: `2026-10-0${n}T20:00:00Z` }],
        evidence_deleted: n === 1,
      })
    ),
    makeClaim({
      id: "file:r3:0",
      kind: "file_metadata",
      relation: "at",
      trust: "low",
      source: "ExifIFD:DateTimeOriginal",
      stated: "2026-10-09T14:05:00",
      zone: "unknown",
      windows: [{ start: "2026-10-09T00:05:00Z", end: "2026-10-10T02:05:00Z" }],
      used: false,
      conflicts_with: ["upload:r1"],
      investigation_id: "01K6INV0000000000000000001",
    }),
  ],
})
const photo = makeMedia({
  sha256: "b".repeat(64),
  media_kind: "image",
  mime: "image/jpeg",
  name: "quay.jpg",
  best: makeEstimate(null, "2026-10-05T08:00:00Z", { trust: "high" }),
  claims: [
    makeClaim({
      id: "capture:b",
      kind: "capture",
      trust: "high",
      source: "Uploaded by you",
      stated: "2026-10-05T08:00:00Z",
      windows: [{ start: null, end: "2026-10-05T08:00:00Z" }],
    }),
  ],
})

const COPIES = api(`/cases/${CASE}/copies/:sha256`)
const serveCopies = (copies: MediaCopy[]) =>
  server.use(http.get(COPIES, () => HttpResponse.json(makeCopies(copies))))

beforeEach(() => {
  writePreference("time-display", "utc")
  serveCopies([])
})

describe("MV-018 the Timeline tab", () => {
  it("lists the media in the server's order with their best estimates", async () => {
    serve([video, photo])
    await renderApp(URL)
    const list = await screen.findByRole("list", { name: "Media by time" })
    const rows = within(list).getAllByRole("button", { expanded: undefined })
    const names = rows.filter((r) => r.hasAttribute("aria-expanded"))
    expect(names).toHaveLength(2)
    expect(names[0]).toHaveTextContent("harbour.mp4")
    expect(names[0]).toHaveTextContent("Made by 1 Oct 2026, 20:00:00 UTC")
    expect(names[0]).toHaveTextContent("Medium trust")
    expect(names[0]).toHaveTextContent("1 date doesn't fit")
    expect(names[1]).toHaveTextContent("quay.jpg")
    expect(names[1]).toHaveTextContent("High trust")
    expect(screen.getByRole("link", { name: "Timeline" })).toHaveAttribute(
      "aria-current",
      "page"
    )
  })

  it("shows every claim of an item with its evidence, trust and conflicts", async () => {
    serve([video, photo])
    await renderApp(URL)
    // The first item is open.
    const claims = await screen.findByRole("list", {
      name: "Dates of harbour.mp4",
    })
    const row = (text: string) =>
      within(claims).getByText(text).closest("li") as HTMLElement

    const upload = within(row("Twitter"))
    expect(
      upload.getByText("Existed by 3 Oct 2026, 10:00:00 UTC")
    ).toBeInTheDocument()
    expect(upload.getByRole("link", { name: /^Evidence/ })).toHaveAttribute(
      "href",
      `/cases/${CASE}/evidence?sha=${"e".repeat(64)}`
    )
    expect(upload.getByRole("link", { name: "Job" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/jobs/01K6JOB0000000000000000001`
    )
    expect(upload.getByRole("link", { name: "Open page" })).toHaveAttribute(
      "rel",
      "noreferrer noopener"
    )

    const earliest = within(row("Page 1"))
    expect(earliest.getByText("Sets the estimate")).toBeInTheDocument()
    expect(earliest.getByText("Its evidence was deleted")).toBeInTheDocument()

    const file = within(row("ExifIFD:DateTimeOriginal"))
    expect(
      file.getByText("Made at 9 Oct 2026, 14:05:00, time zone not given")
    ).toBeInTheDocument()
    expect(
      file.getByText(
        /Set aside: it can't be true together with posted \(existed by 3 Oct 2026, 10:00:00 UTC\)/
      )
    ).toBeInTheDocument()
    expect(file.getByRole("link", { name: "Geolocation" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/geolocate/01K6INV0000000000000000001`
    )
  })

  it("folds a long list of pages, and opens and closes items", async () => {
    const user = userEvent.setup()
    serve([video, photo])
    await renderApp(URL)
    await screen.findByText("Page 3")
    expect(screen.queryByText("Page 4")).not.toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Show 2 more pages" }))
    expect(screen.getByText("Page 5")).toBeInTheDocument()

    const photoRow = screen.getByRole("button", { name: /quay\.jpg/ })
    expect(photoRow).toHaveAttribute("aria-expanded", "false")
    await user.click(photoRow)
    expect(screen.getByText("Uploaded by you")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: /harbour\.mp4/ }))
    expect(screen.queryByText("Page 1")).not.toBeInTheDocument()
  })

  it("invites the next step when the case has no media", async () => {
    serve([])
    await renderApp(URL)
    expect(await screen.findByText("No media yet")).toBeInTheDocument()
  })

  it("shows any other failure", async () => {
    server.use(
      http.get(api(URL), () =>
        HttpResponse.json(
          { title: "Internal Server Error", status: 500 },
          { status: 500 }
        )
      )
    )
    await renderApp(URL)
    await waitFor(() =>
      expect(screen.getByText("Internal Server Error")).toBeInTheDocument()
    )
  })
})

describe("INV-010 where an item was posted", () => {
  const news = makeCopy({
    key: "https://news.example/fire",
    url: "https://news.example/fire",
    title: "News of the fire",
    domain: "news.example",
    dates: [
      makeCopyDate({
        kind: "page",
        verified: false,
        stated: "2026-10-01",
        from: "2026-09-30T10:00:00Z",
        until: "2026-10-02T12:00:00Z",
        evidence_deleted: true,
      }),
    ],
    account: null,
    may_be_earlier: true,
  })
  const undated = makeCopy({
    key: "telegram:rybar/5",
    url: "https://t.me/rybar/5",
    title: null,
    domain: "t.me",
    match: "looks_same",
    dates: [],
    account: makeAccount({
      service: "Telegram",
      username: "rybar",
      confirmed: false,
      linked: true,
    }),
  })

  it("lists the copies with their dates, what is doubtful about them, and who posted them", async () => {
    serve([video])
    serveCopies([makeCopy(), news, undated])
    await renderApp(URL)
    const list = await screen.findByRole("list", {
      name: "Copies of harbour.mp4",
    })
    const rows = within(list).getAllByRole("listitem")
    expect(rows).toHaveLength(3)
    const [first, second, third] = rows.map((r) => within(r))
    expect(
      first.getByText("Posted 3 Oct 2026, 10:00:00 UTC")
    ).toBeInTheDocument()
    expect(first.getByText("Earliest known")).toBeInTheDocument()
    expect(first.getByText("source on Twitter")).toBeInTheDocument()
    expect(first.getByRole("link", { name: "Job" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/jobs/01K6JOB0000000000000000001`
    )
    expect(second.getByText("The page says 1 Oct 2026")).toBeInTheDocument()
    expect(second.getByText("Not verified")).toBeInTheDocument()
    expect(second.getByText("May be earlier")).toBeInTheDocument()
    expect(second.getByText("Its evidence was deleted")).toBeInTheDocument()
    expect(second.queryByRole("button")).not.toBeInTheDocument()
    expect(third.getByText("No date known")).toBeInTheDocument()
    expect(
      third.getByText("rybar on Telegram, by the address of the post")
    ).toBeInTheDocument()
    expect(third.getByText("t.me · Looks the same")).toBeInTheDocument()
    expect(third.getByRole("link", { name: "In graph" })).toBeInTheDocument()
  })

  it("adds the account to the graph", async () => {
    const user = userEvent.setup()
    serve([video])
    serveCopies([makeCopy()])
    let sent: unknown
    server.use(
      http.post(`${COPIES}/account`, async ({ request, params }) => {
        sent = { sha256: params.sha256, body: await request.json() }
        serveCopies([makeCopy({ account: makeAccount({ linked: true }) })])
        return HttpResponse.json({
          account_id: "hd-1",
          caption: "source",
          media_id: "hd-2",
          link_id: "hd-3",
          created: true,
        })
      })
    )
    await renderApp(URL)
    await user.click(
      await screen.findByRole("button", {
        name: "Add account to graph: source",
      })
    )
    expect(
      await screen.findByRole("link", { name: "In graph" })
    ).toBeInTheDocument()
    expect(sent).toEqual({ sha256: video.sha256, body: { key: "twitter:1" } })
  })

  it("folds a long list, and says what to do when it is empty", async () => {
    const user = userEvent.setup()
    serve([video])
    serveCopies(
      Array.from({ length: 7 }, (_, n) =>
        makeCopy({ key: `twitter:${n}`, title: `Copy ${n}` })
      )
    )
    const { unmount } = await renderApp(URL)
    await screen.findByText("Copy 4")
    expect(screen.queryByText("Copy 5")).not.toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Show 2 more" }))
    expect(screen.getByText("Copy 6")).toBeInTheDocument()
    unmount()

    serveCopies([])
    await renderApp(URL)
    expect(await screen.findByText(/No copies known yet/)).toBeInTheDocument()
  })
})
