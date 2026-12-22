// Per-browser UI preferences (theme, density, time display). Never store case data here.
const PREFIX = "heimdall:"

const listeners = new Set<() => void>()

export function readPreference(key: string): string | null {
  try {
    return window.localStorage.getItem(PREFIX + key)
  } catch {
    return null
  }
}

export function writePreference(key: string, value: string): void {
  try {
    window.localStorage.setItem(PREFIX + key, value)
  } catch {
    // Storage can be unavailable (private mode, blocked site data); the UI falls back to defaults.
  }
  for (const listener of listeners) listener()
}

/** Calls `onChange` after a preference changed, in this tab or another one. */
export function subscribePreferences(onChange: () => void): () => void {
  listeners.add(onChange)
  window.addEventListener("storage", onChange)
  return () => {
    listeners.delete(onChange)
    window.removeEventListener("storage", onChange)
  }
}
