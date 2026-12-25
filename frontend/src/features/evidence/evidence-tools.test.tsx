import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  EvidenceOut,
  EvidenceToolOut,
  EvidenceToolsOut,
  FoundOut,
  InvestigationView,
  LastRunOut,
} from "@/api/gen/types.gen"
import { foundText } from "@/features/jobs/last-run"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = makeCase().id
const IMAGE = makeEvidence()

const found = (
  kind: string,
  count: number,
  over: Partial<FoundOut> = {}
): FoundOut => ({ kind, count, found: count, says: [], ...over })

const ran = (over: Partial<LastRunOut> = {}): LastRunOut => ({
  run_id: "r1",
  job_id: "j1",
  status: "succeeded",
  error_class: null,
  error_message: null,
  created_at: "2026-10-03T08:39:00Z",
  finished_at: "2026-10-03T08:39:09Z",
  results: [],
  ...over,
})

const tool = (over: Partial<EvidenceToolOut>): EvidenceToolOut => ({
  adapter: "media_ocr",
  title: "Text in images",
  answers: "read",
  input: { image_sha256: IMAGE.sha256 },
  recipe: null,
  blocked: null,
  last_run: null,
  ...over,
})

const YANDEX = tool({
  adapter: "revimg_yandex",
  title: "Yandex",
  answers: "find",
})

const investigation: InvestigationView = {
  id: "01K6NV00000000000000000001",
  case_id: CASE,
  subject_sha256: IMAGE.sha256,
  subject_kind: "image",
  title: "frame.png",
  status: "waiting",
  mode: "autopilot",
  budget: { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400000 },
  used: { rounds: 0, tool_calls: 0, input_tokens: 0, output_tokens: 0 },
  skills: [],
  created_at: "2026-12-18T10:00:00Z",
  updated_at: "2026-12-18T10:00:00Z",
}

/** The Evidence tab with one item. `answer` is read at each request; what is started is kept. */
async function openItem(
  item: EvidenceOut,
  answer: () => Partial<EvidenceToolsOut>
) {
  const started: unknown[] = []
  const read = { tools: 0, evidence: 0 }
  server.use(
    http.get(api(`/cases/${CASE}/evidence`), () => {
      read.evidence += 1
      return HttpResponse.json({ items: [item], next_cursor: null })
    }),
    http.get(api(`/evidence/${item.sha256}/tools`), ({ request }) => {
      expect(new URL(request.url).searchParams.get("case_id")).toBe(CASE)
      read.tools += 1
      return HttpResponse.json({
        sha256: item.sha256,
        case_id: CASE,
        tools: [],
        investigation: null,
        ...answer(),
      })
    }),
    http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
      started.push(await request.json())
      return HttpResponse.json({ job_id: "j9" }, { status: 202 })
    })
  )
  const app = await renderApp(`/cases/${CASE}/evidence?view=list`)
  const tools = within(await screen.findByRole("region", { name: "Tools" }))
  return { ...app, tools, started, read, user: userEvent.setup() }
}

