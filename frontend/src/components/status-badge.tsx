import { StateMark } from "@/components/state-mark"
import { cn } from "@/lib/utils"

// One badge for every job, run and adapter state: docs/12-ui-design.md §6.
// Colour never carries meaning alone; the label always states the state. A run that waits for the
// operator shows the "needs you" mark, the only thing drawn in amber.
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

const STATUS: Record<
  Exclude<Status, "needs_human">,
  { label: string; className: string }
> = {
  queued: { label: "Queued", className: "bg-secondary text-muted-foreground" },
  running: { label: "Running", className: "bg-accent text-accent-foreground" },
  succeeded: { label: "Succeeded", className: "bg-success-muted text-success" },
  partial: {
    label: "Partial",
    className: "bg-destructive-muted text-destructive",
  },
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
    className: "bg-secondary text-muted-foreground",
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
  if (status === "needs_human")
    return (
      <StateMark
        state="needs_you"
        label={label}
        data-status={status}
        className={cn("h-6", className)}
      />
    )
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
      <span
        aria-hidden="true"
        className={cn(
          "size-1.5 rounded-full",
          // Half of it failed: half a dot.
          status === "partial"
            ? "bg-[linear-gradient(to_right,currentColor_50%,transparent_50%)] ring-1 ring-current"
            : "bg-current"
        )}
      />
      {label ?? defaultLabel}
    </span>
  )
}
