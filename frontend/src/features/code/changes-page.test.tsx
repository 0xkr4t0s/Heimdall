import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  CodeChangedFile,
  CodeChangeOut,
  CodeChecksOut,
  CodePullRequestOut,
} from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { draft, rows } from "./change"

const file = (more: Partial<CodeChangedFile>): CodeChangedFile => ({
  path: "adapters/heimdall-adapter-ti-rdap/src/lib.rs",
  kind: "modified",
  areas: [],
  executable: false,
  added: 1,
  removed: 1,
  diff: "@@ -10,2 +10,2 @@ fn read()\n same\n-old\n+new\n",
  unshown: null,
  ...more,
})

const change: CodeChangeOut = {
  session: "0a1b2c3d",
  version: "f".repeat(40),
  base: "b".repeat(40),
  head: "c".repeat(40),
  files: [
    file({}),
    file({ path: "Cargo.lock", areas: ["dependencies"], added: 7 }),
  ],
  problems: [],
  uncommitted: [],
  messages: ["Fix ti_rdap\n\nThe answer has a new field."],
  repository: "https://github.com/me/heimdall",
  target: "main",
  branch: "code/0a1b2c3d",
  branch_state: "new",
  author: "Ana <ana@example.org>",
  holds_secret: false,
}

const sent: CodePullRequestOut = {
  branch: "code/0a1b2c3d",
  commit: "d".repeat(40),
  url: "https://github.com/me/heimdall/pull/7",
  updated: false,
  problem: null,
  open_at: null,
}

/** An API with this change, whose checks and answers the test sets. */
function serve(shown: Partial<CodeChangeOut> = {}) {
  const state = {
    checks: { running: null, last: null } as CodeChecksOut,
    sent,
    asked: [] as unknown[],
  }
  server.use(
    http.post(api("/code/review"), () =>
      HttpResponse.json({ ...change, ...shown })
    ),
    http.get(api("/code/check"), () => HttpResponse.json(state.checks)),
    http.post(api("/code/check"), () => {
      state.checks = {
        running: null,
        last: {
          session: "0a1b2c3d",
          report: {
            head: change.head,
            uncommitted: false,
            steps: [
              { name: "cargo fmt", passed: true, seconds: 2, output: "" },
              {
                name: "cargo test",
                passed: false,
                seconds: 90,
                output: "boom",
              },
            ],
          },
          message: null,
          at: "2026-12-22T10:00:00Z",
        },
      }
      return HttpResponse.json(state.checks)
    }),
    http.post(api("/code/pull-request"), async ({ request }) => {
      state.asked.push(await request.json())
      return HttpResponse.json(state.sent)
    })
  )
  return state
}

