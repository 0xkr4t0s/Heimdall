const DIALOG =
  "[role=dialog]:not([data-closed]), [role=alertdialog]:not([data-closed])"
const HAS_KEYS =
  "a, button, input, select, textarea, video, [contenteditable=true], [role=menu], [role=switch]"

/**
 * The key pressed for the screen as a whole, in lower case; null when it belongs to something else:
 * a control that has the focus, an open dialog, a browser shortcut, or a key held down.
 */
export function keyFor(event: KeyboardEvent): string | null {
  if (event.defaultPrevented || event.repeat || event.isComposing) return null
  if (event.ctrlKey || event.metaKey || event.altKey) return null
  if (event.target instanceof Element && event.target.closest(HAS_KEYS))
    return null
  if (document.querySelector(DIALOG)) return null
  return event.key.toLowerCase()
}
