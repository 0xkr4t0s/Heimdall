import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { areaStatus, loadArea } from "./area-protocol"

const URL_ = "https://heimdall.example/api/map/streets/12/2200/1343"
const answer = vi.fn<(url: string) => Promise<Response>>()

beforeEach(() => {
  vi.useFakeTimers()
  answer.mockReset()
  vi.stubGlobal("fetch", answer)
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("map areas that are on their way (GEO-003)", () => {
  it("asks again until the tile is there, and says that it waits", async () => {
    answer
      .mockResolvedValueOnce(new Response(null, { status: 202 }))
      .mockResolvedValueOnce(new Response(null, { status: 202 }))
      .mockResolvedValueOnce(new Response("tile"))
    const tile = loadArea({ url: `area://${URL_}` }, new AbortController())
    await vi.advanceTimersByTimeAsync(500)
    expect(areaStatus.get().waiting).toBe(1)
    await vi.advanceTimersByTimeAsync(2000)
    expect(new TextDecoder().decode((await tile).data)).toBe("tile")
    expect(answer.mock.calls.map(([url]) => url)).toEqual([URL_, URL_, URL_])
    expect(areaStatus.get()).toEqual({ waiting: 0, problem: null })
  })

  it("stops asking when the map no longer needs the tile", async () => {
    answer.mockResolvedValue(new Response(null, { status: 202 }))
    const abort = new AbortController()
    const tile = loadArea({ url: `area://${URL_}` }, abort)
    const stopped = expect(tile).rejects.toThrow()
    await vi.advanceTimersByTimeAsync(500)
    abort.abort()
    await stopped
    await vi.advanceTimersByTimeAsync(5000)
    expect(answer).toHaveBeenCalledTimes(1)
    expect(areaStatus.get().waiting).toBe(0)
  })

  it("keeps the reason an area can't be loaded until one loads", async () => {
    answer.mockResolvedValueOnce(
      Response.json({ detail: "route vpn is down" }, { status: 503 })
    )
    const go = () => loadArea({ url: `area://${URL_}` }, new AbortController())
    await expect(go()).rejects.toThrow("route vpn is down")
    expect(areaStatus.get().problem).toBe("route vpn is down")
    answer.mockResolvedValueOnce(new Response("tile"))
    await go()
    expect(areaStatus.get().problem).toBeNull()
  })

  it("draws nothing where a picture source has nothing", async () => {
    answer.mockImplementation(async () => new Response(null, { status: 204 }))
    const get = (type?: string) =>
      loadArea({ url: `area://${URL_}`, type }, new AbortController())
    expect((await get()).data.byteLength).toBe(0)
    const png = new Uint8Array((await get("image")).data)
    expect([...png.slice(1, 4)].map((c) => String.fromCharCode(c))).toEqual([
      "P",
      "N",
      "G",
    ])
  })
})
