import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it } from "vitest"

import type {
  CandidateView,
  EvidenceOut,
  ExploreIn,
  ExploreItem,
  GeointState,
  InboxOut,
  InvestigationView,
  LatestSummary,
  NoteOut,
  ProposalOut,
} from "@/api/gen/types.gen"
import {
  finishedJob,
  runningJob,
  waitingAlerts,
  waitingInvestigation,
  waitingMerge,
  waitingProposals,
  waitingRecipe,
  waitingRun,
} from "@/features/inbox/testing"
import { api, makeCase, makeEvidence, makeInbox, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { findingLine, openPlace, proposedLines } from "./case-says"
import { splitBrief } from "./overview-question"

const CASE = makeCase().id
const KASE = { id: CASE, title: makeCase().title }
const OTHER = { id: "01K6CASE000000000000000002", title: "Lanternfish" }
const PHOTO = "a".repeat(64)
const PAGE = "b".repeat(64)

const value = (
  text: string,
  { entity = "", evidence = PAGE, source = "ai_extract" } = {}
): ExploreItem["values"][string] => ({
  total: 1,
  values: [
    {
      value: text,
      cut: false,
      entity: entity ? { id: text, caption: entity, schema: "Image" } : null,
      sources: [source],
      evidence: [evidence],
    },
  ],
})

function item(
  id: string,
  schema: string,
  caption: string,
  values: ExploreItem["values"] = {}
): ExploreItem {
  return {
    id,
    schema,
    caption,
    case: KASE,
    marks: ["checked"],
    sources: ["ai_extract"],
    first_seen: "2026-10-03T08:00:00Z",
    last_seen: "2026-10-03T08:00:00Z",
    updated_at: "2026-10-03T08:00:00Z",
    values,
  }
}

const investigation = (
  over: Partial<InvestigationView> = {}
): InvestigationView => ({
  id: "I1",
  case_id: CASE,
  subject_sha256: PHOTO,
  subject_kind: "image",
  title: "harbor.webp",
  status: "waiting",
  mode: "autopilot",
  budget: {},
  used: {},
  skills: [],
  created_at: "2026-10-02T08:00:00Z",
  updated_at: "2026-10-02T09:00:00Z",
  ...over,
})

const candidate = (over: Partial<CandidateView> = {}): CandidateView => ({
  id: "K1",
  investigation_id: "I1",
  geom: { type: "Point", coordinates: [16.8, 42.3] },
  radius_m: 100,
  label: "South Quay",
  reasoning: "",
  rank: 1,
  score: 0.6,
  score_parts: {},
  confidence: 0.6,
  status: "proposed",
  eliminated_by: null,
  supports: ["C1", "C2"],
  contradicts: ["C3"],
  origin: "ai",
  run_id: null,
  ai_meta: null,
  entity_id: null,
  created_at: "2026-10-02T08:30:00Z",
  decided_at: null,
  ...over,
})

const state = (candidates: CandidateView[]): GeointState => ({
  investigation: investigation(),
  candidates,
  clues: [],
  steps: [],
  steps_total: 0,
})

const proposal = (
  id: string,
  caption: string,
  sha: string | null = PAGE
): ProposalOut => ({
  id,
  caption,
  entity_id: id,
  entity_schema: "Person",
  entity_live: false,
  adapter: "ai_extract",
  model: "claude-test",
  prompt: null,
  run_id: "R2",
  created_at: "2026-10-02T08:30:00Z",
  targets: {},
  statements: [
    {
      id: 1,
      prop: "name",
      prop_type: "name",
      value: caption,
      confidence: 0.7,
      evidence_sha256: sha,
      ai_meta: null,
    },
  ],
})

const summary = (questions: string[]): LatestSummary => ({
  pending_job_id: null,
  latest: {
    provider: "anthropic",
    model: "claude-test",
    prompt: "case_summary.v1",
    entities: 1,
    entities_total: 1,
    notes: 0,
    notes_total: 0,
    truncated: false,
    focus: "",
    dropped: [],
    job_id: "J9",
    run_id: "R9",
    created_at: "2026-10-02T09:00:00Z",
    sections: [],
    open_questions: questions.map((text) => ({ text, citations: [] })),
  },
})

const inbox = (over: Partial<InboxOut>) =>
  server.use(http.get(api("/inbox"), () => HttpResponse.json(makeInbox(over))))

/** The case was last left at this time. */
const lastSeen = (seen: string) =>
  localStorage.setItem(
    "heimdall:case-visits",
    JSON.stringify({ [CASE]: { since: null, seen } })
  )

const part = (name: string) => screen.findByRole("region", { name })

beforeEach(() => localStorage.clear())

describe("the question (UI-013, CORE-010)", () => {
  it("is the brief's first line, the rest under it", async () => {
    let body: unknown
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(
          makeCase({ description: "Who set the fire?\nStart with the videos." })
        )
      ),
      http.patch(api("/cases/:id"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(makeCase({ description: "Who filmed it?" }))
      })
    )
    await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    const question = await part("Who set the fire?")
    expect(question).toHaveTextContent("Start with the videos.")
    await user.click(screen.getByRole("button", { name: "Edit brief" }))
    const brief = screen.getByLabelText("Brief")
    expect(brief).toHaveValue("Who set the fire?\nStart with the videos.")
    await user.clear(brief)
    await user.type(brief, "Who filmed it?")
    await user.click(screen.getByRole("button", { name: "Save brief" }))
    expect(await part("Who filmed it?")).toBeInTheDocument()
    expect(body).toEqual({ description: "Who filmed it?" })
  })

  it("keeps a long first line as text", () => {
    const long = "word ".repeat(60).trim()
    expect(splitBrief(long)).toEqual({ question: "", rest: long })
    expect(splitBrief("  ")).toEqual({ question: "", rest: "" })
  })
})

