import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it } from "vitest"

import type {
  ExploreVocabulary,
  ImportOut,
  TableColumn,
  TableMapIn,
  TableMapping,
  TableOut,
  TablePreview,
} from "@/api/gen/types.gen"
import { api, makeCase, makeEvidence, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = makeCase().id
const file = makeEvidence({ original_name: "calls.csv", mime: "text/csv" })
const PAGE = `/cases/${CASE}/evidence/import`

const type = (
  name: string,
  kind_of: string[],
  link: ExploreVocabulary["types"][number]["link"] = null
) => ({
  name,
  label: name,
  plural: `${name}s`,
  kind_of,
  is_abstract: false,
  featured: ["name"],
  link,
})
const prop = (
  name: string,
  label: string,
  of: string,
  kind: string,
  range: string | null = null
) => ({ name, label, of, kind, range })

const vocabulary: ExploreVocabulary = {
  types: [
    type("LegalEntity", ["Thing"]),
    type("Person", ["LegalEntity", "Thing"]),
    type("UnknownLink", ["Interval"], {
      from: "subject",
      to: "object",
      directed: false,
    }),
  ],
  properties: [
    prop("name", "Name", "Thing", "name"),
    prop("phone", "Phone", "LegalEntity", "phone"),
    prop("birthDate", "Birth date", "Person", "date"),
    prop("subject", "Subject", "UnknownLink", "entity", "Thing"),
    prop("object", "Object", "UnknownLink", "entity", "Thing"),
    prop("role", "Role", "UnknownLink", "string"),
  ],
}

const column = (
  name: string,
  more: Partial<TableColumn> = {}
): TableColumn => ({
  name,
  letter: "A",
  looks: "text",
  filled: 2,
  dates: null,
  dates_unclear: false,
  decimal: null,
  decimal_unclear: false,
  examples: [],
  blanks: [],
  ...more,
})

const proposed: TableMapping = {
  things: [
    {
      key: "person",
      schema: "Person",
      same_by: [],
      props: { name: [{ column: "Name" }], birthDate: [{ column: "Born" }] },
      gather: null,
    },
  ],
  columns: {},
  blanks: null,
}

const table: TableOut = {
  evidence_sha256: file.sha256,
  format: "csv",
  reading: { sheet: null, header_row: 1, separator: ",", encoding: "UTF-8" },
  sheets: [],
  rows: 2,
  columns: [
    column("Name", { examples: ["Marta Visser"] }),
    column("Born", { looks: "date", dates_unclear: true }),
    column("Number", { looks: "phone", examples: ["020 7946 0011"] }),
  ],
  first_rows: [
    { line: 2, cells: ["Marta Visser", "03/04/1984", "020 7946 0011"] },
    { line: 3, cells: ["Tomas Okafor", "05/06/1971", null] },
  ],
  notes: [],
  proposed,
  saved: [],
}

const preview: TablePreview = {
  rows: 2,
  created: 2,
  updated: 0,
  unchanged: 0,
  skipped: 0,
  statements: 4,
  schemata: { Person: 2 },
  entities: [
    {
      line: 2,
      sheet: null,
      schema: "Person",
      caption: "Marta Visser",
      known: false,
      props: { name: ["Marta Visser"], birthDate: ["1984-04-03"] },
    },
  ],
  left_out: [
    {
      thing: "person",
      prop: "birthDate",
      column: "Born",
      reason: "not a date",
      count: 1,
      lines: [3],
      example: "05/06/1971",
    },
  ],
  unused_columns: ["Number"],
  problems: [],
  problems_total: 0,
}

const done: ImportOut = {
  id: "01K6IMPORT0000000000000001",
  case_id: CASE,
  evidence_sha256: file.sha256,
  file_name: "calls.csv",
  kind: "table",
  source: null,
  created_at: "2026-10-03T09:00:00Z",
  lines: 2,
  created: 2,
  updated: 0,
  unchanged: 0,
  skipped: 0,
  statements: 4,
  merged: 0,
  suggested: 0,
  suggestions_left_out: 0,
  problems: [],
  problems_total: 0,
  undone: null,
  undone_at: null,
}

/** Serves the file as `answer`, and collects the bodies sent. */
function serve(answer: TableOut = table) {
  const sent = {
    read: [] as unknown[],
    preview: [] as TableMapIn[],
    load: [] as TableMapIn[],
  }
  server.use(
    http.get(api("/explore/vocabulary"), () => HttpResponse.json(vocabulary)),
    http.get(api("/evidence/:sha"), () => HttpResponse.json(file)),
    http.get(api("/cases/:id/imports"), () => HttpResponse.json({ items: [] })),
    http.post(api("/cases/:id/tables/read"), async ({ request }) => {
      sent.read.push(await request.json())
      return HttpResponse.json(answer)
    }),
    http.post(api("/cases/:id/tables/preview"), async ({ request }) => {
      sent.preview.push((await request.json()) as TableMapIn)
      return HttpResponse.json(preview)
    }),
    http.post(api("/cases/:id/tables/import"), async ({ request }) => {
      sent.load.push((await request.json()) as TableMapIn)
      return HttpResponse.json(done, { status: 201 })
    })
  )
  return sent
}

const button = (name: string | RegExp) => screen.findByRole("button", { name })
const open = () => renderApp(`${PAGE}?sha=${file.sha256}`)

describe("importing a spreadsheet (GRAPH-009)", () => {
  let user: ReturnType<typeof userEvent.setup>
  beforeEach(() => {
    user = userEvent.setup()
  })

  it("previews the columns as they are said, and imports exactly that", async () => {
    const sent = serve()
    await open()
    const load = await button("Import")
    expect(load).toBeDisabled()
    // What the file leaves open is asked, not guessed (ADR-0068).
    const asks = screen.getByRole("region", { name: /Questions/ })
    expect(asks).toHaveTextContent("Born")
    await user.click(within(asks).getByRole("button", { name: "Day first" }))
    expect(screen.queryByRole("region", { name: /Questions/ })).toBeNull()

    await user.click(await button("Preview"))
    const shown = await screen.findByRole("region", { name: "Preview" })
    expect(shown).toHaveTextContent("2 rows would add 2 entities with 4 values")
    expect(shown).toHaveTextContent("not a date")
    expect(shown).toHaveTextContent("Not used: Number.")
    expect(sent.preview[0].mapping.columns).toEqual({ Born: { dates: "dmy" } })
    expect(sent.preview[0].reading).toEqual(table.reading)

    await user.click(load)
    const result = await screen.findByRole("region", { name: "Imported" })
    expect(result).toHaveTextContent("2 new entities, 4 values")
    expect(sent.load).toEqual(sent.preview)
  })

  it("asks for a new preview once the form has changed", async () => {
    const sent = serve()
    await open()
    await user.click(await button("Preview"))
    await waitFor(async () => expect(await button("Import")).toBeEnabled())
    await user.click(
      screen.getByRole("button", { name: "Name", pressed: false })
    )
    expect(await button("Import")).toBeDisabled()
    expect(screen.queryByRole("region", { name: "Preview" })).toBeNull()
    await user.click(await button("Preview"))
    await waitFor(() => expect(sent.preview).toHaveLength(2))
    expect(sent.preview[1].mapping.things[0].same_by).toEqual(["Name"])
  })

  it("puts a column to use from the sheet, and takes a change back", async () => {
    const sent = serve()
    await open()
    const sheet = await screen.findByRole("region", { name: "The sheet" })
    const header = within(sheet).getByRole("button", { name: /^Number/ })
    expect(header).toHaveTextContent("Not used")
    await user.click(header)
    const panel = screen.getByRole("group", { name: "Column Number" })
    await user.selectOptions(
      within(panel).getByLabelText("Use it for"),
      within(panel).getByRole("option", { name: "Phone" })
    )
    expect(header).toHaveTextContent("person: phone")
    // National numbers without a country can't be read.
    await user.selectOptions(
      screen.getByLabelText("Country of Number"),
      "United Kingdom"
    )
    await user.click(await button("Preview"))
    await waitFor(() => expect(sent.preview).toHaveLength(1))
    expect(sent.preview[0].mapping.things[0].props.phone).toEqual([
      { column: "Number" },
    ])
    expect(sent.preview[0].mapping.columns).toEqual({
      Number: { phone_country: "gb" },
    })
    await user.click(await button("Undo change"))
    await user.click(await button("Undo change"))
    expect(header).toHaveTextContent("Not used")
  })

  it("won't send a value that doesn't say where it comes from", async () => {
    serve({ ...table, proposed: null })
    await open()
    expect(await button("Preview")).toBeDisabled()
    await user.selectOptions(screen.getByLabelText("Add a thing"), "Person")
    await user.selectOptions(
      screen.getByLabelText("Add a property to Person"),
      "name"
    )
    expect(await button("Preview")).toBeDisabled()
    await user.selectOptions(screen.getByLabelText("Name of Person"), "Name")
    expect(await button("Preview")).toBeEnabled()
  })

  it("marks the thing the server refuses", async () => {
    serve()
    server.use(
      http.post(api("/cases/:id/tables/preview"), () =>
        HttpResponse.json(
          {
            status: 422,
            title: "Invalid",
            errors: [
              {
                loc: ["body", "mapping", "things", 0, "props", "name", 0],
                msg: "the table has no column",
              },
            ],
          },
          { status: 422 }
        )
      )
    )
    await open()
    await user.click(await button("Preview"))
    expect(
      await within(screen.getByRole("article", { name: "Person" })).findByText(
        "Name: the table has no column"
      )
    ).toBeInTheDocument()
    expect(screen.getByRole("alert")).toHaveTextContent("doesn't fit yet")
  })

  it("starts from what was kept for these columns", async () => {
    const mapping: TableMapping = {
      ...proposed,
      things: [{ ...proposed.things[0], key: "guest" }],
    }
    serve({
      ...table,
      saved: [
        {
          id: "01K6MAP00000000000000000001",
          name: "Guest lists",
          columns: ["Name", "Born", "Number"],
          mapping,
          same_columns: true,
          created_at: "2026-10-01T00:00:00Z",
          updated_at: "2026-10-01T00:00:00Z",
        },
      ],
    })
    await open()
    expect(await screen.findByRole("article", { name: "Guest" })).toBeVisible()
    expect(screen.getByLabelText("Start from")).toHaveDisplayValue(
      "Guest lists"
    )
    await user.selectOptions(screen.getByLabelText("Start from"), "names")
    expect(screen.getByRole("article", { name: "Person" })).toBeVisible()
  })

  it("adds nothing to an archived case", async () => {
    serve()
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    await open()
    expect(await button("Preview")).toBeDisabled()
    expect(screen.getByText(/This case is archived/)).toBeInTheDocument()
  })
})

describe("what AI makes of the columns (AI-002)", () => {
  const proposal = {
    evidence_sha256: file.sha256,
    sheet: null,
    mapping: {
      ...proposed,
      things: [
        {
          key: "owner",
          schema: "LegalEntity",
          same_by: ["Number"],
          props: { phone: [{ column: "Number" }] },
          gather: null,
        },
      ],
    },
    rows_about: "One owner of a phone number.",
    unsure: ["Is Born a birth date?"],
    dropped: [],
    model: "claude-opus-5-6",
    prompt: "map_columns.v1",
  }
  /** A job that ends when `end` is called. */
  function job(status = "succeeded") {
    const state = { body: undefined as unknown, ended: false, cancelled: false }
    server.use(
      http.post(api("/cases/:id/jobs"), async ({ request }) => {
        state.body = await request.json()
        return HttpResponse.json({ job_id: makeJob().id }, { status: 202 })
      }),
      http.get(api("/jobs/:id"), () => {
        const run = {
          ...makeJob().runs[0],
          error_message:
            status === "failed" ? "The day's limit is spent" : null,
        }
        return HttpResponse.json(
          makeJob({ status: state.ended ? status : "running", runs: [run] })
        )
      }),
      http.post(api("/jobs/:id/cancel"), () => {
        state.cancelled = true
        return HttpResponse.json(makeJob({ status: "cancelled" }))
      }),
      http.get(api("/jobs/:id/results"), () =>
        HttpResponse.json([
          {
            id: "r",
            run_id: "x",
            kind: "ColumnProposal",
            created_at: "2026-10-03T09:00:00Z",
            payload: proposal,
          },
        ])
      )
    )
    return state
  }

  it("fills in the form, marked as written by AI, and can be taken back", async () => {
    const sent = serve()
    const state = job()
    state.ended = true
    const user = userEvent.setup()
    await open()
    await user.type(
      await screen.findByLabelText("What you know about the file"),
      "A leak"
    )
    await user.click(await button("Fill in with AI"))
    expect(await screen.findByRole("article", { name: "Owner" })).toBeVisible()
    expect(screen.getByText("Written by AI")).toBeInTheDocument()
    expect(screen.getByText("Is Born a birth date?")).toBeInTheDocument()
    expect(state.body).toEqual({
      adapters: ["ai_columns"],
      input: {
        evidence_sha256: file.sha256,
        sheet: null,
        rows_total: 2,
        columns: table.columns.map(({ name, looks, filled, examples }) => ({
          name,
          looks,
          filled,
          examples,
        })),
        rows: table.first_rows.map((r) => r.cells),
        about: "A leak",
      },
    })
    expect(sent.preview).toHaveLength(0)
    await user.click(await button("Undo change"))
    expect(screen.getByRole("article", { name: "Person" })).toBeVisible()
  })

  it("doesn't overwrite what was changed meanwhile", async () => {
    serve()
    const state = job()
    const user = userEvent.setup()
    await open()
    await user.click(await button("Fill in with AI"))
    await button(/Stop/)
    await user.click(
      screen.getByRole("button", { name: "Name", pressed: false })
    )
    state.ended = true
    const use = await screen.findByRole(
      "button",
      { name: "Use its answer instead" },
      { timeout: 4_000 }
    )
    expect(screen.queryByRole("article", { name: "Owner" })).toBeNull()
    await user.click(use)
    expect(screen.getByRole("article", { name: "Owner" })).toBeVisible()
  })

  it("stops the job when it isn't wanted any more", async () => {
    serve()
    const state = job()
    const user = userEvent.setup()
    await open()
    await user.click(await button("Fill in with AI"))
    await user.click(await button(/Stop/))
    await waitFor(() => expect(state.cancelled).toBe(true))
    expect(await button("Fill in with AI")).toBeEnabled()
    expect(screen.queryByRole("alert")).toBeNull()
  })

  it("says why it failed", async () => {
    serve()
    job("failed").ended = true
    await open()
    await userEvent.setup().click(await button("Fill in with AI"))
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The day's limit is spent"
    )
  })

  it("isn't offered where AI is off", async () => {
    serve()
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: "disabled" }))
      )
    )
    await open()
    await button("Preview")
    expect(screen.queryByRole("button", { name: "Fill in with AI" })).toBeNull()
    expect(screen.getByText(/AI is off for this case/)).toBeInTheDocument()
  })
})

