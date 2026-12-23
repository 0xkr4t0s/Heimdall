import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import {
  CatchBoundary,
  Link,
  useParams,
  type ErrorComponentProps,
} from "@tanstack/react-router"
import { XIcon } from "lucide-react"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  getEvidenceOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { EvidenceDetail } from "./evidence-detail"
import {
  useCloseEvidence,
  useOpenedEvidence,
  type OpenEvidence,
} from "./open-evidence"

/** What Esc closes before the panel: whatever floats above it or was opened from the page. */
const ABOVE = [
  "dialog-content",
  "alert-dialog-content",
  "sheet-content",
  "select-content",
  "dropdown-menu-content",
]
  .map((slot) => `[data-slot=${slot}][data-open]`)
  .join(", ")

/** The evidence item a link opened, over the right side of any screen (UI-010). */
export function EvidencePanel() {
  const open = useOpenedEvidence()
  return open ? <Panel open={open} /> : null
}

// Not modal: the page underneath can still be read, scrolled and clicked, and another link there
// swaps the item. As a dialog it still keeps the keys of the screen (and ⌘K) from acting on a page
// the operator isn't looking at.
function Panel({ open }: { open: OpenEvidence }) {
  const { caseId, sha256 } = open
  const close = useCloseEvidence()
  const panel = React.useRef<HTMLElement>(null)
  const openedFrom = React.useRef<HTMLElement>(null)
  const title = React.useId()

  // The focus comes in with each item and returns to the last link on the page that opened one.
  React.useEffect(() => {
    const at = document.activeElement
    if (
      at instanceof HTMLElement &&
      at !== document.body &&
      !panel.current?.contains(at)
    )
      openedFrom.current = at
    panel.current?.focus({ preventScroll: true })
  }, [caseId, sha256])
  React.useEffect(
    () => () => {
      const at = document.activeElement
      if (
        !at ||
        at === document.body ||
        at.closest("[data-slot=evidence-panel]")
      )
        openedFrom.current?.focus({ preventScroll: true })
    },
    []
  )

  const onKeyDown = React.useEffectEvent((e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || e.isComposing) return
    if (document.querySelector(ABOVE)) return
    // A field on the page has its own use for Esc.
    const at = e.target instanceof Element ? e.target : null
    if (
      at?.closest("input, textarea, select, [contenteditable=true]") &&
      !panel.current?.contains(at)
    )
      return
    // The page's own Esc must not act as well.
    e.preventDefault()
    e.stopPropagation()
    if (!e.repeat) close()
  })
  React.useEffect(() => {
    // Before an open dialog hears the key: once it has, it no longer counts as open.
    const listener = (e: KeyboardEvent) => onKeyDown(e)
    window.addEventListener("keydown", listener, true)
    return () => window.removeEventListener("keydown", listener, true)
  }, [])

  return (
    <section
      ref={panel}
      role="dialog"
      aria-labelledby={title}
      tabIndex={-1}
      data-slot="evidence-panel"
      className="fixed inset-y-0 right-0 z-40 flex w-full animate-in flex-col border-l bg-card shadow-xl duration-150 fade-in-0 outline-none slide-in-from-right-8 motion-reduce:animate-none sm:w-[27rem]"
    >
      <header className="flex items-center gap-3 border-b py-2.5 pr-3 pl-6">
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
          <h1 id={title} className="text-base font-semibold">
            Evidence
          </h1>
          <OfCase caseId={caseId} />
        </div>
        <Link
          to="/cases/$caseId/evidence"
          params={{ caseId }}
          search={{ sha: sha256 }}
          className="shrink-0 text-sm text-accent-foreground hover:underline"
        >
          Open in the Evidence tab
        </Link>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Close"
          aria-keyshortcuts="Escape"
          onClick={close}
        >
          <XIcon />
        </Button>
      </header>
      <div
        key={`${caseId}/${sha256}`}
        // Each item keeps its own place when Back returns to it.
        data-scroll-restoration-id={`evidence-${sha256}`}
        className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-6 py-5"
      >
        {/* The panel stands beside every screen, so what breaks in it must stay in it (UI-009). */}
        <CatchBoundary getResetKey={() => sha256} errorComponent={ItemError}>
          <EvidenceItem caseId={caseId} sha256={sha256} onDeleted={close} />
        </CatchBoundary>
      </div>
    </section>
  )
}

/** Names the item's case where the screen doesn't: outside a case, or in another one. */
function OfCase({ caseId }: { caseId: string }) {
  const here = useParams({ strict: false }).caseId
  const elsewhere = here !== caseId
  const kase = useQuery({
    ...getCaseOptions({ path: { case_id: caseId } }),
    enabled: elsewhere,
  })
  if (!elsewhere || !kase.data) return null
  return (
    <span className="min-w-0 text-sm text-text-secondary">
      {here === undefined ? "in " : "in another case, "}
      <Link
        to="/cases/$caseId"
        params={{ caseId }}
        className="break-words text-accent-foreground hover:underline"
      >
        {kase.data.title}
      </Link>
    </span>
  )
}

/** An item read by its hash, for where no list has it at hand. */
export function EvidenceItem({
  caseId,
  sha256,
  onDeleted,
}: {
  caseId: string
  sha256: string
  onDeleted: () => void
}) {
  const item = useQuery(
    getEvidenceOptions({ path: { sha256 }, query: { case_id: caseId } })
  )
  // Before what was read earlier: the file can be deleted since.
  if (item.error instanceof ApiError && item.error.status === 404)
    return (
      <div className="flex flex-col gap-2">
        <h2 className="text-lg font-semibold">
          This file isn&apos;t in the case
        </h2>
        <p className="text-text-secondary">
          It was deleted, or it never was in this case. If it was deleted, its
          hash and the reason are in the audit log.
        </p>
        <p className="font-mono text-xs break-all text-muted-foreground">
          {sha256}
        </p>
      </div>
    )
  if (item.data)
    return <EvidenceDetail item={item.data} onDeleted={onDeleted} />
  if (item.isError)
    return (
      <Failed error={item.error} onRetry={() => void item.refetch()}>
        The file&apos;s details couldn&apos;t be read
      </Failed>
    )
  return (
    <div role="status" aria-label="Loading" className="flex flex-col gap-3.5">
      <Skeleton className="h-6 w-2/3" />
      <Skeleton className="h-48 w-full" />
      <Skeleton className="h-32 w-full" />
    </div>
  )
}

/** Stands in for an item that failed to draw. */
function ItemError({ error, reset }: ErrorComponentProps) {
  const queryClient = useQueryClient()
  return (
    <Failed
      error={error}
      onRetry={() => {
        // What was read may be what broke it, so it is read afresh.
        queryClient.removeQueries({ type: "inactive" })
        reset()
      }}
    >
      This item couldn&apos;t be shown
    </Failed>
  )
}

function Failed({
  error,
  onRetry,
  children,
}: {
  error: unknown
  onRetry: () => void
  children: React.ReactNode
}) {
  return (
    <div role="alert" className="flex flex-col items-start gap-3">
      <h2 className="text-lg font-semibold">{children}</h2>
      <p className="break-words text-destructive">{errorMessage(error)}</p>
      <Button variant="outline" size="sm" onClick={onRetry}>
        Try again
      </Button>
    </div>
  )
}
