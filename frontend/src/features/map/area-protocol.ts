// Map areas that are still being fetched (docs/13-geolocation.md §8.2). The API answers 202 while the
// worker fetches the block around a tile and its decoys; MapLibre would take that for an empty tile, so
// sources that work this way go through a protocol of their own, which asks again until the tile is
// there or the map no longer needs it.

export const AREA_PROTOCOL = "area"

const ASK_AGAIN_MS = 1000
/** Past this the worker isn't getting anywhere; moving the map asks anew. */
const GIVE_UP_MS = 5 * 60_000

/** What a map says about the areas it waits for. */
export type AreaStatus = { waiting: number; problem: string | null }

let status: AreaStatus = { waiting: 0, problem: null }
const listeners = new Set<() => void>()

function update(next: Partial<AreaStatus>) {
  status = { ...status, ...next }
  listeners.forEach((listener) => listener())
}

export const areaStatus = {
  get: () => status,
  subscribe: (listener: () => void) => {
    listeners.add(listener)
    return () => {
      listeners.delete(listener)
    }
  },
}

/** A 1 by 1 transparent PNG, for where a picture source has nothing. */
const EMPTY_PICTURE = Uint8Array.from(
  atob(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="
  ),
  (c) => c.charCodeAt(0)
)

function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const stop = () => {
      clearTimeout(timer)
      reject(signal.reason)
    }
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", stop)
      resolve()
    }, ms)
    if (signal.aborted) stop()
    else signal.addEventListener("abort", stop, { once: true })
  })
}

async function problemOf(res: Response): Promise<string> {
  try {
    const body = (await res.json()) as { detail?: unknown }
    if (typeof body.detail === "string") return body.detail
  } catch {
    // Not a problem document.
  }
  return `The map answered ${res.status}.`
}

/** `area://https://…/{z}/{x}/{y}`: the tile, once it is there. */
export async function loadArea(
  request: { url: string; type?: string },
  abort: AbortController
): Promise<{ data: ArrayBuffer | Uint8Array }> {
  const url = request.url.slice(`${AREA_PROTOCOL}://`.length)
  const { signal } = abort
  const giveUp = Date.now() + GIVE_UP_MS
  let waiting = false
  try {
    for (;;) {
      const res = await fetch(url, { signal })
      if (res.status === 204)
        return {
          data: request.type === "image" ? EMPTY_PICTURE : new Uint8Array(),
        }
      if (res.status === 200) {
        const data = await res.arrayBuffer()
        if (status.problem) update({ problem: null })
        return { data }
      }
      if (res.status !== 202 || Date.now() > giveUp) {
        const problem =
          res.status === 202
            ? "This area is taking too long to load."
            : await problemOf(res)
        update({ problem })
        throw new Error(problem)
      }
      if (!waiting) {
        waiting = true
        update({ waiting: status.waiting + 1 })
      }
      await pause(ASK_AGAIN_MS, signal)
    }
  } finally {
    if (waiting) update({ waiting: status.waiting - 1 })
  }
}
