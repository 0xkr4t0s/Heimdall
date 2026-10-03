import { cn } from "@/lib/utils"

// One badge for every job, run and adapter state: docs/12-ui-design.md §6.
// Colour never carries meaning alone; the label always states the state.
export type Status =
  | "queued"
  | "running"
  | "needs_human"
  | "succeeded"
  | "partial"
  | "failed"
  | "cancelled"
  | "healthy"
  | "canary_failing"
  | "reconnecting"
  | "off"
  | "not_configured"

const STATUS: Record<Status, { label: string; className: string }> = {
  queued: { label: "Queued", className: "bg-secondary text-muted-foreground" },
  running: { label: "Running", className: "bg-accent text-accent-foreground" },
  needs_human: {
    label: "Needs you",
    className: "bg-warning-muted text-warning",
  },
  succeeded: { label: "Succeeded", className: "bg-success-muted text-success" },
  partial: { label: "Partial", className: "bg-warning-muted text-warning" },
  failed: {
    label: "Failed",
    className: "bg-destructive-muted text-destructive",
  },
  cancelled: {
    label: "Cancelled",
    className: "bg-secondary text-muted-foreground",
  },
  healthy: { label: "Healthy", className: "bg-success-muted text-success" },
  canary_failing: {
    label: "Canary failing",
    className: "bg-destructive-muted text-destructive",
  },
  reconnecting: {
    label: "Reconnecting",
    className: "bg-warning-muted text-warning",
  },
  off: { label: "Off", className: "bg-secondary text-muted-foreground" },
  not_configured: {
    label: "Not set up",
    className: "bg-secondary text-muted-foreground",
  },
}

export function StatusBadge({
  status,
  label,
  className,
}: {
  status: Status
  /** Overrides the default label, e.g. "Archived" with the `off` tone. */
  label?: string
  className?: string
}) {
  const { label: defaultLabel, className: tone } = STATUS[status]
  return (
    <span
      data-status={status}
      className={cn(
        "inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-xs font-semibold whitespace-nowrap",
        tone,
        className
      )}
    >
      <span aria-hidden="true" className="size-1.5 rounded-full bg-current" />
      {label ?? defaultLabel}
    </span>
  )
}
