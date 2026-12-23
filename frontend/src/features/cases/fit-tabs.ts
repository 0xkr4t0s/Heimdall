export type TabSizes = {
  /** The line the tabs share, in px. */
  line: number
  /** Each tab, in order. */
  tabs: number[]
  /** The More button without the name of the open tab. */
  more: number
}

/**
 * How many tabs, from the first, fit on the line. The rest go under More, whose button is wider when
 * it names the open tab (`open`, -1 for none).
 */
export function fitTabs({ line, tabs, more }: TabSizes, open: number): number {
  const total = tabs.reduce((sum, width) => sum + width, 0)
  if (total <= line) return tabs.length
  let used = total
  for (let count = tabs.length - 1; count > 0; count -= 1) {
    used -= tabs[count]
    // A tab's own width leaves room enough for its name on the button.
    if (used + more + (open >= count ? tabs[open] : 0) <= line) return count
  }
  return 0
}
