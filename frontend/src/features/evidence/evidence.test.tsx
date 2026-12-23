import { fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import { api, makeEntry, makeEvidence, makeGroup, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = "01K6CASE000000000000000001"

describe("evidence (EVD-001/002/007)", () => {
  it("uploads a file and shows its full SHA-256 and provenance", async () => {
    const stored = makeEntry()
    let body = ""
    let items: unknown[] = []
    server.use(
      http.get(api(`/cases/${CASE}/evidence/groups`), () =>
        HttpResponse.json({ items, total: items.length, next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/evidence`), async ({ request }) => {
        // jsdom multipart bodies do not round-trip through formData(); check the raw part.
        body = await request.text()
        items = [makeGroup([stored])]
        return HttpResponse.json(stored, { status: 201 })
      })
    )
    await renderApp(`/cases/${CASE}/evidence`)
    await screen.findByText("No evidence yet")
    const file = new File(["png bytes"], "frame.png", { type: "image/png" })
    await userEvent.setup().upload(screen.getByLabelText("Upload files"), file)
    const detail = await screen.findByLabelText("Selected evidence")
    expect(within(detail).getByText(stored.sha256)).toBeInTheDocument()
    expect(within(detail).getByText("upload")).toBeInTheDocument()
    // jsdom Files lose their name crossing into undici's FormData, so check the part and type.
    expect(body).toContain('form-data; name="file"')
    expect(body).toContain("Content-Type: image/png")
  })

  it("names the tool that made an item by its title (UI-009)", async () => {
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({
          items: [
            makeEvidence({
              origin: "derived",
              adapter: "demo_echo",
              adapter_version: "1.0.0",
            }),
          ],
          next_cursor: null,
        })
      )
    )
    await renderApp(`/cases/${CASE}/evidence?view=list`)
    // In the list and in the item's details.
    expect(await screen.findAllByText("Demo echo")).toHaveLength(2)
    expect(screen.queryByText("demo_echo")).toBeNull()
  })

  it("deletes only with a written reason", async () => {
    const item = makeEvidence()
    let query = ""
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [item], next_cursor: null })
      ),
      http.delete(api("/evidence/:sha"), ({ request }) => {
        query = new URL(request.url).search
        return new HttpResponse(null, { status: 204 })
      })
    )
    await renderApp(`/cases/${CASE}/evidence?view=list`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "Delete file" }))
    const dialog = await screen.findByRole("alertdialog")
    const confirm = within(dialog).getByRole("button", { name: "Delete file" })
    expect(confirm).toBeDisabled()
    await user.type(within(dialog).getByLabelText("Reason"), "wrong upload")
    await user.click(confirm)
    await waitFor(() =>
      expect(new URLSearchParams(query).get("reason")).toBe("wrong upload")
    )
    expect(new URLSearchParams(query).get("case_id")).toBe(CASE)
  })
})

describe("near-duplicates (MV-014)", () => {
  it("flags an image that looks like evidence in another case", async () => {
    const item = makeEvidence()
    const lone = makeEvidence({
      sha256: "a".repeat(64),
      original_name: "map.png",
    })
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [item, lone], next_cursor: null })
      ),
      http.get(api(`/cases/${CASE}/near-duplicates`), () =>
        HttpResponse.json([
          {
            sha256: item.sha256,
            total: 3,
            matches: [
              {
                sha256: item.sha256,
                case_id: "01K6CASE000000000000000002",
                case_title: "Harbour video",
                distance: 0,
                mime: "image/png",
                original_name: "still.png",
                captured_at: "2026-10-02T08:00:00Z",
                origin: "upload",
                derived_from_sha256: null,
              },
              {
                sha256: "b".repeat(64),
                case_id: CASE,
                case_title: "Grain terminal fire",
                distance: 4,
                mime: "image/jpeg",
                original_name: "crop.jpg",
                captured_at: "2026-10-03T09:00:00Z",
                origin: "derived",
                derived_from_sha256: null,
              },
            ],
          },
        ])
      )
    )
    await renderApp(`/cases/${CASE}/evidence?view=list`)
    const rows = await screen.findAllByRole("row")
    const flagged = rows.find((r) => within(r).queryByText("frame.png"))
    const other = rows.find((r) => within(r).queryByText("map.png"))
    expect(
      await within(flagged!).findByText("Near-duplicate")
    ).toBeInTheDocument()
    expect(within(other!).queryByText("Near-duplicate")).not.toBeInTheDocument()
    const list = await screen.findByLabelText("Near-duplicates")
    expect(
      within(list).getByText("Looks like 3 other items")
    ).toBeInTheDocument()
    expect(
      within(list).getByRole("link", { name: "Harbour video" })
    ).toHaveAttribute("href", "/cases/01K6CASE000000000000000002/evidence")
    // The picture itself opens in the panel, also when it is in the other case.
    expect(
      within(list).getByRole("link", { name: "still.png" })
    ).toHaveAttribute(
      "href",
      `/cases/01K6CASE000000000000000002/evidence?sha=${item.sha256}`
    )
    expect(within(list).getByText(/same file/)).toBeInTheDocument()
    expect(within(list).getByText(/this case, distance 4/)).toBeInTheDocument()
    expect(within(list).getByText("and 1 more")).toBeInTheDocument()
  })
})

describe("evidence as pictures (UI-010)", () => {
  const CROP = makeEntry({
    sha256: "c".repeat(64),
    original_name: "9f2c41d0.crop.png",
    origin: "derived",
    adapter: "media_crop",
    derived_from_sha256: makeEvidence().sha256,
    transform: { op: "crop" },
  })
  const TEXT = makeEntry({
    sha256: "d".repeat(64),
    mime: "text/plain",
    original_name: "9f2c41d0.ocr.txt",
    origin: "derived",
    derived_from_sha256: makeEvidence().sha256,
    transform: { op: "ocr" },
    text_length: 10,
    excerpt: "South Quay",
  })
  const PHOTO = makeGroup([makeEntry(), CROP, TEXT])

  /** Answers with every group whose files' names hold the search, and keeps what was asked for. */
  function serve(groups = [PHOTO]) {
    const asked: URLSearchParams[] = []
    server.use(
      http.get(api(`/cases/${CASE}/evidence/groups`), ({ request }) => {
        const query = new URL(request.url).searchParams
        asked.push(query)
        const q = query.get("q") ?? ""
        const items = groups
          .map((g) => ({
            ...g,
            items: g.items.map((i) => ({
              ...i,
              matches: i.original_name!.includes(q),
            })),
          }))
          .filter((g) => g.items.some((i) => i.matches))
        return HttpResponse.json({
          items,
          total: items.length,
          next_cursor: null,
        })
      })
    )
    return asked
  }

  it("shows what was made from a photo beside it, and the details of a click", async () => {
    serve()
    const { router } = await renderApp(`/cases/${CASE}/evidence`)
    const group = await screen.findByRole("region", { name: "frame.png" })
    expect(group).toHaveTextContent("Uploaded by you")
    expect(group).toHaveTextContent("2 files made from it.")
    const tiles = within(group).getAllByRole("button")
    expect(tiles.map((t) => t.getAttribute("aria-pressed"))).toEqual([
      "true",
      "false",
      "false",
    ])
    expect(tiles[0].querySelector("img")).toHaveAttribute(
      "src",
      `/api/evidence/${makeEvidence().sha256}/thumbnail?case_id=${CASE}`
    )
    expect(tiles[2]).toHaveTextContent("South QuayText in the picture")
    expect(tiles[2].querySelector("img")).toBeNull()

    await userEvent.setup().click(tiles[1])
    const detail = screen.getByLabelText("Selected evidence")
    expect(await within(detail).findByText(CROP.sha256)).toBeInTheDocument()
    expect(router.state.location.search).toEqual({ sha: CROP.sha256 })
  })

  it("opens the panel when the details are out of sight, as on a phone", async () => {
    serve()
    server.use(http.get(api("/evidence/:sha"), () => HttpResponse.json(CROP)))
    const { router } = await renderApp(`/cases/${CASE}/evidence`)
    const tile = await screen.findByRole("button", { name: /^Crop/ })
    vi.spyOn(
      screen.getByLabelText("Selected evidence"),
      "getBoundingClientRect"
    ).mockReturnValue(new DOMRect(0, 5000, 300, 300))
    await userEvent.setup().click(tile)
    const panel = await screen.findByRole("dialog", { name: "Evidence" })
    expect(await within(panel).findByText(CROP.sha256)).toBeInTheDocument()
    expect(router.state.location.search).toEqual({})
  })

  it("falls back on a sign when the small picture can't be made", async () => {
    serve()
    await renderApp(`/cases/${CASE}/evidence`)
    const tile = await screen.findByRole("button", { name: /^Crop/ })
    fireEvent.error(tile.querySelector("img")!)
    expect(tile.querySelector("img")).toBeNull()
    expect(tile.querySelector("svg")).not.toBeNull()
  })

  it("keeps the search and the filters in the address", async () => {
    const asked = serve()
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/evidence`)
    const box = await screen.findByRole("searchbox", {
      name: "Search evidence",
    })
    await user.type(box, "ocr")
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ q: "ocr" })
    )
    // The photo stays for what was read from it, which is what the details show.
    await waitFor(() =>
      expect(
        within(screen.getByLabelText("Selected evidence")).getByText(
          TEXT.sha256
        )
      ).toBeInTheDocument()
    )
    await user.click(screen.getByRole("button", { name: "Text" }))
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ q: "ocr", kind: "text" })
    )
    await waitFor(() =>
      expect(asked.at(-1)?.toString()).toBe("q=ocr&kind=text")
    )

    await user.type(box, "xyz")
    await user.click(
      await screen.findByRole("button", { name: "Show everything" })
    )
    await waitFor(() => expect(router.state.location.search).toEqual({}))
    expect(box).toHaveValue("")
    expect(
      await screen.findByRole("region", { name: "frame.png" })
    ).toBeInTheDocument()
  })

  it("shows an item the filters leave out, and says so", async () => {
    serve()
    server.use(http.get(api("/evidence/:sha"), () => HttpResponse.json(CROP)))
    await renderApp(`/cases/${CASE}/evidence?q=zzz&sha=${CROP.sha256}`)
    const detail = await screen.findByLabelText("Selected evidence")
    expect(await within(detail).findByText(CROP.sha256)).toBeInTheDocument()
    expect(detail).toHaveTextContent("leave this file out")
    expect(screen.getByText("Nothing matches")).toBeInTheDocument()
  })

  it("keeps the search when it is shown as a list", async () => {
    serve()
    let asked = ""
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), ({ request }) => {
        asked = new URL(request.url).search
        return HttpResponse.json({ items: [TEXT], next_cursor: null })
      })
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/evidence?q=ocr`)
    await user.click(
      await screen.findByRole("button", { name: "Show as a list" })
    )
    expect(
      await screen.findByRole("button", { name: /9f2c41d0\.ocr\.txt/ })
    ).toBeInTheDocument()
    expect(asked).toBe("?q=ocr")
    expect(router.state.location.search).toEqual({ q: "ocr", view: "list" })
    expect(
      screen.getByRole("button", { name: "Show as pictures" })
    ).toBeInTheDocument()
  })

  it("marks a near-duplicate on its picture (MV-014)", async () => {
    serve()
    server.use(
      http.get(api(`/cases/${CASE}/near-duplicates`), () =>
        HttpResponse.json([{ sha256: CROP.sha256, total: 0, matches: [] }])
      )
    )
    await renderApp(`/cases/${CASE}/evidence`)
    expect(
      await screen.findByRole("button", { name: /^Crop.*Near-duplicate$/ })
    ).toBeInTheDocument()
    expect(screen.getAllByText("Near-duplicate")).toHaveLength(1)
  })

  it("saves a dropped file, but not a picture dragged from the page itself", async () => {
    serve()
    let uploads = 0
    server.use(
      http.post(api(`/cases/${CASE}/evidence`), () => {
        uploads += 1
        return HttpResponse.json(CROP, { status: 201 })
      })
    )
    const { router } = await renderApp(`/cases/${CASE}/evidence`)
    const group = await screen.findByRole("region", { name: "frame.png" })
    const file = new File(["x"], "a.png", { type: "image/png" })
    const dataTransfer = { files: [file] }
    fireEvent.dragStart(group)
    fireEvent.drop(group, { dataTransfer })
    fireEvent.dragEnd(group)
    expect(uploads).toBe(0)
    fireEvent.drop(group, { dataTransfer })
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ sha: CROP.sha256 })
    )
    expect(uploads).toBe(1)
  })
})
