import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

describe("cases (CORE-001)", () => {
  it("lists open cases and filters to archived ones", async () => {
    server.use(
      http.get(api("/cases"), () =>
        HttpResponse.json({
          items: [
            makeCase(),
            makeCase({
              id: "01K6CASE000000000000000002",
              title: "Baltic AIS gap",
              status: "archived",
            }),
          ],
          next_cursor: null,
        })
      )
    )
    await renderApp("/cases")
    expect(
      await screen.findByRole("link", { name: "Grain terminal fire" })
    ).toBeInTheDocument()
    expect(
      screen.queryByRole("link", { name: "Baltic AIS gap" })
    ).not.toBeInTheDocument()
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: /Archived/ }))
    expect(
      await screen.findByRole("link", { name: "Baltic AIS gap" })
    ).toBeInTheDocument()
  })

  it("renames a case from its row menu", async () => {
    let body: unknown
    server.use(
      http.patch(api("/cases/:id"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(makeCase({ title: "Grain terminal arson" }))
      })
    )
    await renderApp("/cases")
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("button", {
        name: "Actions for Grain terminal fire",
      })
    )
    await user.click(await screen.findByRole("menuitem", { name: "Rename" }))
    const dialog = await screen.findByRole("dialog")
    const title = within(dialog).getByLabelText("Title")
    await user.clear(title)
    await user.type(title, "Grain terminal arson")
    await user.click(
      within(dialog).getByRole("button", { name: "Rename case" })
    )
    await waitFor(() => expect(body).toEqual({ title: "Grain terminal arson" }))
  })

  it("creates a case and opens it", async () => {
    let body: unknown
    server.use(
      http.post(api("/cases"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(
          makeCase({ id: "01K6CASE000000000000000009", title: "New lead" }),
          { status: 201 }
        )
      })
    )
    const { router } = await renderApp("/cases")
    const user = userEvent.setup()
    await user.click(
      (await screen.findAllByRole("button", { name: "New case" }))[0]
    )
    const dialog = await screen.findByRole("dialog")
    await user.type(within(dialog).getByLabelText("Title"), "New lead")
    await user.type(within(dialog).getByLabelText("Tags"), "media, geo")
    await user.click(
      within(dialog).getByRole("button", { name: "Create case" })
    )
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        "/cases/01K6CASE000000000000000009"
      )
    )
    expect(body).toEqual({
      title: "New lead",
      description: "",
      tags: ["media", "geo"],
    })
  })

  it("shows field errors from the API next to the field", async () => {
    server.use(
      http.post(api("/cases"), () =>
        HttpResponse.json(
          {
            title: "Invalid input",
            status: 422,
            errors: [{ loc: ["body", "title"], msg: "too long" }],
          },
          { status: 422 }
        )
      )
    )
    await renderApp("/cases")
    const user = userEvent.setup()
    await user.click(
      (await screen.findAllByRole("button", { name: "New case" }))[0]
    )
    const dialog = await screen.findByRole("dialog")
    await user.type(within(dialog).getByLabelText("Title"), "x")
    await user.click(
      within(dialog).getByRole("button", { name: "Create case" })
    )
    expect(await within(dialog).findByText("too long")).toBeInTheDocument()
  })
})

describe("case AI policy (AI-006)", () => {
  it("switches a case to the local model only", async () => {
    let body: unknown
    server.use(
      http.patch(api("/cases/:id"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(makeCase({ llm_policy: "local_only" }))
      })
    )
    await renderApp(`/cases/${makeCase().id}`)
    const user = userEvent.setup()
    expect(
      await screen.findByRole("radio", { name: "Claude API" })
    ).toBeChecked()
    await user.click(screen.getByRole("radio", { name: "Local model only" }))
    await waitFor(() => expect(body).toEqual({ llm_policy: "local_only" }))
    await waitFor(() =>
      expect(
        screen.getByRole("radio", { name: "Local model only" })
      ).toBeChecked()
    )
  })
})
