import * as React from "react"

import { cn } from "@/lib/utils"

// One mark per state, the same on every screen (UI-009, docs/12-ui-design.md §6). The shape and the
// words say it; colour only repeats it. The map draws the same shapes (features/map/marks.ts).
export type MarkState = "needs_you" | "not_checked" | "checked" | "ruled_out"

export const MARK_LABEL: Record<MarkState, string> = {
  needs_you: "Needs you",
  not_checked: "Not checked",
  checked: "Checked by you",
  ruled_out: "Ruled out",
}

const COLOR: Record<MarkState, string> = {
  needs_you: "text-warning",
  not_checked: "text-ai",
  checked: "text-success",
  ruled_out: "text-muted-foreground",
}

/** Ruled out has no shape of its own beside text: the line through the words is the mark. */
const SHAPE: Record<Exclude<MarkState, "ruled_out">, string> = {
  needs_you: "bg-current",
  not_checked: "border-[1.5px] border-dashed border-current",
  checked: "border-[3px] border-current",
}

/** The mark without its words, for a legend or a heading that already says the state. */
export function MarkShape({
  state,
  className,
}: {
  state: Exclude<MarkState, "ruled_out">
  className?: string
}) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "size-2.5 shrink-0 rounded-full",
        COLOR[state],
        SHAPE[state],
        className
      )}
    />
  )
}

export function StateMark({
  state,
  label,
  className,
  ...props
}: {
  state: MarkState
  /** More exact words for the same state, e.g. "Out of budget" for what needs you. */
  label?: string
} & Omit<React.ComponentProps<"span">, "children">) {
  return (
    <span
      data-mark={state}
      className={cn(
        "inline-flex shrink-0 items-center gap-1.5 text-xs font-semibold whitespace-nowrap",
        COLOR[state],
        state === "ruled_out" && "line-through",
        className
      )}
      {...props}
    >
      {state === "ruled_out" ? null : <MarkShape state={state} />}
      {label ?? MARK_LABEL[state]}
    </span>
  )
}

/** AI-002: what a model wrote, not checked, with the model and prompt version next to it. */
export function AiMark({
  model,
  prompt,
}: {
  model?: string | null
  prompt?: string | null
}) {
  return (
    <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-0.5 text-sm">
      <StateMark state="not_checked" />
      <span className="text-muted-foreground">Written by AI</span>
      {model ? (
        <span className="font-mono text-xs text-muted-foreground">
          {model}
          {prompt ? ` · ${prompt}` : ""}
        </span>
      ) : null}
    </span>
  )
}
