import * as React from "react"

import { readPreference, subscribePreferences } from "@/lib/preferences"

/** A stored preference that follows changes, also those made in another tab. */
export function usePreference(key: string): string | null {
  return React.useSyncExternalStore(subscribePreferences, () =>
    readPreference(key)
  )
}
