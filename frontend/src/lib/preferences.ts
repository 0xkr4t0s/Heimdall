// Per-browser UI preferences (theme, density, time display). Never store case data here.
const PREFIX = "heimdall:"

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
}
