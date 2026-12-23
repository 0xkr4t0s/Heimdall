import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type { FeatureCollection } from "geojson"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { QuestionOut } from "@/api/gen/types.gen"
import { makeItem, vocabulary } from "@/features/explore/testing"
import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { makeQuestion, makeStep } from "./testing"

vi.mock("@/features/map/map-view", () => ({
  MapView: ({ overlay }: { overlay: FeatureCollection }) => (
    <div data-testid="map">{overlay.features.length} points</div>
  ),
}))

const CASE = makeCase().id
const SHA = "ab12cd34".repeat(8)
const person = { type: { is: ["Person"] } }

/** An API that has these questions, and keeps what it was asked to do. */
function mockQuestions(...questions: QuestionOut[]) {
  const sent: { path: string; body: unknown }[] = []
  const make = async (request: Request) => {
    sent.push({
      path: new URL(request.url).pathname,
      body: await request.json(),
    })
    return HttpResponse.json({ id: "Q2" }, { status: 201 })
  }
  server.use(
    http.get(api("/explore/vocabulary"), () => HttpResponse.json(vocabulary)),
    http.post(api("/explore"), () =>
      HttpResponse.json({
        items: [makeItem("e-anna", "Anna Lind", "Person")],
        next_cursor: null,
        total: 1,
      })
    ),
    http.post(api("/explore/counts"), () =>
      HttpResponse.json({ total: 1, counts: [] })
    ),
    http.get(api("/questions"), () => HttpResponse.json({ items: questions })),
    http.get(api("/questions/:id"), ({ params }) => {
      const found = questions.find((q) => q.id === params.id)
      return found
        ? HttpResponse.json(found)
        : HttpResponse.json({ detail: "question not found" }, { status: 404 })
    }),
    http.post(api("/questions"), ({ request }) => make(request)),
    http.post(api("/questions/:id/steps/:seq"), ({ request }) => make(request)),
    http.post(api("/questions/:id/follow-up"), ({ request }) => make(request))
  )
  return sent
}

const second = makeQuestion({ id: "Q2", text: "The new one" })
const step = (n: number) =>
  screen.findByRole("button", { name: new RegExp(`^Step ${n}\\.`) })

