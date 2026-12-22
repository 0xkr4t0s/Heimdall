import { act, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import type { CodeOut, CodeStorageOut } from "@/api/gen/types.gen"
import { api, makeJob, noCode, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

// xterm.js needs a layout and a canvas; the tests check how the page drives it.
const terminals = vi.hoisted(() => {
  class FakeTerminal {
    static instances: FakeTerminal[] = []
    cols = 100
    rows = 30
    options: Record<string, unknown>
    written: string[] = []
    disposed = false
    type: (text: string) => void = () => {}
    ask: Record<number, (data: string) => boolean> = {}
    parser = {
      registerOscHandler: (code: number, f: (data: string) => boolean) => {
        this.ask[code] = f
      },
    }
    constructor(options: Record<string, unknown>) {
      this.options = options
      FakeTerminal.instances.push(this)
    }
    loadAddon() {}
    open() {}
    focus() {}
    onData(f: (text: string) => void) {
      this.type = f
    }
    onBinary() {}
    onResize() {}
    write(data: Uint8Array | string, done?: () => void) {
      this.written.push(
        typeof data === "string" ? data : new TextDecoder().decode(data)
      )
      done?.()
    }
    dispose() {
      this.disposed = true
    }
  }
  return FakeTerminal
})
vi.mock("@xterm/xterm", () => ({ Terminal: terminals }))
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class {
    fit() {}
  },
}))

class FakeSocket {
  static readonly OPEN = 1
  static instances: FakeSocket[] = []
  readyState = 1
  sent: string[] = []
  onmessage: (event: { data: unknown }) => void = () => {}
  onclose: () => void = () => {}
  readonly url: string
  constructor(url: URL) {
    this.url = String(url)
    FakeSocket.instances.push(this)
  }
  send(data: Uint8Array | string) {
    this.sent.push(
      typeof data === "string" ? data : new TextDecoder().decode(data)
    )
  }
  close() {
    this.readyState = 3
  }
  shows(text: string) {
    act(() => this.onmessage({ data: new TextEncoder().encode(text).buffer }))
  }
  goesLive() {
    act(() => this.onmessage({ data: '{"type":"live"}' }))
  }
}

const running: CodeOut = {
  helper: "ready",
  session: {
    id: "0a1b2c3d",
    phase: "running",
    progress: null,
    since: "2026-12-22T09:00:00Z",
  },
  last_end: null,
}
const storage: CodeStorageOut = {
  sessions: [
    {
      id: "0a1b2c3d",
      created_at: "2026-12-22T09:00:00Z",
      bytes: 42_000_000_000,
      running: false,
    },
  ],
  sign_in_bytes: 1000,
  image_bytes: 4_000_000_000,
  old_image_bytes: 0,
  session_limit_bytes: 64_000_000_000,
  repository: "https://github.com/0xkr4t0s/Heimdall",
}

/** An API whose state the test changes. */
function serve(first: CodeOut) {
  const state = { code: first, asked: [] as [string, unknown][] }
  const asked = async (what: string, request: Request) => {
    const text = await request.text()
    state.asked.push([what, text ? JSON.parse(text) : null])
  }
  const done = () => new HttpResponse(null, { status: 204 })
  server.use(
    http.get(api("/code"), () => HttpResponse.json(state.code)),
    http.post(api("/code/session"), async ({ request }) => {
      await asked("start", request)
      state.code = running
      return HttpResponse.json(running)
    }),
    http.delete(api("/code/session"), async ({ request }) => {
      await asked("stop", request)
      state.code = {
        helper: "ready",
        session: null,
        last_end: {
          id: "0a1b2c3d",
          reason: "stopped",
          message: null,
          at: "2026-12-22T10:00:00Z",
        },
      }
      return done()
    }),
    http.post(api("/code/terminal"), () =>
      HttpResponse.json({
        ws_path: `/api/code/terminal?token=t${FakeSocket.instances.length}`,
        expires_in_s: 60,
      })
    ),
    http.post(api("/code/prompt"), async ({ request }) => {
      await asked("prompt", request)
      return done()
    }),
    http.post(api("/code/storage"), () => HttpResponse.json(storage)),
    http.post(api("/code/clean-up"), async ({ request }) => {
      await asked("clean", request)
      return done()
    })
  )
  return state
}

