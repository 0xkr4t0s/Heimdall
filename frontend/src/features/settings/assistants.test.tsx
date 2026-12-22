import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { McpAccessOut, McpToken } from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const laptop: McpToken = {
  id: "01JF0000000000000000000TK1",
  name: "Laptop",
  runs: false,
  created_at: "2026-12-22T08:00:00Z",
  last_used_at: null,
}
const secret = `hdmcp_${"A".repeat(43)}`

/** A Heimdall that keeps what the page changes. */
function serve(first: McpAccessOut) {
  const state = { access: first, made: null as unknown }
  server.use(
    http.get(api("/mcp/access"), () => HttpResponse.json(state.access)),
    http.put(api("/mcp/access"), async ({ request }) => {
      const { enabled } = (await request.json()) as { enabled: boolean }
      state.access = { ...state.access, enabled }
      return HttpResponse.json(state.access)
    }),
    http.post(api("/mcp/tokens"), async ({ request }) => {
      state.made = await request.json()
      const { name, runs } = state.made as { name: string; runs: boolean }
      if (state.access.tokens.some((t) => t.name === name))
        return HttpResponse.json(
          { title: "Conflict", status: 409, detail: "that name is taken" },
          { status: 409 }
        )
      const token = { ...laptop, id: "01JF0000000000000000000TK2", name, runs }
      state.access = {
        ...state.access,
        tokens: [...state.access.tokens, token],
      }
      return HttpResponse.json({ ...token, token: secret }, { status: 201 })
    }),
    http.delete(api("/mcp/tokens/:id"), ({ params }) => {
      const tokens = state.access.tokens.filter((t) => t.id !== params.id)
      state.access = { ...state.access, tokens }
      return new HttpResponse(null, { status: 204 })
    })
  )
  return state
}

describe("AI assistants in Settings (CORE-014)", () => {
  it("is off until it is turned on", async () => {
    const state = serve({ enabled: false, tokens: [] })
    await renderApp("/settings")
    const user = userEvent.setup()
    const on = await screen.findByRole("switch", {
      name: "Let assistants connect",
    })
    expect(on).not.toBeChecked()
    expect(screen.getByText(/No token works/)).toBeInTheDocument()
    await user.click(on)
    await waitFor(() => expect(on).toBeChecked())
    expect(state.access.enabled).toBe(true)
  })

  it("shows a new token once, with the command that uses it", async () => {
    const state = serve({ enabled: true, tokens: [laptop] })
    await renderApp("/settings")
    const user = userEvent.setup()
    const make = await screen.findByRole("button", { name: "Make a token" })
    expect(make).toBeDisabled()
    await user.type(screen.getByLabelText("New token for"), "Laptop")
    await user.click(make)
    expect(await screen.findByText("that name is taken")).toBeInTheDocument()

    await user.clear(screen.getByLabelText("New token for"))
    await user.type(screen.getByLabelText("New token for"), "Desk")
    await user.click(screen.getByRole("switch", { name: "May start tools" }))
    await user.click(make)
    expect(await screen.findByLabelText("Token")).toHaveTextContent(secret)
    expect(screen.getByLabelText("Command")).toHaveTextContent(
      `/api/mcp --header "Authorization: Bearer ${secret}"`
    )
    expect(state.made).toEqual({ name: "Desk", runs: true })
    const list = await screen.findByRole("list", { name: "Tokens" })
    expect(await within(list).findByText("Desk")).toBeInTheDocument()
    expect(within(list).getByText(/Reads and starts tools/)).toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: "I've copied it" }))
    expect(screen.queryByText(new RegExp(secret))).not.toBeInTheDocument()
  })

  it("revokes a token after asking", async () => {
    const state = serve({ enabled: true, tokens: [laptop] })
    await renderApp("/settings")
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("button", { name: "Revoke Laptop" })
    )
    expect(state.access.tokens).toHaveLength(1)
    const dialog = await screen.findByRole("alertdialog")
    await user.click(within(dialog).getByRole("button", { name: "Revoke" }))
    await waitFor(() =>
      expect(screen.queryByText("Laptop")).not.toBeInTheDocument()
    )
    expect(state.access.tokens).toHaveLength(0)
  })
})