describe("files and past imports", () => {
  it("lists what can be imported, and undoes an import once (GRAPH-010)", async () => {
    let undone = false
    const after = {
      ...done,
      undone_at: "2026-10-03T10:00:00Z",
      undone: { removed: 2, retracted: 4, kept: 1, unmerged: 0 },
    }
    server.use(
      http.get(api("/cases/:id/evidence"), () =>
        HttpResponse.json({
          items: [file, makeEvidence({ sha256: "a".repeat(64) })],
          next_cursor: null,
        })
      ),
      http.get(api("/cases/:id/imports"), () =>
        HttpResponse.json({ items: [undone ? after : done] })
      ),
      http.post(api("/imports/:id/undo"), () => {
        undone = true
        return HttpResponse.json(after)
      })
    )
    await renderApp(PAGE)
    const user = userEvent.setup()
    await button("Import calls.csv")
    // A picture is no table.
    expect(screen.queryByRole("button", { name: /frame.png/ })).toBeNull()
    await user.click(await button("Undo"))
    const dialog = await screen.findByRole("alertdialog")
    await user.click(
      within(dialog).getByRole("button", { name: "Undo import" })
    )
    expect(
      await screen.findByText(/Undone: 2 entities and 4 values taken back/)
    ).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull()
  })

  it("loads an entity stream without a mapping (GRAPH-008)", async () => {
    let body: unknown
    server.use(
      http.get(api("/evidence/:sha"), () =>
        HttpResponse.json({ ...file, original_name: "people.ftm.json" })
      ),
      http.post(api("/cases/:id/graph/import"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({ ...done, kind: "ftm" }, { status: 201 })
      })
    )
    await open()
    const user = userEvent.setup()
    await user.type(await screen.findByLabelText(/Name of the source/), "reg")
    await user.click(await button("Import"))
    expect(
      await screen.findByRole("region", { name: "Imported" })
    ).toHaveTextContent("Imported 2 lines.")
    expect(body).toEqual({ evidence_sha256: file.sha256, source: "reg" })
  })
})