describe("tools on evidence (UI-011, GRAPH-007)", () => {
  it("groups the tools by the question they answer, with how each last ended", async () => {
    const { tools } = await openItem(IMAGE, () => ({
      investigation,
      tools: [
        tool({
          last_run: ran({ results: [found("OcrText", 1, { found: 0 })] }),
        }),
        YANDEX,
        tool({
          adapter: "revimg_google_lens",
          title: "Google Lens",
          answers: "find",
          last_run: ran({ job_id: "j2", status: "needs_human" }),
        }),
        tool({
          adapter: "media_c2pa",
          title: "Content Credentials",
          last_run: ran({
            status: "failed",
            error_class: "ToolError",
            error_message: "The file is cut short",
          }),
        }),
        tool({
          adapter: "media_loud",
          title: "Loud",
          blocked: "needs noisy actions on for this case",
        }),
      ],
    }))
    const group = (name: string) => within(tools.getByRole("region", { name }))
    const names = tools
      .getAllByRole("heading", { level: 3 })
      .map((h) => h.textContent)
    expect(names).toEqual(["Place it", "Find it elsewhere", "Read it"])

    // The investigation in progress is opened, not started again.
    expect(
      group("Place it").getByRole("link", { name: /^Open the investigation/ })
    ).toHaveAttribute("href", `/cases/${CASE}/geolocate/${investigation.id}`)
    expect(group("Place it").queryByRole("button")).toBeNull()

    const find = group("Find it elsewhere")
    expect(find.getByRole("button", { name: "Run Yandex" })).toBeEnabled()
    expect(
      find.getByRole("link", { name: "Needs you: last run of Google Lens" })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/j2`)
    expect(find.queryByRole("button", { name: /Run Google Lens/ })).toBeNull()
    expect(
      find.getByRole("link", { name: "Open the reverse search" })
    ).toBeInTheDocument()

    const readIt = group("Read it")
    expect(
      readIt.getByRole("link", {
        name: "No text found: last run of Text in images",
      })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/j1`)
    expect(readIt.getByText("The file is cut short")).toBeInTheDocument()
    expect(
      readIt.getByRole("button", { name: "Run Content Credentials again" })
    ).toBeInTheDocument()
    expect(
      readIt.getByText("Off: needs noisy actions on for this case")
    ).toBeInTheDocument()
    expect(readIt.queryByRole("button", { name: /Loud/ })).toBeNull()
  })

  it("runs a tool in place and follows it until it ends", async () => {
    let status: LastRunOut["status"] | null = null
    const { tools, started, read, router, user } = await openItem(
      IMAGE,
      () => ({
        tools: [
          {
            ...YANDEX,
            last_run:
              status &&
              ran({
                status,
                results: status === "succeeded" ? [found("RevImgHit", 12)] : [],
              }),
          },
        ],
      })
    )
    status = "running"
    await user.click(tools.getByRole("button", { name: "Run Yandex" }))
    expect(
      await tools.findByRole("link", { name: "Running: last run of Yandex" })
    ).toBeInTheDocument()
    expect(started).toEqual([
      {
        adapters: ["revimg_yandex"],
        input: { image_sha256: IMAGE.sha256 },
        recipe: null,
      },
    ])
    expect(router.state.location.pathname).toBe(`/cases/${CASE}/evidence`)
    const files = read.evidence
    status = "succeeded"
    expect(
      await tools.findByRole(
        "link",
        { name: "12 matches: last run of Yandex" },
        { timeout: 4000 }
      )
    ).toBeInTheDocument()
    // What the run may have added is read again.
    await waitFor(() => expect(read.evidence).toBeGreaterThan(files))
    expect(
      tools.getByRole("button", { name: "Run Yandex again" })
    ).toBeEnabled()
  })

  it("starts keyframes and extraction under their recipe's name", async () => {
    const video = makeEvidence({
      mime: "video/mp4",
      original_name: "clip.mp4",
    })
    const { tools, started, user } = await openItem(video, () => ({
      tools: [
        tool({
          adapter: "ai_extract",
          title: "Entity extraction",
          input: { evidence_sha256: video.sha256 },
          recipe: "entity_extraction",
        }),
        tool({
          adapter: "media_keyframes",
          title: "Video keyframes",
          answers: "find",
          input: { video_sha256: video.sha256 },
          recipe: "reverse_video_search",
        }),
      ],
    }))
    expect(
      tools.getByText("Then you pick the frames to search")
    ).toBeInTheDocument()
    expect(
      tools.queryByRole("link", { name: "Open the reverse search" })
    ).toBeNull()
    for (const name of ["Run Video keyframes", "Run Entity extraction"])
      await user.click(tools.getByRole("button", { name }))
    await waitFor(() =>
      expect(started).toEqual([
        {
          adapters: ["media_keyframes"],
          input: { video_sha256: video.sha256 },
          recipe: "reverse_video_search",
        },
        {
          adapters: ["ai_extract"],
          input: { evidence_sha256: video.sha256 },
          recipe: "entity_extraction",
        },
      ])
    )
  })

  it("offers a text to a case investigation, whose form it fills in (AI-009)", async () => {
    const post = makeEvidence({
      mime: "text/html",
      original_name: "post.html",
    })
    server.use(
      http.get(api(`/evidence/${post.sha256}`), () => HttpResponse.json(post)),
      http.get(api("/cases/:id/investigations"), () =>
        HttpResponse.json({ items: [] })
      )
    )
    const { tools, router, user, started } = await openItem(post, () => ({}))
    await user.click(
      within(tools.getByRole("region", { name: "Read it" })).getByRole("link", {
        name: "Start an investigation from it",
      })
    )
    await waitFor(() =>
      expect(router.state.location.href).toBe(
        `/cases/${CASE}/investigations?sha=${post.sha256}`
      )
    )
    expect(started).toEqual([])
  })

  it("offers the import for a table", async () => {
    const table = makeEvidence({ mime: "text/csv", original_name: "crew.csv" })
    const { tools } = await openItem(table, () => ({}))
    expect(
      tools.getByRole("link", { name: "Import into the graph" })
    ).toHaveAttribute(
      "href",
      `/cases/${CASE}/evidence/import?sha=${table.sha256}`
    )
  })

  it("only shows what ran before when the case is archived", async () => {
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    const blocked = "the case is archived"
    const { tools } = await openItem(IMAGE, () => ({
      tools: [
        tool({ blocked, last_run: ran({ results: [found("OcrText", 1)] }) }),
        { ...YANDEX, blocked },
      ],
    }))
    expect(
      await tools.findByText("This case is archived. Reopen it to run tools.")
    ).toBeInTheDocument()
    expect(tools.getByRole("link", { name: /^Text found/ })).toBeInTheDocument()
    expect(tools.queryByText("Yandex")).toBeNull()
    expect(tools.queryByRole("button")).toBeNull()
  })

  it("says when the tools can't be read, and reads them again", async () => {
    let broken = true
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [IMAGE], next_cursor: null })
      ),
      http.get(api("/evidence/:sha/tools"), () =>
        broken
          ? HttpResponse.json(
              { title: "Error", status: 500, detail: "database is down" },
              { status: 500 }
            )
          : HttpResponse.json({
              sha256: IMAGE.sha256,
              case_id: CASE,
              tools: [YANDEX],
              investigation: null,
            })
      )
    )
    await renderApp(`/cases/${CASE}/evidence?view=list`)
    const alert = await screen.findByRole("alert")
    expect(alert).toHaveTextContent("database is down")
    // The file itself can still be downloaded.
    expect(screen.getByText("Download")).toBeInTheDocument()
    broken = false
    await userEvent
      .setup()
      .click(within(alert).getByRole("button", { name: "Try again" }))
    expect(
      await screen.findByRole("button", { name: "Run Yandex" })
    ).toBeInTheDocument()
  })

  it.each([
    [[], "Nothing found"],
    [[found("RevImgHit", 1)], "1 match"],
    [[found("DnsRecord", 1200)], "1,200 results"],
    [[found("DnsRecord", 2), found("DnsRecordSet", 1)], "3 results"],
    [[found("ExtractionResult", 1, { found: 3 })], "3 entities"],
    [[found("Transcript", 1, { found: 0 })], "No speech found"],
    [
      [found("Transcript", 1, { found: 0, says: ["needs_model"] })],
      "Speech found, needs its language's model",
    ],
    [[found("ForensicCheck", 4, { found: 0 })], "Nothing marked"],
    [[found("ForensicCheck", 4, { found: 1 })], "Areas marked in 1 check"],
    [[found("MediaMetadata", 1, { found: 0 })], "Nothing useful"],
    [
      [found("MediaMetadata", 1, { says: ["position", "time"] })],
      "Position, time",
    ],
    [[found("ContentCredentials", 1, { says: ["invalid"] })], "Checks failed"],
  ])("puts results %j as %s", (results, text) => {
    expect(foundText(results)).toBe(text)
  })
})