describe("what waits in the case (UI-013, UI-007)", () => {
  it("lists only this case's items, each with the way to its action", async () => {
    inbox({
      waiting: [
        waitingRun(),
        waitingAlerts(),
        waitingRecipe(),
        waitingInvestigation(),
        waitingProposals({ case: KASE }),
        waitingInvestigation({ id: "investigation:X", case: OTHER }),
        // The merge suggestions have their own cards, with Merge and Keep apart.
        waitingMerge(),
      ],
    })
    await renderApp(`/cases/${CASE}`)
    const rows = within(await part("Waiting for you")).getAllByRole("listitem")
    expect(
      rows.map((r) => {
        const link = within(r).getByRole("link")
        return [link.textContent, link.getAttribute("href")]
      })
    ).toEqual([
      ["Answer it", "/?item=run%3AR1"],
      ["Look at it", "/?item=alerts%3AMON1"],
      ["Choose them", `/cases/${CASE}/jobs/J5`],
      ["Check it", `/cases/${CASE}/geolocate/I1/check`],
      ["Review", `/cases/${CASE}/proposals`],
    ])
    expect(rows[3]).toHaveTextContent("Check where harbor.webp was taken")
  })

  it("opens the run view of a case investigation, which may have no file", async () => {
    const goal = { goal: "Who runs the quay?", title: "Who runs the quay?" }
    inbox({
      waiting: [
        waitingInvestigation({ ...goal, subject: null, reason: "plan" }),
        waitingInvestigation({
          ...goal,
          id: "investigation:I2",
          reason: "done",
        }),
      ],
      running: [
        {
          kind: "investigation",
          id: "investigation:I3",
          investigation_id: "I3",
          case: KASE,
          since: "2026-10-03T08:00:00Z",
          round: 1,
          phase: "round",
          subject: null,
          ...goal,
        },
      ],
    })
    await renderApp(`/cases/${CASE}`)
    const waiting = within(await part("Waiting for you"))
    const run = `/cases/${CASE}/investigations`
    expect(
      waiting.getByRole("link", { name: "Read the plan" })
    ).toHaveAttribute("href", `${run}/I1`)
    expect(waiting.getByRole("link", { name: "Check it" })).toHaveAttribute(
      "href",
      `${run}/I1`
    )
    expect(
      within(await part("Latest jobs")).getByRole("link", {
        name: "Who runs the quay?",
      })
    ).toHaveAttribute("href", `${run}/I3`)
  })

  it("answers an investigation that asks something where its details are", async () => {
    inbox({ waiting: [waitingInvestigation({ reason: "outside_tools" })] })
    await renderApp(`/cases/${CASE}`)
    expect(
      await screen.findByRole("link", { name: "Answer it" })
    ).toHaveAttribute("href", "/?item=investigation%3AI1")
  })

  it("takes no room when nothing waits here, and says when the list was cut", async () => {
    inbox({ waiting: [waitingInvestigation({ case: OTHER })] })
    const first = await renderApp(`/cases/${CASE}`)
    await screen.findByText(/^Nothing yet/)
    expect(
      screen.queryByRole("region", { name: "Waiting for you" })
    ).not.toBeInTheDocument()
    first.unmount()

    inbox({
      waiting: [waitingInvestigation({ case: OTHER })],
      waiting_total: 230,
    })
    await renderApp(`/cases/${CASE}`)
    expect(await part("Waiting for you")).toHaveTextContent(
      "More may wait in this case."
    )
  })
})

