import { fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { EvidenceOut, SearchHit } from "@/api/gen/types.gen"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { scrollKeyOf } from "./open-evidence"

const CASE = makeCase().id
const OTHER = "01K6CASE000000000000000002"
const sha = (letter: string) => letter.repeat(64)

const CRANE = makeEvidence({
  sha256: sha("a"),
  original_name: "crane.png",
  derived_from_sha256: sha("c"),
})
const QUAY = makeEvidence({
  sha256: sha("b"),
  case_id: OTHER,
  original_name: "quay.txt",
  mime: "text/plain",
})
const WHOLE = makeEvidence({ sha256: sha("c"), original_name: "whole.png" })

const hit = (item: EvidenceOut): SearchHit => ({
  kind: "evidence",
  id: item.sha256,
  case_id: item.case_id,
  case_title: "A case",
  title: `Hit ${item.original_name}`,
  snippet: [{ text: "terminal", match: true }],
  rank: 0.5,
  ts: "2026-10-03T08:30:00Z",
  mime: item.mime,
})

/** The search page, which belongs to no case, with two files. Answers for what was read, in order. */
async function openSearch(before?: string) {
  const read: string[] = []
  const items = [CRANE, QUAY, WHOLE]
  server.use(
    http.get(api("/search"), () =>
      HttpResponse.json({ items: [CRANE, QUAY].map(hit), next_cursor: null })
    ),
    http.get(api("/cases/:id"), ({ params }) =>
      HttpResponse.json(
        makeCase({
          id: String(params.id),
          title: params.id === OTHER ? "Harbour video" : "Grain terminal fire",
        })
      )
    ),
    http.get(api("/evidence/:sha"), ({ params, request }) => {
      const caseId = new URL(request.url).searchParams.get("case_id")
      read.push(`${String(params.sha)[0]} in ${caseId}`)
      const item = items.find(
        (i) => i.sha256 === params.sha && i.case_id === caseId
      )
      return item
        ? HttpResponse.json(item)
        : HttpResponse.json(
            { title: "Not Found", status: 404, detail: "evidence not found" },
            { status: 404 }
          )
    })
  )
  const app = await renderApp(before ?? "/search?q=terminal")
  if (before) await app.router.navigate({ to: "/search", search: { q: "x" } })
  const link = await screen.findByRole("link", { name: "Hit crane.png" })
  return { ...app, user: userEvent.setup(), link, read }
}
const panel = () => screen.findByRole("dialog", { name: "Evidence" })
const gone = () =>
  waitFor(() =>
    expect(screen.queryByRole("dialog", { name: "Evidence" })).toBeNull()
  )

describe("evidence in a panel (UI-010, EVD-002)", () => {
  it("opens over the page it was opened from and Esc returns there", async () => {
    const { user, link, router, read } = await openSearch()
    const address = router.state.location.href
    await user.click(link)

    const open = await panel()
    expect(await within(open).findByText(CRANE.sha256)).toBeInTheDocument()
    expect(within(open).getByText("2.0 KB, image/png")).toBeInTheDocument()
    expect(read).toEqual([`a in ${CASE}`])
    // The page is still there, under the same address, and the focus is in the panel.
    expect(link).toBeInTheDocument()
    expect(router.state.location.href).toBe(address)
    expect(open).toHaveFocus()
    expect(
      within(open).getByRole("link", { name: "Open in the Evidence tab" })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence?sha=${CRANE.sha256}`)

    await user.keyboard("{Escape}")
    await gone()
    expect(link).toHaveFocus()
    expect(router.state.location.href).toBe(address)
  })

  it("closes with Back, and opens again with Forward", async () => {
    const { user, link, router } = await openSearch()
    await user.click(link)
    await panel()
    router.history.back()
    await gone()
    expect(link).toBeInTheDocument()
    router.history.forward()
    expect(await panel()).toBeInTheDocument()
  })

  it("leaves a click with Ctrl, ⌘ or Shift to the browser", async () => {
    const { link } = await openSearch()
    // Whether the page took the click; jsdom itself doesn't go anywhere.
    const taken = vi.fn()
    const stop = (e: MouseEvent) => {
      taken(e.defaultPrevented)
      e.preventDefault()
    }
    window.addEventListener("click", stop)
    for (const key of ["ctrlKey", "metaKey", "shiftKey"])
      fireEvent.click(link, { [key]: true })
    window.removeEventListener("click", stop)
    expect(taken.mock.calls).toEqual([[false], [false], [false]])
    expect(screen.queryByRole("dialog")).toBeNull()
    expect(link).toHaveAttribute(
      "href",
      `/cases/${CASE}/evidence?sha=${CRANE.sha256}`
    )
  })

  it("goes to another item from within the panel, and Close skips them all", async () => {
    const { user, link, router } = await openSearch()
    await user.click(link)
    await user.click(
      await within(await panel()).findByRole("link", { name: /^cccccccc/ })
    )
    await within(await panel()).findByText("whole.png")
    // Back returns to the item before.
    router.history.back()
    await within(await panel()).findByText("crane.png")
    await user.click(
      within(await panel()).getByRole("link", { name: /^cccccccc/ })
    )
    await within(await panel()).findByText("whole.png")
    await user.click(
      within(await panel()).getByRole("button", { name: "Close" })
    )
    await gone()
    expect(link).toHaveFocus()
    expect(router.state.location.pathname).toBe("/search")
  })

  it("swaps the item for another link on the page, one step back from closed", async () => {
    const { user, link, router } = await openSearch()
    await user.click(link)
    await within(await panel()).findByText("crane.png")
    const other = screen.getByRole("link", { name: "Hit quay.txt" })
    await user.click(other)
    await within(await panel()).findByText("quay.txt")
    router.history.back()
    await gone()
    expect(router.state.location.pathname).toBe("/search")
    expect(other).toHaveFocus()
  })

  it("leaves the page alone when Esc is pressed twice", async () => {
    const { user, link, router } = await openSearch("/cases")
    await user.click(link)
    await panel()
    fireEvent.keyDown(document.body, { key: "Escape" })
    fireEvent.keyDown(document.body, { key: "Escape" })
    await gone()
    expect(router.state.location.pathname).toBe("/search")
  })

  it("names the case where the screen doesn't", async () => {
    const { user, router } = await openSearch()
    await user.click(screen.getByRole("link", { name: "Hit quay.txt" }))
    expect(
      await within(await panel()).findByRole("link", { name: "Harbour video" })
    ).toHaveAttribute("href", `/cases/${OTHER}`)
    router.history.back()
    await gone()

    // The same file from a page of that case, and from a page of another one.
    const evidence = {
      caseId: OTHER,
      sha256: QUAY.sha256,
      depth: 1,
      scrollKey: "k",
    }
    const goTo = (caseId: string) =>
      router.navigate({
        to: "/cases/$caseId/notes",
        params: { caseId },
        state: { evidence },
      })
    await goTo(OTHER)
    await within(await panel()).findByText("quay.txt")
    expect(
      within(await panel()).queryByRole("link", { name: "Harbour video" })
    ).toBeNull()
    await goTo(CASE)
    expect(await screen.findByText(/in another case,/)).toBeInTheDocument()
  })

  it("closes when the page goes somewhere else", async () => {
    const { user, link, router } = await openSearch()
    await user.click(link)
    await panel()
    await user.click(screen.getByRole("link", { name: "Monitors" }))
    await gone()
    expect(router.state.location.pathname).toBe("/monitors")
  })

  it("gives Esc to an open dialog first, and closes once the file is deleted", async () => {
    const { user, link, read } = await openSearch()
    let searches = 0
    server.use(
      http.get(api("/search"), () => {
        searches += 1
        return HttpResponse.json({ items: [hit(QUAY)], next_cursor: null })
      }),
      http.delete(
        api("/evidence/:sha"),
        () => new HttpResponse(null, { status: 204 })
      )
    )
    await user.click(link)
    const remove = await within(await panel()).findByRole("button", {
      name: "Delete file",
    })
    await user.click(remove)
    await screen.findByRole("alertdialog")
    await user.keyboard("{Escape}")
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    expect(await panel()).toBeInTheDocument()

    await user.click(remove)
    const dialog = await screen.findByRole("alertdialog")
    await user.type(within(dialog).getByLabelText("Reason"), "wrong upload")
    await user.click(
      within(dialog).getByRole("button", { name: "Delete file" })
    )
    await gone()
    // The page is read again, without the file; the file itself isn't asked for.
    await waitFor(() => expect(link).not.toBeInTheDocument())
    expect(searches).toBe(1)
    expect(read).toEqual([`a in ${CASE}`])
  })

  it("says when the file isn't in the case any more", async () => {
    const { user, link } = await openSearch()
    server.use(
      http.get(api("/evidence/:sha"), () =>
        HttpResponse.json(
          { title: "Not Found", status: 404, detail: "evidence not found" },
          { status: 404 }
        )
      )
    )
    await user.click(link)
    const open = await panel()
    expect(
      await within(open).findByText("This file isn't in the case")
    ).toBeInTheDocument()
    expect(within(open).getByText(CRANE.sha256)).toBeInTheDocument()
    expect(
      within(open).queryByRole("button", { name: "Delete file" })
    ).toBeNull()
  })

  it("keeps an error in the item to the panel, and reads it afresh (UI-009)", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {})
    vi.spyOn(console, "warn").mockImplementation(() => {})
    const { user, link } = await openSearch()
    let broken = true
    server.use(
      http.get(api("/evidence/:sha"), () =>
        // A date that can't be read makes the item throw while it draws.
        HttpResponse.json(
          broken ? { ...CRANE, captured_at: "not a date" } : CRANE
        )
      )
    )
    await user.click(link)
    const open = await panel()
    expect(await within(open).findByRole("alert")).toHaveTextContent(
      "This item couldn't be shown"
    )
    expect(link).toBeInTheDocument()
    broken = false
    await user.click(within(open).getByRole("button", { name: "Try again" }))
    expect(await within(open).findByText("crane.png")).toBeInTheDocument()
  })

  it("keeps one scroll position for the page with and without the panel", async () => {
    const { user, link, router } = await openSearch()
    const key = scrollKeyOf(router.state.location)
    await user.click(link)
    await panel()
    expect(scrollKeyOf(router.state.location)).toBe(key)
  })
})
