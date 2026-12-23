import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  CaseCitation,
  GeneratedSuggestions,
  GeneratedSummary,
  NextStepOut,
} from "@/api/gen/types.gen"
import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = makeCase().id
const PAGE = "4b1d0c6a7e2f93d85c0a1e4f6b2d8c9a0e3f5a7b9c1d2e4f6a8b0c2d4e6f8a0b"

function cite(overrides: Partial<CaseCitation> = {}): CaseCitation {
  return {
    ref: "F1",
    text: "Northwind Shipping Ltd: website https://northwind.example/",
    entity_id: "hd-company",
    caption: "Northwind Shipping Ltd",
    statement_id: 5,
    note_id: null,
    evidence_sha256: PAGE,
    source: "capture_page",
    quote: null,
    ...overrides,
  }
}

const RUN = {
  provider: "anthropic",
  model: "claude-test",
  entities: 3,
  entities_total: 3,
  notes: 1,
  notes_total: 1,
  truncated: false,
  focus: "",
  dropped: [],
  job_id: "01K6JOB0000000000000000009",
  run_id: "01K6RUN0000000000000000009",
  created_at: "2026-10-12T09:00:00Z",
}

function summary(): GeneratedSummary {
  return {
    ...RUN,
    prompt: "case_summary.v1",
    sections: [
      {
        title: "Ownership",
        points: [
          {
            text: "Northwind Shipping Ltd owns the trawler Morning Star.",
            citations: [cite()],
          },
        ],
      },
    ],
    open_questions: [
      {
        text: "Who directs Northwind?",
        citations: [
          cite({
            ref: "N1",
            text: "Registry lookup pending.",
            statement_id: null,
            note_id: "01K6NOTE000000000000000001",
            evidence_sha256: null,
            source: "operator",
          }),
        ],
      },
    ],
  }
}

function suggestion(overrides: Partial<NextStepOut> = {}): NextStepOut {
  return {
    adapter: "capture_page",
    title: "Page capture",
    kind: "Url",
    value: "https://northwind.example/",
    input: { url: "https://northwind.example/" },
    entity_id: "hd-company",
    caption: "Northwind Shipping Ltd",
    noisy: false,
    why: "The company's site may name its directors.",
    citations: [cite()],
    enabled: true,
    off_reason: null,
    started_job_id: null,
    started_status: null,
    ...overrides,
  }
}

function suggestions(items: NextStepOut[]): GeneratedSuggestions {
  return {
    ...RUN,
    prompt: "suggest_pivots.v1",
    options: 4,
    suggestions: items,
  }
}

describe("case summary (AI-003, AI-002)", () => {
  it("shows the summary as AI's and not checked with its citations", async () => {
    server.use(
      http.get(api("/cases/:id/ai/summary"), () =>
        HttpResponse.json({ latest: summary(), pending_job_id: null })
      )
    )
    await renderApp(`/cases/${CASE}`)
    const card = (
      await screen.findByRole("heading", { name: "Summary" })
    ).closest("section") as HTMLElement
    expect(
      await within(card).findByText(
        "Northwind Shipping Ltd owns the trawler Morning Star."
      )
    ).toBeInTheDocument()
    expect(within(card).getByText("Not checked")).toBeInTheDocument()
    expect(within(card).getByText("Written by AI")).toBeInTheDocument()
    expect(
      within(card).getByText("claude-test · case_summary.v1")
    ).toBeInTheDocument()
    const fact = within(card).getByRole("link", {
      name: "Northwind Shipping Ltd: website https://northwind.example/",
    })
    expect(fact).toHaveAttribute("href", `/cases/${CASE}/graph?root=hd-company`)
    expect(fact.getAttribute("title")).toContain("source: capture_page")
    expect(
      within(card).getByRole("link", { name: "Note: Registry lookup pending." })
    ).toHaveAttribute("href", `/cases/${CASE}/notes`)
  })

  it("starts a summary with a focus", async () => {
    let body: unknown
    server.use(
      http.post(api("/cases/:id/ai/summary"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({ job_id: "j1" }, { status: 202 })
      })
    )
    await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    // A summary that isn't there takes no room: the button opens its card and sends nothing.
    await user.click(
      await screen.findByRole("button", { name: "Write a summary…" })
    )
    expect(screen.getByLabelText("Summary focus")).toHaveFocus()
    expect(body).toBeUndefined()
    await user.keyboard("the vessel")
    await user.click(screen.getByRole("button", { name: "Summarise case" }))
    await waitFor(() => expect(body).toEqual({ focus: "the vessel" }))
  })

  it("isn't offered when AI is off for the case, and can't be made again", async () => {
    let latest: GeneratedSummary | null = null
    server.use(
      http.get(api("/cases/:id/ai/summary"), () =>
        HttpResponse.json({ latest, pending_job_id: null })
      ),
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: "disabled" }))
      )
    )
    const first = await renderApp(`/cases/${CASE}`)
    await screen.findByText(/^Nothing yet/)
    expect(
      screen.queryByRole("button", { name: /Write a summary|Suggest what/ })
    ).not.toBeInTheDocument()
    first.unmount()

    latest = summary()
    await renderApp(`/cases/${CASE}`)
    expect(
      await screen.findByRole("button", { name: "Regenerate" })
    ).toBeDisabled()
  })
})

