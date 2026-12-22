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
  it("shows a fact check with its publisher, rating and claim (MV-010)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("FactCheckHit", {
          query: "the harbour bridge collapsed",
          url: "https://checks.example.org/harbour-bridge",
          title: "No, the harbour bridge did not collapse",
          publisher: "Example Checks",
          publisher_site: "checks.example.org",
          rating: "False",
          claim: "The harbour bridge collapsed on Monday",
          claimant: "Viral posts",
          claim_date: null,
          review_date: "2026-11-03T00:00:00Z",
        })}
      />
    )
    expect(
      screen.getByRole("link", {
        name: "No, the harbour bridge did not collapse",
      })
    ).toHaveAttribute("href", "https://checks.example.org/harbour-bridge")
    expect(screen.getByText("Example Checks · 2026-11-03")).toBeInTheDocument()
    expect(screen.getByText("False")).toBeInTheDocument()
    expect(
      screen.getByText("The harbour bridge collapsed on Monday")
    ).toBeInTheDocument()
  })

  it("shows a post with its saved photo, and says what wasn't saved (CORE-015)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("ChannelPost", {
          channel: "https://t.me/harbour",
          channel_title: "Harbour Watch",
          url: "https://t.me/harbour/7",
          posted_at: "2026-12-21T12:30:00Z",
          author: null,
          forwarded_from: "Port News",
          title: "The new crane",
          text: "The new crane\nfrom the ferry",
          media: [
            { kind: "image", url: "https://cdn.example/7.jpg", sha256: SHA },
            { kind: "video", url: null, sha256: null, left_out: "too big" },
          ],
          new: false,
        })}
      />
    )
    expect(screen.getByRole("link", { name: "The new crane" })).toHaveAttribute(
      "href",
      "https://t.me/harbour/7"
    )
    expect(
      screen.getByText(
        "Harbour Watch · 2026-12-21 12:30:00 UTC · forwarded from Port News · saved by an earlier run"
      )
    ).toBeInTheDocument()
    expect(
      screen.getByRole("img", { name: "Photo 1 of the post" })
    ).toHaveAttribute("src", `/api/evidence/${SHA}/content?case_id=${CASE}`)
    expect(screen.getByText("Video not saved: too big")).toBeInTheDocument()
  })

  it("says when a channel's older posts may be missing (CORE-015)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("FollowedChannel", {
          title: "Harbour Watch",
          description: null,
          url: "https://t.me/harbour",
          posts: 200,
          new_posts: 200,
          gap: true,
        })}
      />
    )
    expect(screen.getByText("200 posts read, 200 new")).toBeInTheDocument()
    expect(screen.getByText(/may be missing/)).toBeInTheDocument()
  })

  it("shows a past scan with a link to its report and none to the site (TI-005)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("WebsiteScan", {
          report_url: "https://urlscan.io/result/0195a000/",
          scanned_at: "2026-11-20T08:00:00.000Z",
          url: "http://example.com/",
          final_url: "https://www.example.com/",
          title: "Example Domain",
          status: 200,
          ip: "93.184.215.14",
          asn: "AS15133",
          asn_org: "EDGECAST, US",
          country: "US",
          server: null,
          visibility: "public",
          source: "phishtank",
          tags: ["phishing"],
        })}
      />
    )
    expect(screen.getAllByRole("link")).toHaveLength(1)
    expect(
      screen.getByRole("link", { name: "Example Domain" })
    ).toHaveAttribute("href", "https://urlscan.io/result/0195a000/")
    expect(
      screen.getByText("scanned 2026-11-20 08:00 UTC · HTTP 200")
    ).toBeInTheDocument()
    expect(screen.getByText("https://www.example.com/")).toBeInTheDocument()
    expect(
      screen.getByText("93.184.215.14 · AS15133 · EDGECAST, US · US")
    ).toBeInTheDocument()
    expect(screen.getByText("phishtank · phishing")).toBeInTheDocument()
  })

  it("shows a breach and says when it isn't verified (TI-003)", () => {
    const breach = {
      email: "alice@example.com",
      name: "ExampleForum",
      title: "Example Forum",
      domain: "forum.example.com",
      breach_date: "2019-05-01",
      accounts: 1234567,
      data_classes: ["Email addresses", "Passwords"],
      description: "In May 2019, the forum was breached.",
      verified: true,
      fabricated: false,
      spam_list: false,
      malware: false,
      stealer_log: false,
    }
    const { rerender } = render(
      <ResultView caseId={CASE} result={result("BreachHit", breach)} />
    )
    expect(screen.getByText("Example Forum")).toBeInTheDocument()
    expect(
      screen.getByText("forum.example.com · 2019-05-01 · 1,234,567 accounts")
    ).toBeInTheDocument()
    expect(screen.getByText("Email addresses · Passwords")).toBeInTheDocument()
    expect(screen.queryByText("Not verified")).not.toBeInTheDocument()
    rerender(
      <ResultView
        caseId={CASE}
        result={result("BreachHit", { ...breach, verified: false })}
      />
    )
    expect(screen.getByText("Not verified")).toBeInTheDocument()
  })

  it("shows a past address with the day it was seen (TI-001)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("PassiveDnsHit", {
          domain: "harbour.example.com",
          ip_address: "8.8.4.4",
          seen_at: "2020-09-07T09:35:48+00:00",
          resolver: "VirusTotal",
        })}
      />
    )
    expect(screen.getByText("harbour.example.com")).toBeInTheDocument()
    expect(screen.getByText("8.8.4.4")).toBeInTheDocument()
    expect(screen.getByText("Seen 2020-09-07 · VirusTotal")).toBeInTheDocument()
  })

  it("lists what runs on an address by port (TI-002)", () => {
    render(
      <ResultView
        caseId={CASE}
        result={result("HostReport", {
          ip: "8.8.4.4",
          asn: "AS64500",
          network: "Example Hosting Ltd",
          location: null,
          operating_system: null,
          names: ["mail.example.com"],
          labels: [],
          services: [
            {
              port: 443,
              transport: "tcp",
              protocol: "HTTP",
              software: ["nginx 1.24.0"],
              certificate_sha256: null,
              scanned_at: "2026-12-21T04:05:06Z",
            },
          ],
        })}
      />
    )
    expect(
      screen.getByText("Example Hosting Ltd · AS64500")
    ).toBeInTheDocument()
    expect(screen.getByText("443/tcp").nextSibling).toHaveTextContent(
      "HTTP · nginx 1.24.0 · seen 2026-12-21"
    )
    expect(screen.queryByText("Location")).not.toBeInTheDocument()
  })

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

  const credentials = {
    media_sha256: SHA,
    kind: "image",
    mime: "image/jpeg",
    status: "valid",
    meaning: "Anyone can make such a signature under any name.",
    remote_url: null,
    manifests: [
      {
        label: "urn:c2pa:edit",
        title: "edited.jpg",
        generator: "Test editor 1.0",
        signer: {
          name: "Test signer",
          organization: "Example Inc",
          serial: "1",
          algorithm: "Es256",
          time: "2026-12-01T10:00:00Z",
          time_trusted: false,
          revoked: null,
        },
        actions: [
          {
            action: "c2pa.color_adjustments",
            when: null,
            software: "Test editor",
            source_type: "compositeWithTrainedAlgorithmicMedia",
            description: null,
          },
        ],
        ingredients: [
          {
            title: "original.jpg",
            format: "image/jpeg",
            relationship: "parentOf",
            manifest: "urn:c2pa:original",
            problems: [
              {
                code: "assertion.dataHash.mismatch",
                explanation: "asset hash error",
              },
            ],
          },
        ],
      },
      {
        label: "urn:c2pa:original",
        title: "original.jpg",
        generator: null,
        signer: null,
        actions: [],
        ingredients: [],
      },
    ],
    problems: [
      {
        code: "signingCredential.untrusted",
        explanation: "signing certificate untrusted",
      },
    ],
    ai_claimed: true,
    tool: "heimdall-c2pa 1.0.0 (c2pa 0.92.9, trust list 2026-12-22)",
    evidence: SHA,
  }

  it("shows signer, claims, status and what the status means (MV-017)", () => {
    render(
      <ResultView
        result={result("ContentCredentials", credentials)}
        caseId={CASE}
      />
    )
    expect(
      screen.getByText(/intact, signer not on the trust list/)
    ).toBeInTheDocument()
    expect(screen.getByText(/Anyone can make/)).toBeInTheDocument()
    expect(screen.getByText("Test signer, Example Inc")).toBeInTheDocument()
    expect(
      screen.getByText(/time stamp authority not on the trust list/)
    ).toBeInTheDocument()
    expect(
      screen.getByText(
        "color adjustments · compositeWithTrainedAlgorithmicMedia · Test editor"
      )
    ).toBeInTheDocument()
    expect(screen.getByText(/AI made some or all/)).toBeInTheDocument()
    expect(
      screen.getByText(/Made from original.jpg with its own credentials/)
    ).toBeInTheDocument()
    expect(
      screen.getByText(/failed when added: asset hash error/)
    ).toBeInTheDocument()
    expect(
      screen.getByText(/signing certificate untrusted/)
    ).toBeInTheDocument()
  })

  it("says a missing manifest proves nothing, and links to no remote one (MV-017)", () => {
    const empty = {
      ...credentials,
      manifests: [],
      problems: [],
      ai_claimed: false,
      evidence: null,
    }
    const { unmount } = render(
      <ResultView
        caseId={CASE}
        result={result("ContentCredentials", {
          ...empty,
          status: "none",
          meaning: "This file has no Content Credentials. That proves nothing.",
        })}
      />
    )
    expect(screen.getByText(/none found/)).toBeInTheDocument()
    expect(screen.getByText(/That proves nothing/)).toBeInTheDocument()
    expect(screen.queryByText("Signed by")).not.toBeInTheDocument()
    unmount()
    render(
      <ResultView
        caseId={CASE}
        result={result("ContentCredentials", {
          ...empty,
          status: "remote",
          remote_url: "https://manifests.example/a.c2pa",
        })}
      />
    )
    expect(
      screen.getByText("https://manifests.example/a.c2pa")
    ).toBeInTheDocument()
    expect(screen.queryByRole("link")).not.toBeInTheDocument()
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

  it("shows the accounts of an email address (INV-004)", () => {
    const empty = {
      email: "alice@example.com",
      username: null,
      profile_url: null,
      method: null,
      control: null,
      recovery_email: null,
      recovery_phone: null,
      name: null,
      bio: null,
      location: null,
      job_title: null,
      company: null,
      avatar_url: null,
      created_at: null,
      links: [],
    }
    const { rerender } = render(
      <ResultView
        caseId={CASE}
        result={result("EmailAccount", {
          ...empty,
          platform: "Gravatar",
          found_by: "gravatar",
          username: "aliceexample",
          profile_url: "https://gravatar.com/aliceexample",
          job_title: "Photographer",
          company: "Example Pictures",
          links: [{ service: "GitHub", url: "https://github.com/alice" }],
        })}
      />
    )
    expect(
      screen.getByRole("link", { name: "https://gravatar.com/aliceexample" })
    ).toHaveAttribute("rel", "noreferrer noopener")
    expect(
      screen.getByText("Photographer, Example Pictures")
    ).toBeInTheDocument()
    expect(
      screen.getByText("GitHub https://github.com/alice")
    ).toBeInTheDocument()

    rerender(
      <ResultView
        caseId={CASE}
        result={result("EmailAccount", {
          ...empty,
          platform: "shop.example",
          found_by: "holehe",
          method: "register",
          control: "unanswered",
          recovery_phone: "+44 *** 12",
        })}
      />
    )
    expect(screen.getByText("shop.example")).toBeInTheDocument()
    expect(screen.getByText("alice@example.com")).toBeInTheDocument()
    expect(
      screen.getByText(/holehe · asked by register · less certain/)
    ).toBeInTheDocument()
    expect(screen.getByText("+44 *** 12")).toBeInTheDocument()
    expect(screen.queryByRole("link")).toBeNull()
  })

  it("shows an avatar from the case's copy and why it isn't compared (INV-003)", () => {
    const avatar = {
      account: "hd-1",
      platform: "GitHub",
      username: "alice_example",
      url: "https://avatars.example/u/1",
      sha256: SHA,
      phash: "00ff00ff00ff00ff",
      width: 460,
      height: 460,
      compared: true,
      note: null as string | null,
    }
    const { rerender } = render(
      <ResultView caseId={CASE} result={result("AccountAvatar", avatar)} />
    )
    expect(
      screen.getByRole("img", { name: "Avatar of alice_example on GitHub" })
    ).toHaveAttribute("src", `/api/evidence/${SHA}/content?case_id=${CASE}`)
    expect(screen.getByText(/· compared with/)).toBeInTheDocument()
    const note = "a plain picture, such as an initial on a colour"
    rerender(
      <ResultView
        caseId={CASE}
        result={result("AccountAvatar", { ...avatar, compared: false, note })}
      />
    )
    expect(screen.getByText(new RegExp(`not compared: ${note}`))).toBeVisible()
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

  it("shows a conflict event with its place and article (GEO-006)", () => {
    const event = {
      event_id: "1",
      date: "2026-12-20",
      event_type: "Air strike",
      actors: ["RUSSIA"],
      lat: 49,
      lon: 32,
      place: "Ukraine",
      precision: "country",
      url: "https://news.test/a",
      mentions: 17,
    }
    render(<ResultView result={result("ConflictEvent", event)} caseId={CASE} />)
    expect(screen.getByText("Air strike, Ukraine")).toBeInTheDocument()
    expect(
      screen.getByText(
        /2026-12-20 · 49.0000, 32.0000 \(the middle of the country\)/
      )
    ).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "https://news.test/a" })
    ).toHaveAttribute("href", "https://news.test/a")
  })

  const phone = {
    searched: "020 7946 0018",
    e164: "+442079460018",
    calling_code: 44,
    country: "GB",
    country_name: "United Kingdom",
    possible_countries: [],
    line_type: "fixed_line",
    valid: true,
    problem: null,
    extension: null,
    variants: [
      { style: "E.164", text: "+442079460018" },
      { style: "National", text: "020-7946-0018" },
    ],
    search_query: '"+442079460018" OR "020 7946 0018"',
  }

  it("shows a phone number's country, line type and written forms (INV-009)", () => {
    render(<ResultView result={result("PhoneNumber", phone)} caseId={CASE} />)
    expect(screen.getByText("United Kingdom (GB)")).toBeInTheDocument()
    expect(screen.getByText("Fixed line")).toBeInTheDocument()
    expect(screen.getByText("020-7946-0018")).toBeInTheDocument()
    expect(screen.getByText(phone.search_query)).toBeInTheDocument()
    expect(screen.queryByText(/Not a valid number/)).toBeNull()
  })

  it("says what is wrong with a phone number and which countries it may be of (INV-009)", () => {
    const unclear = {
      ...phone,
      calling_code: 7,
      country: null,
      country_name: null,
      possible_countries: ["Russia", "Kazakhstan"],
      line_type: null,
      valid: false,
      problem: "too short",
    }
    render(<ResultView result={result("PhoneNumber", unclear)} caseId={CASE} />)
    expect(
      screen.getByText("Not a valid number: too short")
    ).toBeInTheDocument()
    expect(
      screen.getByText("Unclear. +7 is shared by Russia, Kazakhstan")
    ).toBeInTheDocument()
  })

  it("falls back to JSON for other kinds", () => {
    render(<ResultView result={result("Echo", { step: 2 })} caseId={CASE} />)
    expect(screen.getByText('{"step":2}')).toBeInTheDocument()
  })
})
