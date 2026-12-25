/// <reference types="node" />
import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join, resolve } from "node:path"
import {
  RouterProvider,
  createMemoryHistory,
  createRootRoute,
  createRouter,
} from "@tanstack/react-router"
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, describe, expect, it, vi } from "vitest"

import type { ResultOut } from "@/api/gen/types.gen"
import { ResultList } from "../result-view"
import { TOOLS, VIEWS } from "./kinds"
import { SAMPLE_KINDS, result, samples, sha } from "./samples"

const CASE = "01K6CASE0000000000000000001"
const ROOT = resolve(process.cwd(), "..")
const ADAPTERS = join(ROOT, "adapters")
const text = (...path: string[]) => readFileSync(join(...path), "utf8")

/** Every tool by name, with its crate's folder. A crate can hold two. */
const catalogue = readdirSync(ADAPTERS, { withFileTypes: true })
  .filter((d) => d.isDirectory())
  .flatMap(({ name: folder }) => {
    const crate = join(ADAPTERS, folder)
    return readdirSync(crate)
      .filter((file) => file.endsWith(".toml") && file !== "Cargo.toml")
      .map((file) => ({
        name: /^name = "(\w+)"$/m.exec(text(crate, file))?.[1] ?? file,
        crate,
      }))
  })

const sourceOf = (crate: string) =>
  readdirSync(join(crate, "src"), { recursive: true, encoding: "utf8" })
    .filter((file) => file.endsWith(".rs"))
    .map((file) => text(crate, "src", file))
    .join("\n")

const GOLDEN = ["runs.json", "parity_runs.json"]
const goldens = catalogue
  .flatMap(({ name, crate }) =>
    GOLDEN.map((file) => ({ name, path: join(crate, "tests/fixtures", file) }))
  )
  .filter(({ path }) => existsSync(path))

async function show(results: ResultOut[]) {
  const router = createRouter({
    routeTree: createRootRoute({
      component: () => <ResultList results={results} caseId={CASE} />,
    }),
    history: createMemoryHistory(),
  })
  await router.load()
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <RouterProvider router={router as never} />
    </QueryClientProvider>
  )
}

/** A view that breaks falls back to field names, and React reports what it threw. */
const reported = () => vi.spyOn(console, "error").mockImplementation(() => {})

afterEach(() => vi.restoreAllMocks())

