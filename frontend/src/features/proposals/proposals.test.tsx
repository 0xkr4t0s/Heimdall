import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it } from "vitest"

import type {
  DecideIn,
  DecidedProposal,
  DecisionOut,
  EvidenceEntryOut,
  ProposalOut,
  ProposedStatement,
} from "@/api/gen/types.gen"
import { api, makeCase, makeEvidence, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = makeCase().id
const sha = (digit: string) => digit.repeat(64)
const [PAGE, SHOT, LOG] = [sha("a"), sha("b"), sha("c")]
const TEXT =
  "⚓ South Quay. Northwind's director, Jana Kovacs, wrote from\njana@northwind.example about the crane."
const RUN = "01K6RUN0000000000000000001"

let nextId = 10
/** A value with its passage, where the API would put it. */
function read(
  prop: string,
  value: string,
  quote: string,
  o: Partial<ProposedStatement> = {},
  text = TEXT
): ProposedStatement {
  const at = text.indexOf(quote)
  const start = at < 0 ? undefined : Array.from(text.slice(0, at)).length
  return {
    id: nextId++,
    prop,
    prop_type: "string",
    value,
    evidence_sha256: PAGE,
    confidence: 0.7,
    ai_meta: {
      provider: "anthropic",
      model: "claude-test",
      prompt: "extract_entities.v1",
      quote,
      ...(start === undefined
        ? {}
        : { start, end: start + Array.from(quote).length }),
    },
    ...o,
  }
}

function proposal(
  name: string,
  schema: string,
  statements: ProposedStatement[],
  o: Partial<ProposalOut> = {}
): ProposalOut {
  return {
    id: `${RUN}.hd-u-${name}`,
    run_id: RUN,
    entity_id: `hd-u-${name}`,
    entity_schema: schema,
    caption: statements[0].value,
    entity_live: false,
    adapter: "ai_extract",
    model: "claude-test",
    prompt: "extract_entities.v1",
    created_at: "2026-10-11T10:00:00Z",
    targets: {},
    statements,
    ...o,
  }
}

const quay = () =>
  proposal("quay", "Address", [read("full", "South Quay", "South Quay")])
const jana = () =>
  proposal("jana", "Person", [
    read("name", "Jana Kovacs", "Northwind's director, Jana Kovacs"),
    read("email", "jana@northwind.example", "jana@northwind.example"),
  ])
const directorship = () =>
  proposal(
    "own",
    "Directorship",
    [
      read("director", "hd-u-jana", "director, Jana Kovacs", {
        prop_type: "entity",
      }),
    ],
    { caption: "Directorship", targets: { "hd-u-jana": "Jana Kovacs" } }
  )

/** The API's side of the review, which keeps what was decided. */
function serve(
  open: ProposalOut[],
  {
    refuse = {},
    undo,
  }: { refuse?: Record<string, string>; undo?: () => string | null } = {}
) {
  const calls: DecideIn[] = []
  let items = open
  let decisions: DecisionOut[] = []
  const kept = new Map(open.map((p) => [p.id, p]))
  server.use(
    http.get(api(`/cases/${CASE}/ai/proposals`), () =>
      HttpResponse.json({ items })
    ),
    http.get(api(`/cases/${CASE}/ai/decisions`), () =>
      HttpResponse.json({ items: decisions })
    ),
    http.post(api(`/cases/${CASE}/ai/decisions`), async ({ request }) => {
      const body = (await request.json()) as DecideIn
      calls.push(body)
      const refused = body.proposals.flatMap((p) =>
        refuse[p.id] ? [{ id: p.id, detail: refuse[p.id] }] : []
      )
      const taken = body.proposals.filter((p) => !refuse[p.id])
      if (!taken.length)
        return HttpResponse.json({ detail: refused[0].detail }, { status: 409 })
      const accept = body.action === "accept"
      const decision: DecisionOut = {
        id: `D${calls.length}`,
        action: body.action,
        decided_at: "2026-10-11T11:00:00Z",
        merged: 0,
        proposals: taken.map(
          ({ id, statement_ids, edits }): DecidedProposal => {
            const p = kept.get(id)!
            return {
              ...p,
              caption: Object.values(edits ?? {})[0] ?? p.caption,
              came_along: false,
              brought_in: accept,
              statements: p.statements.map((st) => ({
                ...st,
                accepted:
                  accept &&
                  (statement_ids?.includes(st.id) ?? true) &&
                  !edits?.[st.id],
                edited_to: edits?.[st.id] ?? null,
              })),
            }
          }
        ),
      }
      decisions = [decision, ...decisions]
      items = items.filter((p) => !taken.some((t) => t.id === p.id))
      return HttpResponse.json({ decision, refused })
    }),
    http.post(api("/ai/decisions/:id/undo"), ({ params }) => {
      const why = undo?.()
      if (why) return HttpResponse.json({ detail: why }, { status: 409 })
      const done = decisions.find((d) => d.id === params.id)!
      decisions = decisions.filter((d) => d !== done)
      const ids = done.proposals.map((p) => p.id)
      items = [...items, ...ids.map((id) => kept.get(id)!)]
      return HttpResponse.json({
        id: done.id,
        proposal_ids: ids,
        unmerged: 1,
      })
    })
  )
  return calls
}

const files = {
  [PAGE]: makeEvidence({
    sha256: PAGE,
    mime: "text/plain",
    original_name: "capture.txt",
    source_url: "https://port.example/quay",
  }),
  [SHOT]: makeEvidence({ sha256: SHOT, original_name: "quay.webp" }),
  [LOG]: makeEvidence({
    sha256: LOG,
    mime: "text/plain",
    original_name: "watch-log.txt",
  }),
}
const texts: Record<string, string> = { [PAGE]: TEXT }

beforeEach(() => {
  texts[PAGE] = TEXT
  server.use(
    http.get(api("/evidence/:sha"), ({ params }) => {
      const file = files[String(params.sha)]
      return file
        ? HttpResponse.json(file)
        : HttpResponse.json({ detail: "evidence not found" }, { status: 404 })
    }),
    http.get(api("/evidence/:sha/text"), ({ params, request }) => {
      const query = new URL(request.url).searchParams
      const chars = Array.from(texts[String(params.sha)] ?? "")
      const [offset, limit] = [
        Number(query.get("offset")),
        Number(query.get("limit")),
      ]
      return HttpResponse.json({
        sha256: params.sha,
        case_id: CASE,
        mime: "text/plain",
        length: chars.length,
        offset,
        text: chars.slice(offset, offset + limit).join(""),
        next_offset: offset + limit < chars.length ? offset + limit : null,
      })
    }),
    http.get(api(`/cases/${CASE}/evidence/groups`), () =>
      HttpResponse.json({ items: [], total: 0, next_cursor: null })
    )
  )
})

const page = () => renderApp(`/cases/${CASE}/proposals`)
const line = (name: RegExp) => screen.findByRole("option", { name })
const values = (name: RegExp) => screen.findByRole("article", { name })
const text = () => screen.findByRole("region", { name: "Text of the source" })
const marked = (where: HTMLElement, what: string) =>
  [...where.querySelectorAll(`[data-${what}]`)]
    .map((el) => el.textContent)
    .join("")
/** A key decides nothing for the first moment a proposal is there. */
const readFirst = () => new Promise((resolve) => setTimeout(resolve, 450))

describe("AI proposals beside their source (UI-014, AI-001, AI-002)", () => {
  it("shows a proposal's values beside its text, with the passage marked", async () => {
    serve([quay(), jana(), directorship()])
    const user = userEvent.setup()
    await page()
    expect(await line(/South Quay/)).toHaveAttribute("aria-selected", "true")
    expect(await screen.findByText("3 left")).toBeInTheDocument()
    const source = await text()
    expect(marked(source, "value")).toBe("South Quay")
    // Every proposed name is marked, after the emoji that counts as one character.
    expect(marked(source, "names")).toBe("South QuayJana Kovacs")

    // A name in the text leads to its proposal.
    await user.click(within(source).getByText("Jana Kovacs"))
    const card = await values(/Jana Kovacs/)
    expect(within(card).getByText("Not checked")).toBeInTheDocument()
    expect(within(card).getByText("Written by AI")).toBeInTheDocument()
    expect(
      within(card).getByText("claude-test · extract_entities.v1")
    ).toBeInTheDocument()
    expect(marked(source, "passage")).toBe("Northwind's director, Jana Kovacs")

    // The passage follows the value.
    await user.click(
      within(card).getByRole("button", {
        name: "Email: jana@northwind.example",
      })
    )
    expect(marked(source, "value")).toBe("jana@northwind.example")

    // A link shows the entity it points at, not its id, and can't be edited.
    await user.click(await line(/Directorship/))
    const link = await values(/Directorship/)
    expect(within(link).getByText("Jana Kovacs")).toBeInTheDocument()
    expect(within(link).queryByRole("button", { name: /Edit/ })).toBeNull()
    expect(marked(source, "passage")).toBe("director, Jana Kovacs")
  })

  it("is worked by key: accept, skip, reject, and undo", async () => {
    const calls = serve([quay(), jana(), directorship()])
    const user = userEvent.setup()
    await page()
    await values(/South Quay/)
    // Not before it could be read.
    await user.keyboard("a")
    expect(calls).toHaveLength(0)
    await readFirst()
    await user.keyboard("a")
    expect(await screen.findByText("Accepted South Quay")).toBeInTheDocument()
    await values(/Jana Kovacs/)
    expect(await line(/South Quay/)).toHaveTextContent("Checked by you")
    await user.keyboard("j")
    await values(/Directorship/)
    await user.keyboard("{ArrowUp}")
    await values(/Jana Kovacs/)
    expect(await line(/^Jana Kovacs/)).toHaveFocus()
    await user.keyboard("j")
    await values(/Directorship/)
    expect(await line(/Directorship/)).toHaveFocus()
    await readFirst()
    await user.keyboard("r")
    // The list goes round: the one that was skipped is all that is left.
    await values(/Jana Kovacs/)
    expect(await line(/Directorship/)).toHaveTextContent("Rejected")
    expect(calls.map((c) => [c.action, c.proposals[0].id])).toEqual([
      ["accept", quay().id],
      ["reject", directorship().id],
    ])

    // Z takes back the last one, then the one before.
    await user.keyboard("z")
    await values(/Directorship/)
    expect(await line(/Directorship/)).toHaveTextContent("Not checked")
    await user.keyboard("z")
    await values(/South Quay/)
    expect(await screen.findByText("3 left")).toBeInTheDocument()
  })

  it("accepts all that are left from the source, with the operator's edits", async () => {
    const place = quay()
    const person = jana()
    const [name, email] = person.statements
    const calls = serve([place, person, directorship()], {
      refuse: { [directorship().id]: "this links to Bob, which isn't there" },
    })
    const user = userEvent.setup()
    await page()
    await user.click(await line(/^Jana Kovacs/))
    const card = await values(/Jana Kovacs/)
    await user.click(within(card).getByRole("checkbox", { name: /Email/ }))
    await user.click(within(card).getByRole("button", { name: /^Edit Name/ }))
    const input = within(card).getByLabelText("New value for Name")
    expect(input).toHaveFocus()
    await user.clear(input)
    expect(
      within(card).getByRole("button", { name: /^Accept 1 of 2/ })
    ).toBeDisabled()
    expect(
      within(card).getByRole("button", { name: /^Accept all/ })
    ).toBeDisabled()
    expect(
      within(card).getByText(/edited value can't be empty/)
    ).toBeInTheDocument()
    // Letters are typed into the field, not taken for the keys of the review.
    await user.type(input, "Jara{Enter}")
    expect(calls).toHaveLength(0)
    expect(input).toHaveValue("Jara")
    await readFirst()
    await user.keyboard("{Shift>}a{/Shift}")
    expect(await screen.findByText("Accepted 2 proposals")).toBeInTheDocument()
    expect(calls).toEqual([
      {
        action: "accept",
        proposals: [
          {
            id: place.id,
            statement_ids: [expect.any(Number)],
            edits: {},
          },
          {
            id: person.id,
            statement_ids: [name.id],
            edits: { [String(name.id)]: "Jara" },
          },
          {
            id: directorship().id,
            statement_ids: [expect.any(Number)],
            edits: {},
          },
        ],
      },
    ])
    // What was refused waits still, and says why.
    const link = await values(/Directorship/)
    expect(within(link).getByRole("alert")).toHaveTextContent(
      "This wasn't decided: this links to Bob, which isn't there"
    )

    await user.click(await line(/^Jara/))
    const done = await values(/Jara/)
    expect(
      within(done).getByText("Your value. Read as Jana Kovacs")
    ).toBeInTheDocument()
    expect(within(done).getByText(email.value)).toHaveClass("line-through")
    expect(
      within(done).getByText(/takes back the other one decided with it/)
    ).toBeInTheDocument()
  })

  it("says why a decision can't be undone", async () => {
    let why: string | null =
      "crane links to South Quay since; take that back first"
    serve([quay(), jana()], { undo: () => why })
    const user = userEvent.setup()
    await page()
    await values(/South Quay/)
    await user.click(screen.getByRole("button", { name: "Accept" }))
    await values(/Jana Kovacs/)
    await user.click(await line(/South Quay/))
    const card = await values(/South Quay/)
    await user.click(within(card).getByRole("button", { name: /^Undo/ }))
    expect(await within(card).findByRole("alert")).toHaveTextContent(why)
    expect(await line(/South Quay/)).toHaveTextContent("Checked by you")
    why = null
    await user.click(within(card).getByRole("button", { name: /^Undo/ }))
    expect(
      await screen.findByText("Taken back: 1 proposal waits again")
    ).toBeInTheDocument()
    expect(screen.getByText("1 merge was undone with it.")).toBeInTheDocument()
    expect(await line(/South Quay/)).toHaveTextContent("Not checked")
  })

  it("follows a value to its own file, and shows a picture with the quote", async () => {
    const vessel = proposal("vessel", "Vessel", [
      read("name", "Marlin II", "the Marlin II  left", {
        evidence_sha256: LOG,
      }),
      read("summary", "Seen by the lighthouse", "a red lighthouse", {
        evidence_sha256: SHOT,
      }),
      read("flag", "pa", "Panama", { evidence_sha256: sha("d") }),
      read("notes", "From memory", "", {
        evidence_sha256: null,
        ai_meta: null,
      }),
    ])
    // No place on record, and the text breaks the line elsewhere.
    texts[LOG] = "At noon the Marlin II\nleft the harbor."
    serve([vessel])
    const user = userEvent.setup()
    await page()
    expect(marked(await text(), "passage")).toBe("the Marlin II\nleft")
    const card = await values(/Marlin II/)
    expect(await within(card).findByText("From quay.webp")).toBeInTheDocument()
    await user.click(within(card).getByRole("button", { name: /^Summary/ }))
    expect(
      await screen.findByAltText("The picture this was read from: quay.webp")
    ).toHaveAttribute("src", `/api/evidence/${SHOT}/content?case_id=${CASE}`)
    expect(screen.getByText("“a red lighthouse”")).toBeInTheDocument()
    await user.click(within(card).getByRole("button", { name: /^Flag/ }))
    expect(
      await screen.findByText("The source isn't in the case any more")
    ).toBeInTheDocument()
    expect(screen.getByText("“Panama”")).toBeInTheDocument()
    await user.click(within(card).getByRole("button", { name: /^Notes/ }))
    expect(
      await screen.findByRole("heading", { name: "No source on record" })
    ).toBeInTheDocument()
  })

  it("opens a long text at the part with the passage, and says when it isn't there", async () => {
    const long = `${"x ".repeat(120_000)}the Marlin II left. ${"y ".repeat(30_000)}`
    texts[LOG] = long
    const o = { evidence_sha256: LOG }
    serve([
      proposal("vessel", "Vessel", [
        read("name", "Marlin II", "the Marlin II left", o, long),
        read("flag", "pa", "flying the flag of Panama", o),
      ]),
    ])
    const user = userEvent.setup()
    await page()
    expect(marked(await text(), "value")).toBe("Marlin II")
    expect(
      screen.getByText("Characters 190,001 to 300,020 of 300,020")
    ).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Later part" })).toBeDisabled()
    await user.click(
      within(await values(/Marlin II/)).getByRole("button", { name: /^Flag/ })
    )
    expect(
      await screen.findByText("The passage isn't in this part of the text.")
    ).toBeInTheDocument()
    expect(screen.getByText("“flying the flag of Panama”")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Later part" }))
    expect(
      await screen.findByText(/^Characters 190,001 to/)
    ).toBeInTheDocument()
  })

  it("shows the pictures of the same page under its text", async () => {
    const entry = (o: Partial<EvidenceEntryOut>) =>
      ({ ...files[PAGE], ...o }) as EvidenceEntryOut
    server.use(
      http.get(api(`/cases/${CASE}/evidence/groups`), ({ request }) => {
        expect(new URL(request.url).searchParams.get("q")).toBe(PAGE)
        return HttpResponse.json({
          items: [
            {
              id: PAGE,
              items: [
                entry({ kind: "text" }),
                entry({ sha256: SHOT, kind: "image", original_name: "q.webp" }),
              ],
            },
          ],
          total: 1,
          next_cursor: null,
        })
      })
    )
    serve([quay()])
    await page()
    expect(
      await screen.findByRole("link", { name: "q.webp, on the same page" })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence?sha=${SHOT}`)
  })

  it("rests while the evidence panel is open", async () => {
    const calls = serve([quay()])
    const user = userEvent.setup()
    await page()
    await user.click(
      await screen.findByRole("link", { name: "Open the evidence" })
    )
    await screen.findByRole("dialog", { name: "Evidence" })
    await readFirst()
    await user.keyboard("a")
    expect(calls).toHaveLength(0)
  })

  it("keeps what was decided before at hand", async () => {
    serve([])
    const old = quay()
    const decision = {
      id: "D0",
      action: "accept",
      decided_at: "2026-10-10T11:00:00Z",
      merged: 0,
      proposals: [
        {
          ...old,
          came_along: false,
          brought_in: true,
          statements: old.statements.map((st) => ({
            ...st,
            accepted: true,
            edited_to: null,
          })),
        },
      ],
    } satisfies DecisionOut
    server.use(
      http.get(api(`/cases/${CASE}/ai/decisions`), () =>
        HttpResponse.json({ items: [decision] })
      )
    )
    const user = userEvent.setup()
    await page()
    expect(
      await screen.findByText("No proposals to review")
    ).toBeInTheDocument()
    await user.click(
      screen.getByRole("button", { name: "Show 1 decided earlier" })
    )
    const card = await values(/South Quay/)
    expect(within(card).getByRole("button", { name: /^Undo/ })).toBeEnabled()
    expect(
      within(card).getByRole("link", { name: "Open in the graph" })
    ).toBeInTheDocument()
    expect(screen.getByText("Nothing is left to review.")).toBeInTheDocument()
  })

  it("reviews without the earlier decisions when they can't be read", async () => {
    serve([quay()])
    server.use(
      http.get(api(`/cases/${CASE}/ai/decisions`), () =>
        HttpResponse.json({ detail: "database is away" }, { status: 503 })
      )
    )
    await page()
    await values(/South Quay/)
    expect(screen.getByRole("alert")).toHaveTextContent("database is away")
  })

  it("extracts from a text evidence item and opens the job", async () => {
    const page = makeEvidence({
      sha256: PAGE,
      mime: "text/html",
      original_name: "post.html",
    })
    let body: unknown = null
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [page, makeEvidence()], next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/ai/extract`), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(
          { job_id: makeJob().id, evidence_sha256: PAGE },
          { status: 202 }
        )
      }),
      http.get(api("/jobs/:id"), () => HttpResponse.json(makeJob()))
    )
    const user = userEvent.setup()
    const { router } = await renderApp(
      `/cases/${CASE}/evidence?sha=${makeEvidence().sha256}`
    )
    const image = await screen.findByLabelText("Selected evidence")
    expect(
      within(image).queryByRole("button", { name: "Extract entities" })
    ).toBeNull()
    await user.click(await screen.findByText("post.html"))
    const detail = await screen.findByLabelText("Selected evidence")
    await user.click(
      within(detail).getByRole("button", { name: "Extract entities" })
    )
    await waitFor(() => expect(body).toEqual({ evidence_sha256: PAGE }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        `/cases/${CASE}/jobs/${makeJob().id}`
      )
    )
  })
})