describe("what the case says so far (UI-013, AI-002)", () => {
  function says({
    places = [] as ExploreItem[],
    things = [] as ExploreItem[],
    links = [] as ExploreItem[],
    total,
  }: {
    places?: ExploreItem[]
    things?: ExploreItem[]
    links?: ExploreItem[]
    total?: number
  }) {
    const asked: ExploreIn[] = []
    server.use(
      http.post(api("/explore"), async ({ request }) => {
        const body = (await request.json()) as ExploreIn
        asked.push(body)
        const find = (body.set as { find: { of?: string; where: object[] } })
          .find
        const items =
          find.of === "links"
            ? links
            : find.where.some((t) => "type" in t)
              ? places
              : things
        return HttpResponse.json({
          items,
          next_cursor: null,
          total: total ?? items.length,
        })
      })
    )
    return asked
  }

  it("lists what was checked, what wasn't and what is open, each with its source", async () => {
    const asked = says({
      places: [
        item("G1", "HdGeolocation", "South Quay", {
          name: value("South Quay"),
          subject: value("E1", { entity: "harbor.webp" }),
          investigation: value("I0"),
        }),
      ],
      things: [
        item("E2", "Person", "M. Sorel", {
          name: value("M. Sorel"),
          email: value("sorel@port.example"),
          phone: value("+4930", { source: "ti_rdap" }),
        }),
      ],
      links: [
        item("L1", "Directorship", "Directorship", {
          director: value("E2", { entity: "M. Sorel" }),
          organization: value("E3", { entity: "Quay Ltd" }),
        }),
      ],
    })
    let question: unknown
    server.use(
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({
          items: [makeEvidence({ sha256: PAGE, original_name: "page.txt" })],
          next_cursor: null,
        })
      ),
      http.get(api("/cases/:id/geoint/investigations"), () =>
        HttpResponse.json({
          items: [
            investigation(),
            investigation({ id: "I0", status: "confirmed" }),
            investigation({ id: "I2", status: "closed" }),
          ],
        })
      ),
      http.get(api("/geoint/investigations/:id"), ({ params }) =>
        params.id === "I1"
          ? HttpResponse.json(
              state([candidate(), candidate({ id: "K2", rank: 2 })])
            )
          : HttpResponse.json({ detail: "not asked for" }, { status: 500 })
      ),
      http.get(api("/cases/:id/ai/proposals"), () =>
        HttpResponse.json({
          items: [proposal("P1", "Ana Roe"), proposal("P2", "Quay Ltd")],
        })
      ),
      http.get(api("/cases/:id/ai/summary"), () =>
        HttpResponse.json(summary(["Who took the picture?"]))
      ),
      http.post(api("/questions"), async ({ request }) => {
        question = await request.json()
        return HttpResponse.json(
          { detail: "The budget is spent" },
          { status: 409 }
        )
      })
    )
    await renderApp(`/cases/${CASE}`)
    const region = await part("What this case says so far")
    await within(region).findByText(/belong in the graph/)
    await within(region).findByText(/harbor.webp was taken at South Quay.*/, {
      selector: "span:has(span)",
    })
    const rows = within(region)
      .getAllByRole("listitem")
      .map((r) => r.textContent)
    expect(rows).toEqual([
      "Checked by youharbor.webp was taken at South QuayHow it was found",
      "Checked by youM. Sorel (person): sorel@port.examplepage.txt",
      "Checked by youM. Sorel and Quay Ltd: directorshippage.txt",
      "Not checkedharbor.webp was taken at South QuayFrom the agent2 clues for it, 1 against, 1 other place fits",
      "Not checkedAna Roe and Quay Ltd belong in the graphWritten by AIpage.txt",
      "OpenWho took the picture?Written by AIAsk this case",
    ])
    expect(
      within(region).getByRole("link", { name: /^2 clues/ })
    ).toHaveAttribute("href", `/cases/${CASE}/geolocate/I1/check?candidate=K1`)
    // Only this case is ever asked about.
    for (const { set } of asked)
      expect(JSON.stringify(set)).toContain(`{"case":["${CASE}"]}`)

    await userEvent
      .setup()
      .click(within(region).getByRole("button", { name: /^Ask this case/ }))
    expect(await within(region).findByRole("alert")).toHaveTextContent(
      "The budget is spent."
    )
    expect(question).toEqual({
      question: "Who took the picture?",
      case_ids: [CASE],
    })
  })

  it("doesn't offer to ask a hosted model in a case it may not see", async () => {
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: "local_only" }))
      ),
      http.get(api("/cases/:id/ai/summary"), () =>
        HttpResponse.json(summary(["Who took the picture?"]))
      )
    )
    await renderApp(`/cases/${CASE}`)
    const region = await part("What this case says so far")
    await within(region).findByText("Who took the picture?")
    expect(within(region).queryByRole("button")).not.toBeInTheDocument()
  })

  it("lists what looks into a goal, and leads to its run view", async () => {
    const goal = investigation({
      id: "I7",
      subject_kind: "goal",
      subject_sha256: "",
      title: "Who runs the quay?",
    })
    says({
      places: [
        item("G1", "HdGeolocation", "South Quay", {
          name: value("South Quay"),
          investigation: value("I8"),
        }),
      ],
    })
    let candidates: CandidateView[] = []
    server.use(
      http.get(api("/cases/:id/investigations"), () =>
        HttpResponse.json({
          items: [goal, { ...goal, id: "I8", status: "confirmed" }],
        })
      ),
      http.get(api("/geoint/investigations/:id"), () =>
        HttpResponse.json({ ...state(candidates), investigation: goal })
      )
    )
    const run = (id: string) => `/cases/${CASE}/investigations/${id}`
    const first = await renderApp(`/cases/${CASE}`)
    const region = await part("What this case says so far")
    expect(await within(region).findByText("Who runs the quay?")).toBeVisible()
    expect(
      within(region).getByRole("link", { name: "Open the investigation" })
    ).toHaveAttribute("href", run("I7"))
    expect(
      await within(region).findByRole("link", { name: "How it was found" })
    ).toHaveAttribute("href", run("I8"))
    first.unmount()

    candidates = [candidate({ investigation_id: "I7" })]
    await renderApp(`/cases/${CASE}`)
    const again = await part("What this case says so far")
    expect(
      await within(again).findByText(/Who runs the quay\?: South Quay fits/)
    ).toBeVisible()
    expect(
      within(again).getByRole("link", { name: /^2 clues/ })
    ).toHaveAttribute("href", run("I7"))
  })

  it("says how many it leaves out", async () => {
    says({
      things: Array.from({ length: 5 }, (_, n) =>
        item(`E${n}`, "Person", `Person ${n}`)
      ),
      total: 12,
    })
    await renderApp(`/cases/${CASE}`)
    const region = await part("What this case says so far")
    // The stand-in gives the same total for things and for links.
    expect(
      await within(region).findByText(/19 more accepted findings/)
    ).toBeInTheDocument()
  })

  it("says what couldn't be read instead of that there is nothing", async () => {
    server.use(
      http.get(api("/cases/:id/ai/proposals"), () =>
        HttpResponse.json({ detail: "out of order" }, { status: 422 })
      )
    )
    await renderApp(`/cases/${CASE}`)
    const region = await part("What this case says so far")
    expect(await within(region).findByRole("alert")).toHaveTextContent(
      "Couldn't load the proposals: out of order"
    )
    await waitFor(() =>
      expect(region.querySelector("[data-slot=skeleton]")).toBeNull()
    )
    expect(within(region).queryByText(/^Nothing yet/)).not.toBeInTheDocument()
  })

  it("puts findings, places and proposals into words", () => {
    expect(findingLine(item("L", "Ownership", "Ownership")).text).toBe(
      "Ownership"
    )
    expect(findingLine(item("A", "HdIpAddress", "192.0.2.1"))).toEqual({
      text: "192.0.2.1 (IP address)",
      sha256: null,
    })
    expect(openPlace(state([candidate({ status: "eliminated" })]))).toEqual({
      text: "Where was harbor.webp taken?",
      candidate: null,
      basis: "No place yet",
    })
    expect(
      openPlace(state([candidate({ supports: [], contradicts: [] })])).basis
    ).toBe("No clue behind it")
    expect(
      proposedLines([
        ...["A", "B", "C", "D", "E"].map((n) => proposal(n, n)),
        proposal("F", "F", null),
      ])
    ).toEqual([
      { sha256: PAGE, text: "A, B, C and 2 more belong in the graph" },
      { sha256: null, text: "F belongs in the graph" },
    ])
  })
})