describe("every tool's result (UI-012)", () => {
  it("has a view, or a reason why it needs none", () => {
    expect(catalogue.length).toBeGreaterThan(50)
    const missing = catalogue.filter(({ name }) => !(name in TOOLS))
    expect(missing.map((t) => t.name)).toEqual([])
    const names = new Set(catalogue.map((t) => t.name))
    expect(Object.keys(TOOLS).filter((name) => !names.has(name))).toEqual([])
    for (const [tool, kinds] of Object.entries(TOOLS)) {
      if (!Array.isArray(kinds)) expect(kinds.plain, tool).not.toBe("")
      else expect(kinds.length, tool).toBeGreaterThan(0)
    }
  })

  it("is of a kind the tool's own code has, and that kind has a view", () => {
    const shared = text(ROOT, "crates/heimdall-adapter-sdk/src/revimg_kit.rs")
    for (const { name, crate } of catalogue) {
      const kinds = TOOLS[name]
      if (!Array.isArray(kinds)) continue
      const code = sourceOf(crate) + shared
      for (const kind of kinds) {
        expect(VIEWS, name).toHaveProperty(kind)
        expect(code.includes(`pub struct ${kind} {`), `${name}: ${kind}`).toBe(
          true
        )
      }
    }
    const used = new Set(Object.values(TOOLS).flat())
    expect(Object.keys(VIEWS).filter((kind) => !used.has(kind))).toEqual([])
  })

  it.each(SAMPLE_KINDS)("shows a %s without falling back", async (kind) => {
    const errors = reported()
    const results = samples(kind)
    const { container } = await show(results)
    expect(errors).not.toHaveBeenCalled()
    expect(container).not.toHaveTextContent(/undefined|NaN|\[object|null/)
    expect(container).not.toHaveTextContent(/[{}]/)
    const json = screen.getAllByRole("button", { name: "Show JSON" })
    await userEvent.click(json[0])
    expect(container).toHaveTextContent(/\{/)
  })

  // The results the Python tools wrote, through the views: they are what the adapters are held to.
  it.each(goldens)("shows what the golden runs of $name hold", async (g) => {
    const kinds = TOOLS[g.name]
    if (!Array.isArray(kinds)) return
    const golden = JSON.parse(text(g.path)) as unknown
    const runs = Array.isArray(golden)
      ? golden
      : ((golden as { runs?: unknown[] }).runs ?? [])
    const payloads = (runs as { results?: unknown }[]).flatMap((r) =>
      Array.isArray(r.results) ? (r.results as object[]).slice(0, 3) : []
    )
    const step = Math.max(1, Math.floor(payloads.length / 25))
    const some = payloads.filter((p, i) => p && i % step === 0)
    // Older golden files don't name the kind; it is the tool's first there.
    const errors = reported()
    await show(some.map((p, n) => result(kinds[0], p, n)))
    expect(errors).not.toHaveBeenCalled()
  })
})

describe("the list of results", () => {
  it("puts results of one kind in one table, with evidence and one JSON link", async () => {
    await show([...samples("DnsRecord"), ...samples("DnsRecordSet")])
    expect(
      screen.getByRole("heading", { name: "3 DNS records" })
    ).toBeInTheDocument()
    const records = screen.getByRole("table", { name: "DNS records" })
    expect(within(records).getAllByRole("row")).toHaveLength(4)
    expect(within(records).getByText("1 second")).toBeInTheDocument()
    expect(
      screen.getAllByRole("link", { name: "01010101…0101" })[0]
    ).toHaveAttribute("href", `/cases/${CASE}/evidence?sha=${sha(1)}`)
    expect(screen.getAllByRole("button", { name: "Show JSON" })).toHaveLength(2)
  })

  it("leaves a column out that no row has a value for", async () => {
    const [seen] = samples("AircraftSeen").slice(1)
    await show([seen])
    expect(
      screen.getByRole("columnheader", { name: "Seen here" })
    ).toBeVisible()
    expect(screen.queryByRole("columnheader", { name: "Nearest" })).toBeNull()
  })

  it("reads a certificate's times as UTC and shortens its issuer", async () => {
    await show(samples("CtListing"))
    expect(screen.getByText("Let's Encrypt R11")).toBeInTheDocument()
    // Valid from, and when it was logged.
    expect(screen.getAllByText("1 Nov 2026")).toHaveLength(2)
  })

  it("links to no onion page and to no captured site", async () => {
    await show([...samples("OnionHit"), ...samples("PageCaptureResult")])
    const outside = screen
      .getAllByRole("link")
      .filter((a) => /^https?:/.test(a.getAttribute("href") ?? ""))
    expect(outside).toEqual([])
    expect(
      screen.getByRole("img", { name: "Screenshot of The port" })
    ).toHaveAttribute("src", `/api/evidence/${sha(10)}/content?case_id=${CASE}`)
  })

  it("marks what a model wrote as unchecked (AI-002)", async () => {
    await show(samples("CaseSummary"))
    expect(screen.getByText("Written by AI")).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Northwind Shipping: jurisdiction mt" })
    ).toHaveAttribute("href", `/cases/${CASE}/graph?root=hd-company`)
  })

  it("lists a kind it doesn't know by field name", async () => {
    await show([
      result("SomethingNew", {
        first_name: "Alex",
        checked: false,
        items: [{ a: 1 }],
        nested: { a: 1 },
      }),
    ])
    expect(screen.getByText("First name")).toBeInTheDocument()
    expect(screen.getByText("Alex")).toBeInTheDocument()
    expect(screen.getByText("No")).toBeInTheDocument()
    expect(screen.getByText("1 item")).toBeInTheDocument()
  })

  it("still lists a result that lacks fields its view needs", async () => {
    reported()
    await show([
      result("RdapDomain", { ldh_name: "old.example" }),
      result("DnsRecord", { name: "old.example" }, 1),
    ])
    expect(screen.getByText("Ldh name")).toBeInTheDocument()
    expect(screen.getAllByText("old.example")).toHaveLength(2)
  })
})
