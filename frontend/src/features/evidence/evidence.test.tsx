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

  it("shows extracted metadata and OCR text (MV-007, MV-016)", async () => {
    const photo = makeEvidence()
    const meta = makeEvidence({
      sha256: "a".repeat(64),
      mime: "application/json",
      origin: "derived",
      derived_from_sha256: photo.sha256,
      transform: { op: "metadata", tool: "exiftool" },
    })
    const ocr = makeEvidence({
      sha256: "b".repeat(64),
      mime: "text/plain",
      origin: "derived",
      derived_from_sha256: photo.sha256,
      transform: { op: "ocr", params: { languages: ["eng", "ara"] } },
    })
    const doc = {
      summary: {
        gps: {
          latitude: 50.4501,
          longitude: 30.5234,
          altitude_m: 179,
          tag: "Composite:GPSLatitude",
        },
        gps_tags: [],
        device: [{ tag: "IFD0:Model", value: "Canon EOS R6" }],
        software: [{ tag: "IFD0:Software", value: "Adobe Photoshop 25.0" }],
        timestamps: [
          {
            kind: "created",
            tag: "QuickTime:CreateDate",
            value: "2026:09:28 11:03:11",
            iso: "2026-09-28T11:03:11+00:00",
            assumed_utc: true,
          },
        ],
      },
      exiftool: { "IFD0:Model": "Canon EOS R6", "File:MIMEType": "image/png" },
      ffprobe: null,
    }
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), ({ request }) =>
        HttpResponse.json({
          items: new URL(request.url).searchParams.get("derived_from")
            ? [ocr, meta]
            : [photo],
          next_cursor: null,
        })
      ),
      http.get(api("/evidence/:sha/content"), ({ params }) =>
        params.sha === meta.sha256
          ? HttpResponse.json(doc)
          : HttpResponse.text("Checkpoint 14\nشارع الملك فيصل\n")
      )
    )
    await renderApp(`/cases/${CASE}/evidence`)
    const metadata = await screen.findByRole("region", { name: "Metadata" })
    expect(
      await within(metadata).findByText("50.450100, 30.523400, 179 m")
    ).toBeInTheDocument()
    expect(within(metadata).getByText("Canon EOS R6")).toBeInTheDocument()
    expect(
      within(metadata).getByText("Adobe Photoshop 25.0")
    ).toBeInTheDocument()
    expect(within(metadata).getByText(/UTC by format/)).toBeInTheDocument()
    await userEvent
      .setup()
      .click(within(metadata).getByRole("button", { name: "All 2 tags" }))
    expect(within(metadata).getByText("File:MIMEType")).toBeInTheDocument()
    const text = screen.getByRole("region", { name: "Text in image" })
    const arabic = await within(text).findByText("شارع الملك فيصل")
    expect(arabic).toHaveAttribute("dir", "auto")
    expect(within(text).getByText(/eng\+ara/)).toBeInTheDocument()
  })

  it("starts metadata extraction when there is none yet", async () => {
    const photo = makeEvidence()
    let job: unknown = null
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [photo], next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
        job = await request.json()
        return HttpResponse.json(
          { job_id: "01K6JOB0000000000000000009" },
          { status: 202 }
        )
      })
    )
    await renderApp(`/cases/${CASE}/evidence`)
    const metadata = await screen.findByRole("region", { name: "Metadata" })
    await userEvent
      .setup()
      .click(within(metadata).getByRole("button", { name: "Extract metadata" }))
    await waitFor(() =>
      expect(job).toEqual({
        adapters: ["media_metadata"],
        input: { evidence_sha256: photo.sha256 },
      })
    )
    expect(
      screen.getByRole("button", { name: "Find text" })
    ).toBeInTheDocument()
  })
})