async function socket(n = 1) {
  await waitFor(() => expect(FakeSocket.instances).toHaveLength(n))
  return FakeSocket.instances[n - 1]
}

describe("the Code panel (AI-016)", () => {
  beforeEach(() => {
    terminals.instances = []
    FakeSocket.instances = []
    vi.stubGlobal("WebSocket", FakeSocket)
  })
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it("says what is missing before a session can start", async () => {
    const state = serve(noCode)
    const { queryClient } = await renderApp("/code")
    expect(
      await screen.findByText("What you type here leaves this computer")
    ).toBeInTheDocument()
    expect(
      await screen.findByRole("link", { name: "Open Settings" })
    ).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "New session" })).toBeNull()
    state.code = { ...noCode, helper: "not_connected" }
    await act(() => queryClient.invalidateQueries())
    expect(await screen.findByText("heimdall-helper run")).toBeInTheDocument()
    state.code = { ...noCode, helper: "outdated" }
    await act(() => queryClient.invalidateQueries())
    expect(
      await screen.findByText(/too old for Claude Code/)
    ).toBeInTheDocument()
  })

  it("runs a session in the terminal, and stops it", async () => {
    const user = userEvent.setup()
    const state = serve({ ...noCode, helper: "ready" })
    await renderApp("/code")
    await user.click(await screen.findByRole("button", { name: "New session" }))
    const ws = await socket()
    expect(state.asked).toEqual([
      ["start", { cols: 120, rows: 36, session: null }],
    ])
    expect(ws.url).toBe("ws://localhost:3000/api/code/terminal?token=t0")
    const [terminal] = terminals.instances

    // What the past makes the terminal answer isn't sent, and nothing it asks for is offered.
    ws.shows("hello")
    act(() => terminal.type("\x1b[?1;2c"))
    act(() => void terminal.ask[52](`c;${btoa("old")}`))
    expect(ws.sent).toEqual([])
    expect(
      screen.queryByRole("group", { name: "From the terminal" })
    ).toBeNull()
    ws.goesLive()
    expect(terminal.written.join("")).toBe("hello")
    act(() => terminal.type("yes\r"))
    expect(ws.sent).toEqual(['{"cols":100,"rows":30}', "yes\r"])

    await user.click(screen.getByRole("button", { name: "Stop" }))
    expect(
      await screen.findByText(/The session was stopped/)
    ).toBeInTheDocument()
    // Its last words stay on the screen.
    expect(terminal.disposed).toBe(false)
    expect(screen.getByTestId("code-terminal")).toBeInTheDocument()
  })

  it("offers a link of the terminal and opens it only when told to", async () => {
    const user = userEvent.setup()
    const open = vi.spyOn(window, "open").mockReturnValue(null)
    serve(running)
    await renderApp("/code")
    const ws = await socket()
    ws.goesLive()
    const link = "https://claude.ai/oauth/authorize?code=true"
    act(() => void terminals.instances[0].ask[52](`c;${btoa(link)}`))
    const offer = screen.getByRole("group", { name: "From the terminal" })
    expect(within(offer).getByText("claude.ai")).toBeInTheDocument()
    expect(within(offer).getByText(link)).toBeInTheDocument()
    expect(open).not.toHaveBeenCalled()
    await user.click(
      within(offer).getByRole("button", { name: "Open in a new tab" })
    )
    expect(open).toHaveBeenCalledWith(link, "_blank", "noopener,noreferrer")

    // Anything but a whole https address can only be copied.
    act(() => void terminals.instances[0].ask[52](`c;${btoa("rm -rf /")}`))
    expect(screen.getByText("rm -rf /")).toBeInTheDocument()
    expect(
      screen.queryByRole("button", { name: "Open in a new tab" })
    ).toBeNull()
  })

  it("opens the terminal again with a new link", async () => {
    const user = userEvent.setup()
    serve(running)
    await renderApp("/code")
    const first = await socket()
    first.goesLive()
    act(() => first.onclose())
    await user.click(await screen.findByRole("button", { name: "Reconnect" }))
    expect((await socket(2)).url).toContain("token=t1")
    expect(terminals.instances[0].disposed).toBe(true)
  })

  it("goes on with a kept session and cleans up after asking", async () => {
    const user = userEvent.setup()
    const state = serve({ ...noCode, helper: "ready" })
    await renderApp("/code")
    const row = await screen.findByRole("listitem", {
      name: "Session 0a1b2c3d",
    })
    expect(within(row).getByText(/39 GB/)).toBeInTheDocument()
    await user.click(
      within(row).getByRole("button", { name: "Free build files" })
    )
    expect(state.asked).toEqual([])
    const dialog = await screen.findByRole("alertdialog")
    await user.click(
      within(dialog).getByRole("button", { name: "Free build files" })
    )
    await waitFor(() =>
      expect(state.asked).toEqual([
        ["clean", { what: "build_files", session: "0a1b2c3d" }],
      ])
    )
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    await waitFor(() =>
      expect(within(row).getByRole("button", { name: "Go on" })).toBeEnabled()
    )
    await user.click(within(row).getByRole("button", { name: "Go on" }))
    await waitFor(() =>
      expect(state.asked[1]).toEqual([
        "start",
        { cols: 120, rows: 36, session: "0a1b2c3d" },
      ])
    )
  })

  it("drafts a prompt for a failed run, which the operator reads first", async () => {
    const user = userEvent.setup()
    const job = makeJob({ status: "failed" })
    job.runs[0] = {
      ...job.runs[0],
      status: "failed",
      error_class: "ParseError",
      error_message: "no answer for alice@example.org",
    }
    const state = serve(running)
    server.use(
      http.get(api("/jobs/:id"), () => HttpResponse.json(job)),
      http.get(api("/cases/:id/jobs"), () =>
        HttpResponse.json({ items: [job], next_cursor: null })
      )
    )
    const { router } = await renderApp(`/cases/${job.case_id}/jobs`)
    await user.click(await screen.findByRole("link", { name: "Fix this tool" }))
    const draft = await screen.findByRole("textbox", {
      name: "Prompt for Claude Code",
    })
    expect((draft as HTMLTextAreaElement).value).toContain(
      "ParseError: no answer for alice@example.org"
    )
    expect(state.asked).toEqual([])
    await user.clear(draft)
    await user.type(draft, "Fix demo_echo")
    const send = screen.getByRole("button", { name: "Put in the terminal" })
    await waitFor(() => expect(send).toBeEnabled())
    await user.click(send)
    await waitFor(() =>
      expect(state.asked).toEqual([["prompt", { text: "Fix demo_echo" }]])
    )
    await waitFor(() => expect(router.state.location.search).toEqual({}))
    expect(screen.queryByRole("textbox")).toBeNull()
  })

  it("keeps the draft when it is refused", async () => {
    const user = userEvent.setup()
    const job = makeJob()
    serve(running)
    server.use(
      http.get(api("/jobs/:id"), () => HttpResponse.json(job)),
      http.post(api("/code/prompt"), () =>
        HttpResponse.json(
          { title: "Unprocessable", status: 422, detail: "a secret is in it" },
          {
            status: 422,
            headers: { "content-type": "application/problem+json" },
          }
        )
      )
    )
    await renderApp(`/code?job=${job.id}&run=${job.runs[0].id}`)
    const send = await screen.findByRole("button", {
      name: "Put in the terminal",
    })
    await waitFor(() => expect(send).toBeEnabled())
    await user.click(send)
    expect(await screen.findByText("a secret is in it")).toBeInTheDocument()
    expect(screen.getByRole("textbox")).toBeInTheDocument()
  })
})
