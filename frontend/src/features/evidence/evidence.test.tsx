import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import { api, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = "01K6CASE000000000000000001"

describe("evidence (EVD-001/002/007)", () => {
  it("uploads a file and shows its full SHA-256 and provenance", async () => {
    const stored = makeEvidence()
    let body = ""
    let items: unknown[] = []
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items, next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/evidence`), async ({ request }) => {
        // jsdom multipart bodies do not round-trip through formData(); check the raw part.
        body = await request.text()
        items = [stored]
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
    await renderApp(`/cases/${CASE}/evidence`)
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
    await renderApp(`/cases/${CASE}/evidence`)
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
    await renderApp(`/cases/${CASE}/evidence`)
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
