import "@testing-library/jest-dom/vitest"
import { cleanup, configure } from "@testing-library/react"
import { afterAll, afterEach, beforeAll, vi } from "vitest"

import { setupApiClient } from "@/api/setup"
import { FakeEventSource } from "./event-source"
import { server } from "./msw"

setupApiClient()

// A whole screen can take over a second to load and draw on a busy CI runner. Only a query that
// never finds its element waits this long.
configure({ asyncUtilTimeout: 4_000 })

beforeAll(() => server.listen({ onUnhandledRequest: "error" }))
afterEach(() => {
  cleanup()
  server.resetHandlers()
  window.localStorage.clear()
  document.documentElement.className = ""
  document.cookie = "heimdall_csrf=; expires=Thu, 01 Jan 1970 00:00:00 GMT"
  FakeEventSource.instances = []
})
afterAll(() => server.close())

vi.stubGlobal("EventSource", FakeEventSource)

// jsdom has no matchMedia; the theme provider and sidebar use it.
Object.defineProperty(window, "matchMedia", {
  writable: true,
  value: vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })),
})

// jsdom has no layout APIs; input-otp probes elementFromPoint.
document.elementFromPoint = vi.fn(() => null)

// jsdom does not implement scrolling; the router's scroll restoration calls it.
window.scrollTo = vi.fn() as unknown as typeof window.scrollTo

// jsdom has no layout, so cmdk's size observer and scroll-into-view have nothing to do.
vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
)
Element.prototype.scrollIntoView = vi.fn()
