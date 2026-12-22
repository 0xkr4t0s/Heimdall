import * as React from "react"
import { useNavigate } from "@tanstack/react-router"

import { usePreference } from "@/hooks/use-preference"
import { writePreference } from "@/lib/preferences"
import type { WaitingItem } from "./use-inbox"

// UI-007: a browser notification when something new waits and the operator is in another tab. Off
// until they turn it on. It says how much waits and nothing about the case: the system keeps
// notifications outside the browser, and shows them on a locked screen.

const NOTIFY = "inbox:notify"

/** Whether this browser offers notifications here: it doesn't on a plain http address. */
function supported(): boolean {
  return "Notification" in window && window.isSecureContext !== false
}

export type NotifySetting = {
  on: boolean
  /** Why it can't be turned on. */
  problem: string | null
  set: (on: boolean) => Promise<void>
}

export function useNotifySetting(): NotifySetting {
  const chosen = usePreference(NOTIFY) === "on"
  // The answer can change in the browser's own settings, so it is read again after each question.
  const [permission, setPermission] = React.useState(() =>
    supported() ? Notification.permission : null
  )
  return {
    on: chosen && permission === "granted",
    problem:
      permission === null
        ? "Your browser offers notifications only over https or on localhost."
        : permission === "denied"
          ? "Your browser blocks notifications from this address. Allow them in its site settings."
          : null,
    set: async (on) => {
      if (on && supported())
        setPermission(await Notification.requestPermission())
      writePreference(NOTIFY, on ? "on" : "off")
    },
  }
}

const keyOf = (w: WaitingItem) => `${w.id}@${w.since}`

/** Tells the operator about what is new while the tab is hidden. */
export function useWaitingNotifications(
  waiting: WaitingItem[] | undefined,
  total: number
): void {
  const navigate = useNavigate()
  const on = usePreference(NOTIFY) === "on"
  const known = React.useRef<Set<string> | null>(null)
  React.useEffect(() => {
    if (!waiting) return
    const before = known.current
    known.current = new Set(waiting.map(keyOf))
    // What waited before the app was opened isn't news.
    if (!before || !on || !document.hidden) return
    if (!supported() || Notification.permission !== "granted") return
    const added = waiting.filter((w) => !before.has(keyOf(w)))
    if (!added.length) return
    try {
      const note = new Notification("Something new waits for you", {
        body: `${total} ${total === 1 ? "thing waits" : "things wait"} in Heimdall.`,
        // Two open tabs find the same news, and show it once.
        tag: `heimdall:${added.map(keyOf).join()}`,
      })
      note.onclick = () => {
        window.focus()
        void navigate({ to: "/" })
        note.close()
      }
    } catch {
      // Some mobile browsers only let a service worker show notifications.
    }
  }, [waiting, total, on, navigate])
}
