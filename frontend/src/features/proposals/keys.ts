const DIALOG =
  "[role=dialog]:not([data-closed]), [role=alertdialog]:not([data-closed])"
const TYPES =
  "input:not([type=checkbox]), select, textarea, [contenteditable=true], [role=menu]"

/**
 * The key pressed for the review as a whole, in lower case, "shift+a" with Shift; null when it is
 * typed somewhere, a dialog or the evidence panel is open, the browser means something by it, or it is
 * held down. Unlike on the other screens it also works from a button: the review's keys are letters,
 * which do nothing on one, and after a click on Edit or on a value the focus stays there.
 */
export function reviewKey(event: KeyboardEvent): string | null {
  if (event.defaultPrevented || event.repeat || event.isComposing) return null
  if (event.ctrlKey || event.metaKey || event.altKey) return null
  if (event.target instanceof Element && event.target.closest(TYPES))
    return null
  if (document.querySelector(DIALOG)) return null
  const key = event.key.toLowerCase()
  return event.shiftKey ? `shift+${key}` : key
}