describe("the review of a coding session (AI-016)", () => {
  it("shows the change, runs its checks and sends it after a yes", async () => {
    const user = userEvent.setup()
    const state = serve()
    await renderApp("/code/0a1b2c3d")
    const closer = await screen.findByRole("region", {
      name: "Look closely at these",
    })
    expect(within(closer).getByText("Dependencies")).toBeInTheDocument()
    expect(
      within(closer).getByRole("link", { name: "Cargo.lock" })
    ).toHaveAttribute("href", "#file-1")
    const diff = screen.getByRole("region", { name: change.files[0].path })
    expect(within(diff).getByRole("row", { name: "11 + new" })).toHaveClass(
      "bg-success-muted"
    )
    expect(within(diff).getByRole("row", { name: "11 − old" })).toBeVisible()

    await user.click(screen.getByRole("button", { name: "Run the checks" }))
    expect(await screen.findByText("Failed")).toBeInTheDocument()
    expect(screen.getByText("boom")).toBeInTheDocument()

    expect(screen.getByLabelText("Title")).toHaveValue("Fix ti_rdap")
    expect(screen.getByLabelText("Text")).toHaveValue(
      "The answer has a new field.\n\nChecks in the coding container:\n- `cargo fmt`: passed\n- `cargo test`: failed\n\nWritten by Claude Code in Heimdall's Code panel."
    )
    const open = screen.getByRole("button", { name: "Open a pull request" })
    expect(open).toBeDisabled()
    await user.click(screen.getByLabelText("I have read the changes"))
    await user.clear(screen.getByLabelText("Text"))
    await user.type(screen.getByLabelText("Text"), "Because")
    await user.click(open)
    const dialog = await screen.findByRole("alertdialog")
    expect(
      within(dialog).getByText(/Ana <ana@example.org>/)
    ).toBeInTheDocument()
    expect(state.asked).toEqual([])
    await user.click(
      within(dialog).getByRole("button", { name: "Open a pull request" })
    )
    expect(
      await screen.findByRole("link", { name: "See the pull request" })
    ).toHaveAttribute("href", "https://github.com/me/heimdall/pull/7")
    expect(state.asked).toEqual([
      {
        session: "0a1b2c3d",
        version: change.version,
        title: "Fix ti_rdap",
        text: "Because",
      },
    ])
  })

  it("says when the branch is there and no pull request was opened", async () => {
    const user = userEvent.setup()
    const state = serve({ branch_state: "sent" })
    state.sent = {
      ...sent,
      url: null,
      problem: "gh isn't installed",
      open_at:
        "https://github.com/me/heimdall/compare/main...code/0a1b2c3d?expand=1",
    }
    await renderApp("/code/0a1b2c3d")
    await user.click(await screen.findByLabelText("I have read the changes"))
    await user.click(
      screen.getByRole("button", { name: "Add to the pull request" })
    )
    await user.click(
      within(await screen.findByRole("alertdialog")).getByRole("button", {
        name: "Add to the pull request",
      })
    )
    expect(await screen.findByText(/gh isn't installed/)).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Open it on GitHub yourself" })
    ).toHaveAttribute("href", state.sent.open_at)
    expect(screen.getByRole("button", { name: "Try again" })).toBeEnabled()
  })

  it("doesn't offer to send what can't be sent", async () => {
    serve({
      problems: ["link is a symbolic link."],
      holds_secret: true,
      uncommitted: ["notes.txt"],
    })
    await renderApp("/code/0a1b2c3d")
    expect(
      await screen.findByText("link is a symbolic link.")
    ).toBeInTheDocument()
    expect(screen.getByText(/Heimdall's own keys/)).toBeInTheDocument()
    expect(screen.getByText("notes.txt")).toBeInTheDocument()
    expect(screen.queryByLabelText("Title")).toBeNull()
  })

  it("says when nothing is committed, and what went wrong", async () => {
    const user = userEvent.setup()
    serve({ files: [], messages: [] })
    await renderApp("/code/0a1b2c3d")
    expect(await screen.findByText(/nothing committed/)).toBeInTheDocument()
    server.use(
      http.post(api("/code/review"), () =>
        HttpResponse.json(
          { title: "Conflict", status: 409, detail: "start a new session" },
          {
            status: 409,
            headers: { "content-type": "application/problem+json" },
          }
        )
      )
    )
    await user.click(screen.getByRole("button", { name: "Look again" }))
    await waitFor(() =>
      expect(screen.getByText(/start a new session/)).toBeInTheDocument()
    )
  })

  it("writes characters that don't show as their number", async () => {
    serve({
      files: [
        file({ diff: "@@ -0,0 +1 @@\n+if a\u202e {\n", added: 1, removed: 0 }),
        file({ path: "logo.png", diff: null, unshown: "binary" }),
      ],
    })
    await renderApp("/code/0a1b2c3d")
    expect(await screen.findByText("if a\\u{202e} {")).toBeInTheDocument()
    expect(screen.getByText(/don't show on a screen/)).toBeInTheDocument()
    expect(screen.getByText(/isn't text/)).toBeInTheDocument()
  })
})

describe("a difference", () => {
  it("numbers the lines of each side", () => {
    expect(
      rows(
        "@@ -3,2 +3,2 @@\n a\n-b\n+c\n@@ -9 +9,2 @@\n d\n+e\n\\ No newline at end of file\n"
      )
    ).toEqual([
      { kind: "hunk", text: "@@ -3,2 +3,2 @@" },
      { kind: "same", was: 3, now: 3, text: "a" },
      { kind: "removed", was: 4, text: "b" },
      { kind: "added", now: 4, text: "c" },
      { kind: "hunk", text: "@@ -9 +9,2 @@" },
      { kind: "same", was: 9, now: 9, text: "d" },
      { kind: "added", now: 10, text: "e" },
      { kind: "note", text: "No newline at end of file" },
    ])
    expect(rows("")).toEqual([])
  })

  it("starts a pull request's words from the commits", () => {
    const words = draft(
      { ...change, messages: ["First", "Second\n\nmore", "Third"] },
      null
    )
    expect(words).toEqual({
      title: "First",
      text: "Also in this change:\n- Second\n- Third\n\nWritten by Claude Code in Heimdall's Code panel.",
    })
    expect(draft({ ...change, messages: [] }, null).title).toBe("")
  })
})
