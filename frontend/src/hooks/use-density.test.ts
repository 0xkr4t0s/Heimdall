import { act, renderHook } from "@testing-library/react"
import { describe, expect, it } from "vitest"

import { setDefaultDensity, useDensity } from "./use-density"

describe("useDensity", () => {
  it("starts comfortable", () => {
    const { result } = renderHook(() => useDensity("jobs"))
    expect(result.current[0]).toBe("comfortable")
  })

  it("uses the default from Settings for screens with no choice yet", () => {
    setDefaultDensity("console")
    const { result } = renderHook(() => useDensity("evidence"))
    expect(result.current[0]).toBe("console")
  })

  it("remembers each screen's choice separately", () => {
    const jobs = renderHook(() => useDensity("jobs"))
    act(() => jobs.result.current[1]("console"))
    expect(renderHook(() => useDensity("jobs")).result.current[0]).toBe(
      "console"
    )
    expect(renderHook(() => useDensity("evidence")).result.current[0]).toBe(
      "comfortable"
    )
  })
})
