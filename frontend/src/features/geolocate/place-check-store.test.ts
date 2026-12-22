import { QueryClient } from "@tanstack/react-query"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { CheckMarkIn } from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import type { PlaceCheck, Verdict } from "./check"
import { placeCheckStore } from "./place-check-store"

const set =
  (clue: string, verdict: Verdict) =>
  (p: PlaceCheck): PlaceCheck => ({
    ...p,
    marks: { ...p.marks, [clue]: { verdict, against: null } },
  })

/** A server that answers each save only when it is told to. */
function slowServer() {
  const got: string[] = []
  const waiting: (() => void)[] = []
  server.use(
    http.put(
      api("/geoint/candidates/:id/marks/:clue"),
      async ({ request, params }) => {
        const body = (await request.json()) as CheckMarkIn
        got.push(`${String(params.clue)} ${String(body.verdict)}`)
        await new Promise<void>((done) => waiting.push(done))
        return HttpResponse.json({})
      }
    )
  )
  const answer = async () => {
    await vi.waitFor(() => expect(waiting).not.toHaveLength(0))
    waiting.shift()!()
  }
  return { got, answer }
}

describe("saving a check (UI-008)", () => {
  it("saves one clue after the other, each as it stands when its turn comes", async () => {
    const { got, answer } = slowServer()
    const store = placeCheckStore(new QueryClient(), "K1")
    store.change(set("A", "same"), "A")
    store.change(set("B", "same"), "B")
    store.change(set("B", "different"), "B")
    // Changed while it is on its way: what arrives last is what was marked last.
    await vi.waitFor(() => expect(got).toEqual(["A same"]))
    store.change(set("A", "cant_tell"), "A")
    expect(store.get().unsaved).toBe(2)
    await answer()
    await answer()
    await answer()
    await vi.waitFor(() => expect(store.get().unsaved).toBe(0))
    expect(got).toHaveLength(3)
    expect(got.filter((x) => x.startsWith("A"))).toEqual([
      "A same",
      "A cant_tell",
    ])
    expect(got).toContain("B different")
  })

  it("doesn't let an older answer undo a mark made meanwhile", async () => {
    const { answer } = slowServer()
    let reply = () => {}
    let asked = false
    server.use(
      http.get(api("/geoint/candidates/:id/marks"), async () => {
        asked = true
        await new Promise<void>((done) => (reply = done))
        return HttpResponse.json({ items: [] })
      })
    )
    const store = placeCheckStore(new QueryClient(), "K1")
    const loading = store.load()
    await vi.waitFor(() => expect(asked).toBe(true))
    store.change(set("A", "same"), "A")
    await answer()
    await vi.waitFor(() => expect(store.get().unsaved).toBe(0))
    reply()
    await loading
    expect(store.get().loaded).toBe(true)
    expect(store.get().place.marks).toHaveProperty("A")
  })

  it("is one per place, and gone once the session's data is", () => {
    const client = new QueryClient()
    const store = placeCheckStore(client, "K1")
    store.change((p) => ({ ...p, note: "typed" }))
    expect(placeCheckStore(client, "K1").get().place.note).toBe("typed")
    expect(placeCheckStore(client, "K2").get().place.note).toBe("")
    client.clear()
    expect(placeCheckStore(client, "K1").get().place.note).toBe("")
  })
})