describe("Asking in plain words (AI-015)", () => {
  it("asks the case from its overview, with Enter, and opens the question there", async () => {
    const sent = mockQuestions(second)
    const { router } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    await user.type(
      await screen.findByLabelText("Ask this case"),
      "Who is Russian?{Enter}"
    )
    await screen.findByRole("heading", { name: "The new one" })
    expect(sent).toEqual([
      {
        path: "/api/questions",
        body: { question: "Who is Russian?", case_ids: [CASE] },
      },
    ])
    expect(router.state.location.pathname).toBe(`/cases/${CASE}/ask/Q2`)
  })

  it("carries what is written to a new investigation, and starts nothing (AI-009)", async () => {
    const sent = mockQuestions()
    server.use(
      http.get(api("/cases/:id/investigations"), () =>
        HttpResponse.json({ items: [] })
      )
    )
    const { router } = await renderApp(`/cases/${CASE}/ask`)
    const user = userEvent.setup()
    await user.type(
      await screen.findByLabelText("Ask this case"),
      "Who runs it?"
    )
    await user.click(screen.getByRole("button", { name: "Investigate…" }))
    expect(
      await screen.findByLabelText("What should it find out?")
    ).toHaveValue("Who runs it?")
    expect(router.state.location.pathname).toBe(`/cases/${CASE}/investigations`)
    expect(sent).toEqual([])
  })

  it("asks every case from the Explorer", async () => {
    const sent = mockQuestions(second)
    const { router } = await renderApp("/explore")
    const user = userEvent.setup()
    await user.type(await screen.findByLabelText("Ask every case"), "Who?")
    await user.click(screen.getByRole("button", { name: "Ask" }))
    await waitFor(() => expect(router.state.location.pathname).toBe("/ask/Q2"))
    expect(sent[0].body).toEqual({ question: "Who?" })
    // An investigation belongs to a case.
    expect(screen.queryByRole("button", { name: "Investigate…" })).toBeNull()
  })

  it("says why a case can't be asked", async () => {
    mockQuestions()
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: "local_only" }))
      )
    )
    await renderApp(`/cases/${CASE}/ask`)
    await screen.findByText(/only for the local model/)
    expect(screen.getByLabelText("Ask this case")).toBeDisabled()
  })

  it("shows what each sentence rests on, one click away, and marks it as the model's", async () => {
    mockQuestions(
      makeQuestion({
        answer: {
          status: "partly",
          missing: "Where she lives.",
          dropped: 2,
          sentences: [
            {
              text: "Anna is <b>Russian</b>. [see](https://evil.example)",
              cites: [
                {
                  kind: "entity",
                  id: "e-anna",
                  case_id: CASE,
                  schema: "Person",
                  caption: "Anna Lind",
                },
                {
                  kind: "evidence",
                  sha256: SHA,
                  case_id: CASE,
                  mime: "text/html",
                  name: "page.html",
                },
                { kind: "step", seq: 1 },
              ],
            },
          ],
        },
        left_out: [{ id: "C9", title: "Private", policy: "local_only" }],
      })
    )
    await renderApp("/ask/Q1")
    const answer = await screen.findByRole("region", { name: "Answer" })
    // Plain text: what the model wrote is never markup or a link.
    expect(answer).toHaveTextContent(
      "Anna is <b>Russian</b>. [see](https://evil.example)"
    )
    expect(within(answer).getByText("Written by AI")).toBeInTheDocument()
    expect(
      within(answer)
        .getAllByRole("link")
        .map((l) => l.getAttribute("href"))
    ).toEqual(["/entities/e-anna", `/cases/${CASE}/evidence?sha=${SHA}`])
    expect(answer).toHaveTextContent("Where she lives.")
    expect(answer).toHaveTextContent("2 sentences were taken out")
    expect(screen.getByText(/Private \(local model only\)/)).toBeInTheDocument()

    const first = await step(1)
    expect(first).toHaveAttribute("aria-expanded", "false")
    await userEvent
      .setup()
      .click(within(answer).getByRole("button", { name: "Step 1" }))
    expect(first).toHaveAttribute("aria-expanded", "true")
    expect(first).toHaveFocus()
  })

  it("follows a question until it has its answer, and can stop it", async () => {
    let question = makeQuestion({
      status: "running",
      answer: null,
      answer_status: null,
      ended_at: null,
      steps: [
        makeStep({
          input: { query: JSON.stringify({ set: { ids: ["e-anna"] } }) },
          result: null,
          ran_at: null,
        }),
      ],
    })
    let stopped = false
    mockQuestions()
    server.use(
      http.get(api("/questions/Q1"), () => HttpResponse.json(question)),
      http.post(api("/questions/Q1/stop"), () => {
        stopped = true
        question = {
          ...question,
          status: "stopped",
          ended_at: "2026-12-22T10:01:00Z",
        }
        return new HttpResponse(null, { status: 204 })
      })
    )
    await renderApp("/ask/Q1")
    await screen.findByText("Searching, step 1…")
    const user = userEvent.setup()
    await user.click(await step(1))
    expect(screen.queryByRole("button", { name: "Run again" })).toBeNull()
    await user.click(screen.getByRole("button", { name: "Stop" }))
    await screen.findByText("It was stopped before it had an answer.")
    expect(stopped).toBe(true)
  })

  it("says why there is no answer, and asks again of the same cases", async () => {
    const sent = mockQuestions(
      makeQuestion({
        status: "failed",
        answer: null,
        answer_status: null,
        steps: [],
        error_class: "SpendCapReached",
        error: "today's limit is reached",
      }),
      second
    )
    await renderApp("/ask/Q1")
    await screen.findByText("There is no answer: today's limit is reached.")
    expect(screen.getByRole("link", { name: "Open Settings" })).toBeVisible()
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Ask it again" }))
    await waitFor(() =>
      expect(sent[0]?.body).toEqual({
        question: "Who is Russian?",
        case_ids: [CASE],
      })
    )
  })

  it("shows what a step found and runs it again", async () => {
    const sent = mockQuestions(
      makeQuestion({
        steps: [
          makeStep({
            input: {
              set: { find: { where: [person] } },
              columns: ["country"],
            },
            result: {
              total: 40,
              next_cursor: "c",
              items: [
                makeItem("e-anna", "Anna Lind", "Person", {
                  values: { country: ["ru"] },
                }),
                { left_out: 24 },
              ],
            },
          }),
          makeStep({ seq: 2, by: "operator", result: null, error: "set: no" }),
        ],
      }),
      second
    )
    await renderApp(`/cases/${CASE}/ask/Q1`)
    const user = userEvent.setup()
    expect(await step(2)).toHaveTextContent("Changed by you")
    expect(await step(2)).toHaveTextContent("Didn't work")
    await user.click(await step(1))
    const card = (await step(1)).closest("li")!
    expect(within(card).getByRole("link", { name: "Anna Lind" })).toBeVisible()
    await waitFor(() => expect(card).toHaveTextContent("Country: Russia"))
    expect(card).toHaveTextContent("24 more were found and not given")
    expect(
      within(card).getByRole("link", { name: "In the graph" })
    ).toHaveAttribute("href", expect.stringContaining("e-anna"))
    await user.click(within(card).getByRole("button", { name: "Run again" }))
    await screen.findByRole("heading", { name: "The new one" })
    expect(sent).toEqual([{ path: "/api/questions/Q1/steps/1", body: {} }])
  })

  it("changes a step in the Explorer and has the question answered with it", async () => {
    const sent = mockQuestions(makeQuestion(), second)
    const { router } = await renderApp(`/cases/${CASE}/ask/Q1`)
    const user = userEvent.setup()
    await user.click(await step(1))
    await user.click(
      screen.getByRole("link", { name: "Open or change in the Explorer" })
    )
    const bar = await screen.findByRole("region", {
      name: "Step of a question",
    })
    expect(bar).toHaveTextContent("Step 1 of “Who is Russian?”")
    const answer = within(bar).getByRole("button", {
      name: "Answer with this search",
    })
    // Nothing is changed yet.
    expect(answer).toBeDisabled()
    const country = { value: { props: ["country"], is: ["ru"] } }
    await router.navigate({
      to: "/cases/$caseId/explore",
      params: { caseId: CASE },
      search: { where: [person, country], step: "Q1.1" },
    } as unknown as Parameters<typeof router.navigate>[0])
    await waitFor(() => expect(answer).toBeEnabled())
    // The Explorer's own controls keep the step it was opened from.
    await user.click(screen.getByRole("button", { name: "Map" }))
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        view: "map",
        step: "Q1.1",
      })
    )
    await user.click(answer)
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/ask/Q2`)
    )
    expect(sent).toEqual([
      {
        path: "/api/questions/Q1/steps/1",
        body: { input: { set: { find: { where: [person, country] } } } },
      },
    ])
  })

  it("changes a step without a screen of its own in place, and says what is wrong with it", async () => {
    mockQuestions(
      makeQuestion({
        steps: [
          makeStep({
            tool: "search_text",
            input: { text: "crane", limit: 5 },
            result: { hits: [], more: false },
          }),
        ],
      })
    )
    const bodies: unknown[] = []
    server.use(
      http.post(api("/questions/Q1/steps/1"), async ({ request }) => {
        bodies.push(await request.json())
        return HttpResponse.json(
          {
            detail: "Validation failed",
            errors: [{ loc: ["body", "input"], msg: "text: too long" }],
          },
          { status: 422 }
        )
      })
    )
    await renderApp("/ask/Q1")
    const user = userEvent.setup()
    await user.click(await step(1))
    await user.click(screen.getByRole("button", { name: "Change" }))
    const field = screen.getByLabelText("Search for")
    const go = screen.getByRole("button", { name: "Answer with this search" })
    expect(go).toBeDisabled()
    await user.clear(field)
    await user.type(field, "quay{Enter}")
    expect(await screen.findByRole("alert")).toHaveTextContent("text: too long")
    expect(bodies).toEqual([{ input: { text: "quay", limit: 5 } }])
  })

  it("asks further, and lists the questions that hang together", async () => {
    const first = makeQuestion()
    const next = makeQuestion({
      id: "Q3",
      parent_id: "Q1",
      changed_step: 1,
      created_at: "2026-12-22T11:00:00Z",
    })
    const sent = mockQuestions({ ...next, line: [first, next] }, second)
    await renderApp("/ask/Q3")
    const line = await screen.findByRole("navigation", {
      name: "Versions and further questions",
    })
    expect(line).toHaveTextContent("First asked · Answered")
    expect(line).toHaveTextContent("From step 1 on · Answered")
    expect(
      within(line).getByRole("link", { name: "Who is Russian?" })
    ).toHaveAttribute("href", "/ask/Q1")
    await userEvent
      .setup()
      .type(screen.getByLabelText("Ask further"), "And where?{Enter}")
    await screen.findByRole("heading", { name: "The new one" })
    expect(sent).toEqual([
      { path: "/api/questions/Q3/follow-up", body: { question: "And where?" } },
    ])
  })

  it("draws a result that was cut anywhere without failing", async () => {
    const cut = { left_out: 3 }
    const tools: [string, Record<string, unknown>][] = [
      ["find", { items: [cut], total: 3 }],
      ["find", { too_large: "x" }],
      [
        "count",
        {
          total: 3,
          counts: [{ by: { by: { prop: "country" } }, buckets: [cut] }, cut],
        },
      ],
      [
        "find_chains",
        { total: 1, chains: [{ things: [{ id: "a" }, cut], links: [[cut]] }] },
      ],
      ["most_connected", { linked: 1, total: 3, items: [{ things: 2 }, cut] }],
      ["look_at", { entity: null, properties: [cut] }],
      ["search_text", { hits: [{ kind: "note", id: "n" }, cut] }],
      [
        "timeline",
        { total: 1, media: [{ sha256: SHA, best: { windows: [cut] } }] },
      ],
      [
        "read_evidence",
        { quoted: ["One", cut], parts: 2, part: 1, warning: "x" },
      ],
      [
        "nearby",
        {
          hits: [{ title: "SK1", lat: 1, lon: 2, distance_m: 40 }, cut],
          sources: [{ state: "failed", title: "Ships" }],
        },
      ],
      ["list_cases", { total: 1, cases: [cut] }],
      ["list_types", { things: ["Person"] }],
      ["something_new", {}],
    ]
    mockQuestions(
      makeQuestion({
        steps: tools.map(([tool, result], n) =>
          makeStep({ seq: n + 1, tool, input: {}, result })
        ),
      })
    )
    await renderApp("/ask/Q1")
    const user = userEvent.setup()
    await step(1)
    for (const button of screen.getAllByRole("button", { name: /^Step \d+\./ }))
      await user.click(button)
    expect(screen.getByText(/isn't known: Ships \(failed\)/)).toBeVisible()
    expect(screen.getByText(/They were not followed/)).toBeVisible()
    server.use(
      http.get(api("/map/config"), () =>
        HttpResponse.json({ basemap: null, imagery: [] })
      )
    )
    await user.click(screen.getByRole("button", { name: "Show on the map" }))
    expect(await screen.findByTestId("map")).toHaveTextContent("1 points")
  })

  it("opens what was near a place on its own screen, in a case", async () => {
    const input = {
      point: { lat: 56.0123, lon: 12.6 },
      radius_m: 2000,
      from: "2026-12-20T08:00:00Z",
      to: "2026-12-20T10:00:00Z",
    }
    mockQuestions(
      makeQuestion({
        steps: [
          makeStep({ seq: 1, tool: "nearby", input, result: { hits: [] } }),
          makeStep({
            seq: 2,
            tool: "nearby",
            input: { ...input, point: undefined, area: {} },
            result: { hits: [] },
          }),
        ],
      })
    )
    await renderApp(`/cases/${CASE}/ask/Q1`)
    const user = userEvent.setup()
    for (const button of await screen.findAllByRole("button", {
      name: /^Step \d+\./,
    }))
      if (button.getAttribute("aria-expanded") === "false")
        await user.click(button)
    // An area has no form there.
    const links = screen.getAllByRole("link", { name: "Open on the map" })
    expect(links).toHaveLength(1)
    const url = new URL((links[0] as HTMLAnchorElement).href)
    expect(url.pathname).toBe(`/cases/${CASE}/map/nearby`)
    expect(url.searchParams.get("at")).toBe("56.0123, 12.6")
    expect(url.searchParams.get("km")).toBe("2")
    expect(url.searchParams.get("from")).toBe("2026-12-20T08:00:00.000Z")
  })

  it("deletes a question and goes back to the list", async () => {
    mockQuestions(makeQuestion())
    let deleted = false
    server.use(
      http.delete(api("/questions/Q1"), () => {
        deleted = true
        return new HttpResponse(null, { status: 204 })
      })
    )
    const { router } = await renderApp(`/cases/${CASE}/ask/Q1`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "Delete" }))
    await user.click(
      await screen.findByRole("button", { name: "Delete question" })
    )
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/ask`)
    )
    expect(deleted).toBe(true)
  })
})