describe("since you were last here (UI-013)", () => {
  it("counts from the case's own last visit, failures included", async () => {
    lastSeen("2026-10-03T07:00:00.000Z")
    const asked: (string | null)[] = []
    server.use(
      http.get(api("/inbox"), ({ request }) => {
        asked.push(new URL(request.url).searchParams.get("since"))
        return HttpResponse.json(
          makeInbox({
            waiting: [
              waitingRun({ since: "2026-10-03T08:52:00Z" }),
              waitingInvestigation({ since: "2026-10-02T16:00:00Z" }),
            ],
            running: [runningJob(), runningJob({ id: "job:X", case: OTHER })],
            finished: [
              finishedJob(),
              finishedJob({
                id: "job:J7",
                job_id: "J7",
                status: "failed",
                results: 0,
                failures: [
                  {
                    run_id: "R7",
                    adapter: "demo_echo",
                    error_class: "RateLimited",
                    error_message: "The registry was busy.",
                  },
                ],
              }),
              finishedJob({ id: "job:Y", case: OTHER }),
            ],
          })
        )
      }),
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({
          items: [
            makeEvidence({ captured_at: "2026-10-03T08:31:00Z" }),
            makeEvidence({ sha256: PAGE, captured_at: "2026-10-03T06:00:00Z" }),
          ],
          next_cursor: null,
        })
      )
    )
    await renderApp(`/cases/${CASE}`)
    const region = await part("Since you were last here")
    await within(region).findByText("1 new file in Evidence")
    expect(
      within(region)
        .getAllByRole("listitem")
        .map((r) => r.textContent)
    ).toEqual([
      "Reverse image search: port.exampleRunning now",
      "Demo echo: port.example4 results",
      "Demo echo: port.exampleFailed: The registry was busy.",
      "1 new file in Evidence",
    ])
    expect(asked).toContain("2026-10-03T07:00:00.000Z")
    // Two jobs, the files and the run that began to wait.
    expect(
      await screen.findByText(/4 things have changed since/)
    ).toBeInTheDocument()
    expect(screen.getAllByText("New")).toHaveLength(1)
  })

  it("lists the newest jobs on the first visit, without calling them new", async () => {
    inbox({ finished: [finishedJob()], waiting: [waitingRun()] })
    await renderApp(`/cases/${CASE}`)
    expect(await part("Latest jobs")).toHaveTextContent("4 results")
    expect(screen.queryByText(/changed since/)).not.toBeInTheDocument()
    expect(screen.queryByText("New")).not.toBeInTheDocument()
  })

  it("says that nothing changed, and takes no room for it", async () => {
    lastSeen("2026-10-03T07:00:00.000Z")
    await renderApp(`/cases/${CASE}`)
    expect(
      await screen.findByText(/Nothing has changed since/)
    ).toBeInTheDocument()
    expect(
      screen.queryByRole("region", { name: "Since you were last here" })
    ).not.toBeInTheDocument()
  })

  it("says when older ones may be missing", async () => {
    inbox({ finished: [finishedJob({ case: OTHER })], finished_total: 400 })
    await renderApp(`/cases/${CASE}`)
    expect(await part("Latest jobs")).toHaveTextContent(
      "Older ones may be missing here."
    )
  })
})