describe("next-step suggestions (AI-004)", () => {
  it("runs a suggestion in one click with its input", async () => {
    let body: unknown
    server.use(
      http.get(api("/cases/:id/ai/suggestions"), () =>
        HttpResponse.json({
          latest: suggestions([
            suggestion(),
            suggestion({
              adapter: "revimg_yandex",
              title: "Reverse image search (Yandex)",
              kind: "Image",
              value: PAGE,
              input: { image_sha256: PAGE },
              why: "A photo of the vessel could show where it was.",
              started_job_id: "01K6JOB0000000000000000010",
              started_status: "succeeded",
            }),
          ]),
          pending_job_id: null,
        })
      ),
      http.post(api("/cases/:id/jobs"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({ job_id: "j2" }, { status: 202 })
      })
    )
    await renderApp(`/cases/${CASE}`)
    const card = (
      await screen.findByRole("heading", { name: "Suggested next steps" })
    ).closest("section") as HTMLElement
    expect(
      await within(card).findByText(
        "The company's site may name its directors."
      )
    ).toBeInTheDocument()
    // The one that already ran links to its job instead of offering Run.
    expect(
      within(card).getByRole("link", {
        name: "Open the Reverse image search (Yandex) job",
      })
    ).toBeInTheDocument()
    await userEvent.setup().click(
      within(card).getByRole("button", {
        name: "Run Page capture on https://northwind.example/",
      })
    )
    await waitFor(() =>
      expect(body).toEqual({
        adapters: ["capture_page"],
        input: { url: "https://northwind.example/" },
      })
    )
  })

  it("won't run a noisy or switched-off suggestion", async () => {
    server.use(
      http.get(api("/cases/:id/ai/suggestions"), () =>
        HttpResponse.json({
          latest: suggestions([
            suggestion({ noisy: true }),
            suggestion({
              adapter: "revimg_yandex",
              title: "Reverse image search (Yandex)",
              value: PAGE,
              input: { image_sha256: PAGE },
              enabled: false,
              off_reason: "turned off",
            }),
          ]),
          pending_job_id: null,
        })
      )
    )
    await renderApp(`/cases/${CASE}`)
    expect(
      await screen.findByRole("button", {
        name: "Run Page capture on https://northwind.example/",
      })
    ).toBeDisabled()
    expect(
      screen.getByText("Off: needs noisy actions on for this case")
    ).toBeInTheDocument()
    expect(
      screen.getByRole("button", {
        name: `Run Reverse image search (Yandex) on ${PAGE}`,
      })
    ).toBeDisabled()
  })

  it("marks a noisy suggestion and asks before running it", async () => {
    let body: unknown
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ noisy_actions: true }))
      ),
      http.get(api("/cases/:id/ai/suggestions"), () =>
        HttpResponse.json({
          latest: suggestions([suggestion({ noisy: true })]),
          pending_job_id: null,
        })
      ),
      http.post(api("/cases/:id/jobs"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({ job_id: "j3" }, { status: 202 })
      })
    )
    await renderApp(`/cases/${CASE}`)
    expect(
      await screen.findByText("Noisy: visible to third parties")
    ).toBeInTheDocument()
    const user = userEvent.setup()
    await user.click(
      screen.getByRole("button", {
        name: "Run Page capture on https://northwind.example/",
      })
    )
    const dialog = await screen.findByRole("alertdialog")
    expect(body).toBeUndefined()
    await user.click(within(dialog).getByRole("button", { name: "Run anyway" }))
    await waitFor(() =>
      expect(body).toEqual({
        adapters: ["capture_page"],
        input: { url: "https://northwind.example/" },
      })
    )
  })

  it("follows a started run until it finishes", async () => {
    let calls = 0
    server.use(
      http.get(api("/cases/:id/ai/suggestions"), () => {
        calls += 1
        return HttpResponse.json({
          latest: suggestions([
            suggestion({
              started_job_id: "01K6JOB0000000000000000011",
              started_status: calls === 1 ? "running" : "succeeded",
            }),
          ]),
          pending_job_id: null,
        })
      })
    )
    await renderApp(`/cases/${CASE}`)
    expect(await screen.findByText("Running")).toBeInTheDocument()
    expect(
      await screen.findByText("Succeeded", undefined, { timeout: 5000 })
    ).toBeInTheDocument()
  })

  it("says when nothing is left to suggest", async () => {
    server.use(
      http.get(api("/cases/:id/ai/suggestions"), () =>
        HttpResponse.json({
          latest: { ...suggestions([]), options: 0, model: null, prompt: null },
          pending_job_id: null,
        })
      )
    )
    await renderApp(`/cases/${CASE}`)
    expect(
      await screen.findByText(/Nothing left to suggest/)
    ).toBeInTheDocument()
  })
})
