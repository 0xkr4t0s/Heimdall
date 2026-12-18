// Theme tokens for canvas renderers (docs/12-ui-design.md §7). The graph (Cytoscape) and the map
// (MapLibre) draw outside the DOM, so they read the CSS variables at runtime and re-read them when the
// theme changes. Neither parses oklch(), so colours are resolved to rgb() first.

let probe: CanvasRenderingContext2D | null | undefined

/** Paint the colour on a 1×1 canvas and read back its RGB; `fallback` when that isn't possible. */
export function resolveColor(value: string, fallback: string): string {
  if (probe === undefined) {
    try {
      probe = document
        .createElement("canvas")
        .getContext("2d", { willReadFrequently: true })
    } catch {
      probe = null
    }
  }
  if (!probe || !value) return fallback
  probe.clearRect(0, 0, 1, 1)
  probe.fillStyle = fallback
  probe.fillStyle = value
  probe.fillRect(0, 0, 1, 1)
  const [r, g, b] = probe.getImageData(0, 0, 1, 1).data
  return `rgb(${r}, ${g}, ${b})`
}

/** A theme token (e.g. "--canvas") as rgb(). */
export function token(name: string, fallback: string): string {
  const raw = getComputedStyle(document.documentElement)
    .getPropertyValue(name)
    .trim()
  return resolveColor(raw, fallback)
}

/** Call `onChange` whenever the theme class on <html> changes; returns the unsubscribe function. */
export function observeTheme(onChange: () => void): () => void {
  const observer = new MutationObserver(onChange)
  observer.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["class"],
  })
  return () => observer.disconnect()
}
