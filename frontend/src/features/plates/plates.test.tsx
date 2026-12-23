import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type { CasePlate, ClueView, PlateServices } from "@/api/gen/types.gen"
import {
  CASE_ID,
  INVESTIGATION_ID,
  names,
  runState,
  session,
} from "@/features/investigations/testing"
import { FakeEventSource } from "@/test/event-source"
import { api, makeCase, plateServices, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { countryName, either } from "./model"

const PAGE = `/cases/${CASE_ID}/investigations/${INVESTIGATION_ID}`

beforeEach(() => {
  FakeEventSource.instances = []
  vi.stubGlobal("EventSource", FakeEventSource)
})

const clue: ClueView = {
  ...names,
  id: "C-PLATE",
  type: "licence_plate",
  value: { quote: "AB12 CDE" },
  summary: "A van's plate",
  status: "proposed",
}

const seen = (over: Partial<CasePlate> = {}): CasePlate => ({
  plate: "AB12CDE",
  complete: true,
  countries: ["GB"],
  investigation_ids: [INVESTIGATION_ID],
  lookups: [],
  ...over,
})

const withKey = (id: string): PlateServices => ({
  ...plateServices,
  services: plateServices.services.map((s) =>
    s.id === id ? { ...s, ready: true, key_source: "environment" } : s
  ),
})

/** The run of an investigation that read these plates, and the jobs it was asked to start. */
function mockRun(
  plates: CasePlate[],
  services = plateServices,
  clues = [clue]
) {
  const jobs: unknown[] = []
  let now = plates
  const base = "/geoint/investigations/:id"
  server.use(
    http.get(api("/cases/:id"), () =>
      HttpResponse.json(makeCase({ id: CASE_ID, llm_policy: "hosted" }))
    ),
    http.get(api(base), () => HttpResponse.json(runState({ clues }))),
    http.get(api(`${base}/session`), () => HttpResponse.json(session)),
    http.get(api(`${base}/tools`), () =>
      HttpResponse.json({ tools: [], outside_tools: "ask", round: 3 })
    ),
    http.get(api(`${base}/steps`), () =>
      HttpResponse.json({ items: [], next_cursor: null })
    ),
    http.get(api("/cases/:id/ai/proposals"), () =>
      HttpResponse.json({ items: [] })
    ),
    http.get(api("/plate-services"), () => HttpResponse.json(services)),
    http.get(api("/cases/:id/plates"), () => HttpResponse.json(now)),
    http.post(api("/cases/:id/jobs"), async ({ request }) => {
      jobs.push(await request.json())
      now = now.map((p) => ({
        ...p,
        lookups: [{ job_id: "J1", status: "succeeded", country: "GB" }],
      }))
      return HttpResponse.json({ job_id: "J1" }, { status: 202 })
    })
  )
  return jobs
}

const strip = () => screen.findByRole("region", { name: "Number plates" })

describe("plates an investigation read (INV-012, UI-015)", () => {
  it("names the services whose key would do, and links to Settings", async () => {
    mockRun([seen()])
    await renderApp(PAGE)
    const plates = within(await strip())
    expect(plates.getByText("AB12CDE")).toBeInTheDocument()
    expect(plates.getByText("United Kingdom")).toBeInTheDocument()
    expect(
      plates.getByText(
        /Add a key for DVLA Vehicle Enquiry Service or RegCheck to look it up/
      )
    ).toBeInTheDocument()
    expect(
      plates.getByRole("link", { name: "Add a key in Settings" })
    ).toHaveAttribute("href", "/settings#number-plates")
    expect(plates.queryByRole("button", { name: "Look it up" })).toBeNull()
  })

  it("looks a plate up once its country's service has a key", async () => {
    const jobs = mockRun([seen()], withKey("dvla"))
    await renderApp(PAGE)
    const plates = within(await strip())
    expect(
      plates.getByText("Sends the plate to DVLA Vehicle Enquiry Service.")
    ).toBeInTheDocument()
    expect(jobs).toEqual([])
    await userEvent.click(plates.getByRole("button", { name: "Look it up" }))
    expect(
      await plates.findByRole("link", { name: "Looked up" })
    ).toHaveAttribute("href", `/cases/${CASE_ID}/jobs/J1`)
    expect(jobs).toEqual([
      { adapters: ["inv_plate"], input: { plate: "AB12CDE", country: "GB" } },
    ])
  })

  it("asks for the country and the state when they aren't known", async () => {
    const jobs = mockRun([seen({ countries: [] })], withKey("regcheck"))
    await renderApp(PAGE)
    const plates = within(await strip())
    await userEvent.selectOptions(
      plates.getByLabelText("Country of AB12CDE"),
      "United States"
    )
    const look = plates.getByRole("button", { name: "Look it up" })
    expect(look).toBeDisabled()
    await userEvent.type(
      plates.getByLabelText("State or province of AB12CDE"),
      "CA"
    )
    await userEvent.click(look)
    await waitFor(() =>
      expect(jobs).toEqual([
        {
          adapters: ["inv_plate"],
          input: { plate: "AB12CDE", country: "US", state: "CA" },
        },
      ])
    )
  })

  it("offers nothing for an unread character or a country nobody knows", async () => {
    mockRun([
      seen({ plate: "AB1?CDE", complete: false }),
      seen({ plate: "123", countries: ["KP"] }),
    ])
    await renderApp(PAGE)
    const plates = within(await strip())
    expect(
      plates.getByText(/Not every character could be read/)
    ).toBeInTheDocument()
    expect(
      plates.getByText("No lookup service knows the plates of North Korea.")
    ).toBeInTheDocument()
    expect(plates.queryByRole("button")).toBeNull()
  })

  it("stays away without a plate, and asks the server nothing", async () => {
    const asked = vi.fn()
    mockRun([seen()], plateServices, [{ ...clue, status: "rejected" }])
    server.use(
      http.get(api("/cases/:id/plates"), () => {
        asked()
        return HttpResponse.json([])
      })
    )
    await renderApp(PAGE)
    await screen.findByRole("heading", { name: "What it has found" })
    expect(screen.queryByRole("region", { name: "Number plates" })).toBeNull()
    expect(asked).not.toHaveBeenCalled()
  })
})

describe("number plate keys in Settings (UI-015)", () => {
  const section = () => screen.findByRole("region", { name: "Number plates" })

  it("shows the services of a country and saves a key write-only", async () => {
    let sent: unknown = null
    server.use(
      http.put(api("/plate-services/dvla/key"), async ({ request }) => {
        sent = await request.json()
        const next = withKey("dvla")
        return HttpResponse.json({
          ...next,
          services: next.services.map((s) =>
            s.id === "dvla"
              ? { ...s, key_source: "settings", key_hint: "9f3a" }
              : s
          ),
        })
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    const plates = within(await section())
    expect(
      await plates.findByRole("heading", { name: "RDW open data" })
    ).toBeInTheDocument()
    expect(plates.getByText("Ready, needs no key.")).toBeInTheDocument()

    await user.selectOptions(plates.getByLabelText("Country"), "United Kingdom")
    expect(plates.queryByRole("heading", { name: "RDW open data" })).toBeNull()
    expect(
      plates.getByRole("heading", { name: "RegCheck" })
    ).toBeInTheDocument()

    await user.click(
      plates.getByRole("button", {
        name: "Add key for DVLA Vehicle Enquiry Service",
      })
    )
    const input = plates.getByLabelText("DVLA Vehicle Enquiry Service key")
    expect(input).toHaveAttribute("type", "password")
    await user.type(input, "entered-key-9f3a")
    await user.click(plates.getByRole("button", { name: "Save key" }))
    expect(
      await plates.findByText("A key ending in 9f3a was entered here.")
    ).toBeInTheDocument()
    expect(sent).toEqual({ key: "entered-key-9f3a" })
    expect(screen.queryByDisplayValue("entered-key-9f3a")).toBeNull()
    expect(
      plates.getByRole("button", {
        name: "Remove key for DVLA Vehicle Enquiry Service",
      })
    ).toBeInTheDocument()
  })

  it("explains how to turn key storage on when it is off", async () => {
    server.use(
      http.get(api("/plate-services"), () =>
        HttpResponse.json({ ...plateServices, key_storage_ready: false })
      )
    )
    await renderApp("/settings")
    const plates = within(await section())
    expect(
      await plates.findByText(/set HEIMDALL_SECRETS_KEY in deploy\/.env/)
    ).toBeInTheDocument()
    expect(plates.queryByRole("button", { name: /Add key/ })).toBeNull()
  })
})

it("names countries and lists choices in words", () => {
  expect(countryName("GB")).toBe("United Kingdom")
  expect(countryName("not a code")).toBe("not a code")
  expect(either(["A"])).toBe("A")
  expect(either(["A", "B", "C"])).toBe("A, B or C")
})
