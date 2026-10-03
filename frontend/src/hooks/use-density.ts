import * as React from "react"

import { readPreference, writePreference } from "@/lib/preferences"

// docs/12-ui-design.md §5: each screen remembers its own density; Settings sets the default.
export type Density = "comfortable" | "console"

const DENSITIES: Density[] = ["comfortable", "console"]

function isDensity(value: string | null): value is Density {
  return value !== null && DENSITIES.includes(value as Density)
}

export function getDefaultDensity(): Density {
  const stored = readPreference("density:default")
  return isDensity(stored) ? stored : "comfortable"
}

export function setDefaultDensity(density: Density): void {
  writePreference("density:default", density)
}

export function useDensity(
  screen: string
): [Density, (density: Density) => void] {
  const [density, setDensityState] = React.useState<Density>(() => {
    const stored = readPreference(`density:${screen}`)
    return isDensity(stored) ? stored : getDefaultDensity()
  })

  const setDensity = React.useCallback(
    (next: Density) => {
      writePreference(`density:${screen}`, next)
      setDensityState(next)
    },
    [screen]
  )

  return [density, setDensity]
}
