import { screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { HelperOut } from "@/api/gen/types.gen"
import { api, noHelper, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const paired: HelperOut = {
  ...noHelper,
  paired: {
    name: "Studio",
    platform: "macos aarch64",
    version: "0.1.0",
    paired_at: "2026-12-22T08:00:00Z",
    last_connected_at: "2026-12-22T08:01:00Z",
  },
  connected: true,
  actions: ["status", "test_container"],
}

/** A Heimdall whose helper the test changes as it goes. */
function serve(first: HelperOut) {
  const state = { helper: first }
  server.use(
    http.get(api("/helper"), () => HttpResponse.json(state.helper)),
    http.delete(api("/helper"), () => {
      state.helper = noHelper
      return new HttpResponse(null, { status: 204 })
    })
  )
  return state
}

describe("Local helper in Settings (NFR-013)", () => {
  it("pairs with a code that needs the authenticator", async () => {
    const state = serve(noHelper)
    const expires = new Date(Date.now() + 5 * 60_000).toISOString()
    let sent: unknown = null
    server.use(
      http.post(api("/helper/pairing"), async ({ request }) => {
        sent = await request.json()
        if ((sent as { totp: string }).totp !== "123456")
          return HttpResponse.json(
            { title: "Unprocessable", status: 422, detail: "wrong code" },
            { status: 422 }
          )
        state.helper = { ...noHelper, pairing_expires_at: expires }
        return HttpResponse.json({
          code: "ABCDE-FGHJK-MNPQR-STVWX",
          expires_at: expires,
        })
      })
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("button", { name: "Pair a helper" })
    )
    const get = screen.getByRole("button", { name: "Get a pairing code" })
    expect(get).toBeDisabled()
    await user.type(screen.getByLabelText("Authenticator code"), "000000")
    await user.click(get)
    expect(await screen.findByText("wrong code")).toBeInTheDocument()
    await user.type(screen.getByLabelText("Authenticator code"), "123456")
    await user.click(get)
    expect(await screen.findByLabelText("Pairing code")).toHaveTextContent(
      "ABCDE-FGHJK-MNPQR-STVWX"
    )
    expect(sent).toEqual({ totp: "123456" })

    state.helper = paired
    expect(
      await screen.findByText("Studio", {}, { timeout: 4000 })
    ).toBeInTheDocument()
    expect(screen.queryByText(/ABCDE/)).not.toBeInTheDocument()
  })

  it("says when the pairing code has expired", async () => {
    const state = serve(noHelper)
    server.use(
      http.post(api("/helper/pairing"), () =>
        HttpResponse.json({
          code: "ABCDE-FGHJK-MNPQR-STVWX",
          expires_at: new Date().toISOString(),
        })
      )
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("button", { name: "Pair a helper" })
    )
    await user.type(screen.getByLabelText("Authenticator code"), "123456")
    await user.click(screen.getByRole("button", { name: "Get a pairing code" }))
    await screen.findByLabelText("Pairing code")
    state.helper = noHelper
    expect(
      await screen.findByText(/code has expired/, {}, { timeout: 4000 })
    ).toBeInTheDocument()
    expect(screen.queryByText(/ABCDE/)).not.toBeInTheDocument()
  })

  it("checks Docker, tests a container and disconnects", async () => {
    serve(paired)
    server.use(
      http.post(api("/helper/status"), () =>
        HttpResponse.json({
          version: "0.1.0",
          docker_version: "29.1.0",
          docker_problem: null,
          containers: 0,
          limits: {
            memory_mb: 2048,
            cpus: 2,
            processes: 256,
            scratch_mb: 512,
            timeout_s: 900,
            at_once: 2,
          },
        })
      ),
      http.post(api("/helper/test"), () =>
        HttpResponse.json({
          sealed: false,
          checks: [
            { name: "It can't reach Docker", held: true },
            { name: "Its memory is limited", held: false },
          ],
        })
      )
    )
    await renderApp("/settings")
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("button", { name: "Check Docker and limits" })
    )
    expect(await screen.findByText(/Docker 29\.1\.0 is running/)).toBeVisible()
    expect(screen.getByText(/2048 MB of memory/)).toHaveTextContent(
      "15 minutes"
    )
    await user.click(
      screen.getByRole("button", { name: "Test a sealed container" })
    )
    expect(await screen.findByText(/wasn't sealed/)).toBeInTheDocument()
    expect(
      screen.getByText("Fails · Its memory is limited")
    ).toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: "Disconnect" }))
    const dialog = await screen.findByRole("alertdialog")
    expect(dialog).toHaveTextContent("forget each other's keys")
    await user.click(
      screen.getAllByRole("button", { name: "Disconnect" }).at(-1)!
    )
    expect(await screen.findByText(/No helper is paired/)).toBeInTheDocument()
  })

  it("shows how to start a paired helper, and only what it does", async () => {
    serve({ ...paired, connected: false, actions: [] })
    await renderApp("/settings")
    expect(await screen.findByText("heimdall-helper run")).toBeInTheDocument()
    expect(screen.getByText(/last connected/)).toBeInTheDocument()
    expect(
      screen.queryByRole("button", { name: "Test a sealed container" })
    ).not.toBeInTheDocument()
  })

  it("says why no helper can be paired", async () => {
    serve({ ...noHelper, problem: "set HEIMDALL_SECRETS_KEY first" })
    await renderApp("/settings")
    expect(
      await screen.findByText("set HEIMDALL_SECRETS_KEY first")
    ).toBeInTheDocument()
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "Pair a helper" })
      ).not.toBeInTheDocument()
    )
  })
})