describe("beside it (UI-013, UI-010, CORE-010)", () => {
  const files = (items: EvidenceOut[], pictures: EvidenceOut[]) =>
    server.use(
      http.get(api("/cases/:id/evidence"), ({ request }) =>
        HttpResponse.json({
          items: new URL(request.url).searchParams.has("kind")
            ? pictures
            : items,
          next_cursor: null,
        })
      )
    )

  it("shows the newest pictures, which open over the page", async () => {
    const pictures = ["1", "2", "3", "4"].map((n) =>
      makeEvidence({
        sha256: n.repeat(64),
        original_name: `p${n}.png`,
        phash: "ff",
      })
    )
    const hit = makeEvidence({ adapter: "media_thumbs", phash: "ff" })
    const plain = makeEvidence({ sha256: "5".repeat(64), phash: null })
    files([...pictures, hit, plain], [hit, plain, ...pictures])
    server.use(
      http.get(api("/evidence/:sha"), () => HttpResponse.json(pictures[0]))
    )
    const { router } = await renderApp(`/cases/${CASE}`)
    const region = await part("Newest evidence")
    expect(
      within(region)
        .getAllByRole("img")
        .map((i) => i.getAttribute("alt"))
    ).toEqual(["p1.png", "p2.png", "p3.png"])
    expect(within(region).getAllByRole("img")[0]).toHaveAttribute(
      "src",
      `/api/evidence/${"1".repeat(64)}/thumbnail?case_id=${CASE}`
    )
    expect(
      within(region).getByRole("link", { name: "All 6 items" })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence`)
    await userEvent
      .setup()
      .click(within(region).getByRole("link", { name: "p1.png" }))
    expect(
      await screen.findByRole("dialog", { name: "Evidence" })
    ).toBeInTheDocument()
    expect(router.state.location.pathname).toBe(`/cases/${CASE}`)
  })

  it("shows the last note as plain text", async () => {
    server.use(
      http.get(api("/cases/:id/notes"), () =>
        HttpResponse.json({
          items: [
            {
              id: "N1",
              case_id: CASE,
              entity_id: null,
              body_md: "<b>The map is a sketch.</b>",
              created_at: "2026-10-03T08:00:00Z",
              updated_at: "2026-10-03T08:00:00Z",
            } satisfies NoteOut,
          ],
        })
      )
    )
    await renderApp(`/cases/${CASE}`)
    expect(await part("Your last note")).toHaveTextContent(
      "<b>The map is a sketch.</b>"
    )
  })

  it("takes no room without evidence or notes", async () => {
    await renderApp(`/cases/${CASE}`)
    await screen.findByText(/^Nothing yet/)
    for (const name of ["Newest evidence", "Your last note", "Latest jobs"])
      expect(screen.queryByRole("region", { name })).not.toBeInTheDocument()
  })
})
