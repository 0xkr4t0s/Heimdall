import { render, screen } from "@testing-library/react"
import { describe, expect, it } from "vitest"

import type { ResultOut } from "@/api/gen/types.gen"
import { ResultView } from "./result-view"

const SHA = "852b0022b732e58c7f422ffa2e5abd0cc3245098df64e21fa2205bc51b1731d6"

const CASE = "01K6CASE0000000000000000001"

function result(kind: string, payload: Record<string, unknown>): ResultOut {
  return {
    id: "01K6RESULT0000000000000001",
    run_id: "01K6RUN0000000000000000001",
    created_at: "2026-10-10T17:00:00Z",
    kind,
    payload,
  }
}

const created = {
  tag: "Composite:SubSecDateTimeOriginal",
  role: "created",
  raw: "2026:10:03 14:05:06.250+02:00",
  iso: "2026-10-03T14:05:06.250000+02:00",
  zone: "explicit",
}

describe("result views", () => {
  it("highlights GPS, device, software and dates of a metadata result (MV-007)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("MediaMetadata", {
          media_sha256: SHA,
          kind: "image",
          mime: "image/jpeg",
          gps: {
            latitude: 48.85837,
            longitude: 2.294481,
            altitude_m: 35.2,
            source: "Composite:GPSLatitude",
          },
          device: {
            make: "Canon",
            model: "Canon EOS 5D Mark IV",
            lens: null,
            serial: "012345678901",
          },
          software: ["Adobe Photoshop Lightroom Classic 13.0 (Windows)"],
          created,
          modified: null,
          timestamps: [created],
          width: 320,
          height: 240,
          duration_s: null,
          codecs: [],
          warnings: [],
          tags: { "IFD0:Make": "Canon" },
        })}
      />
    )
    expect(screen.getByText("48.858370, 2.294481 · 35.2 m")).toBeInTheDocument()
    expect(
      screen.getByText(/Canon Canon EOS 5D Mark IV · serial 012345678901/)
    ).toBeInTheDocument()
    expect(screen.getByText(/Lightroom Classic/)).toBeInTheDocument()
    expect(
      screen.getAllByText(/2026-10-03T14:05:06.250000\+02:00/).length
    ).toBeGreaterThan(0)
    expect(screen.getByText("unknown")).toBeInTheDocument() // no modified date
    expect(screen.getByText(/All 1 tags and 1 timestamps/)).toBeInTheDocument()
  })

  it("shows a stripped file's warning", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("MediaMetadata", {
          media_sha256: SHA,
          kind: "image",
          mime: "image/png",
          gps: null,
          device: null,
          software: [],
          created: null,
          modified: null,
          timestamps: [],
          width: 320,
          height: 240,
          duration_s: null,
          codecs: [],
          warnings: [
            "No camera, GPS or capture-date tags: the file may be stripped",
          ],
          tags: {},
        })}
      />
    )
    expect(screen.getByText(/may be stripped/)).toBeInTheDocument()
    expect(screen.getAllByText("none")).toHaveLength(3)
  })

  it("lists OCR lines with their confidence (MV-016)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("OcrText", {
          image_sha256: SHA,
          text_sha256: null,
          text: "MAIN STREET 42\nулица Ленина",
          languages: ["eng", "rus", "ara"],
          lines: [
            { text: "MAIN STREET 42", confidence: 96.1, box: [1, 2, 3, 4] },
            { text: "улица Ленина", confidence: 96.8, box: [1, 2, 3, 4] },
          ],
          mean_confidence: 96.5,
        })}
      />
    )
    expect(screen.getByText("MAIN STREET 42")).toBeInTheDocument()
    expect(screen.getByText("улица Ленина")).toBeInTheDocument()
    expect(screen.getByText("97%")).toBeInTheDocument()
    expect(screen.getByText(/mean confidence 96.5/)).toBeInTheDocument()
  })

  it("shows a username hit with its parsed profile (INV-001)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("AccountHit", {
          platform: "GitHub",
          username: "alice_example",
          id_type: "username",
          profile_url: "https://github.com/alice_example",
          found_by: ["maigret", "sherlock"],
          searched: "alice-dev",
          depth: 1,
          tags: ["coding"],
          fields: {},
          name: "Alice Example",
          bio: null,
          location: "Berlin, Germany",
          avatar_url: "https://avatars.example/u/1",
          created_at: null,
          links: ["https://alice.example.org/"],
          discovered: { alice_example: "username", "12345678": "vk_id" },
        })}
      />
    )
    expect(
      screen.getByRole("link", { name: "https://github.com/alice_example" })
    ).toHaveAttribute("rel", "noreferrer noopener")
    expect(
      screen.getByText(/maigret \+ sherlock · found via alice-dev \(hop 1\)/)
    ).toBeInTheDocument()
    expect(screen.getByText("Berlin, Germany")).toBeInTheDocument()
    expect(screen.getByText("vk_id 12345678")).toBeInTheDocument()
    expect(document.querySelector("img")).toBeNull()
  })

  const check = {
    check: "copied_areas",
    title: "Copied areas",
    image_sha256: SHA,
    overlay_sha256: "ab".repeat(32),
    width: 640,
    height: 480,
    summary: "One area appears twice.",
    reading: "Areas in the same colour match each other almost exactly.",
    advisory: true,
    regions: [
      { label: "1a", x: 40, y: 60, width: 72, height: 64 },
      { label: "1b", x: 300, y: 200, width: 72, height: 64 },
    ],
    measurements: { pairs: 1 },
  }

  it("shows a forensic check as an advisory overlay with its areas (MV-011)", () => {
    render(<ResultView result={result("ForensicCheck", check)} caseId={CASE} />)
    const overlay = screen.getByRole("img", { name: "Copied areas overlay" })
    const url = `/api/evidence/${check.overlay_sha256}/content?case_id=${CASE}`
    expect(overlay).toHaveAttribute("src", url)
    expect(overlay.closest("a")).toHaveAttribute("href", url)
    expect(screen.getByText("One area appears twice.")).toBeInTheDocument()
    expect(screen.getByText(/advisory only/)).toBeInTheDocument()
    expect(screen.getByText(check.reading)).toBeInTheDocument()
    expect(screen.getByText(/72×64 px at 300, 200/)).toBeInTheDocument()
  })

  it("shows a forensic check that found nothing without an image (MV-011)", () => {
    const nothing = {
      ...check,
      overlay_sha256: null,
      regions: [],
      summary: "No area was found twice.",
    }
    render(
      <ResultView result={result("ForensicCheck", nothing)} caseId={CASE} />
    )
    expect(screen.getByText("No area was found twice.")).toBeInTheDocument()
    expect(screen.queryByRole("img")).toBeNull()
  })

  it("falls back to JSON for other kinds", () => {
    render(<ResultView result={result("Echo", { step: 2 })} caseId={CASE} />)
    expect(screen.getByText('{"step":2}')).toBeInTheDocument()
  })
})
