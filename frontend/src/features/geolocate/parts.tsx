import * as React from "react"
import {
  useMutation,
  useQueryClient,
  type UseMutationOptions,
} from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { getInvestigationQueryKey } from "@/api/gen/@tanstack/react-query.gen"
import type { InvestigationView } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { cn } from "@/lib/utils"
import { needsYou, statusText } from "./model"

// Small shared pieces of the Geolocate workspace.

export type Tone = "neutral" | "accent"

const TONES: Record<Tone, string> = {
  neutral: "bg-secondary text-muted-foreground",
  accent: "bg-accent text-accent-foreground",
}

/** A plain tag, e.g. "Web lead". The states of 12 §6 are a `StateMark`, never a pill. */
export function Pill({
  tone,
  children,
  className,
}: {
  tone: Tone
  children: React.ReactNode
  className?: string
}) {
  return (
    <span
      className={cn(
        "inline-flex h-5 shrink-0 items-center rounded-full px-2 text-xs font-semibold whitespace-nowrap",
        TONES[tone],
        className
      )}
    >
      {children}
    </span>
  )
}

/** An investigation's status: a mark once it waits for the operator or is confirmed. */
export function InvestigationMark({
  investigation: inv,
}: {
  investigation: Pick<InvestigationView, "status" | "agent">
}) {
  const text = statusText(inv)
  if (needsYou(inv)) return <StateMark state="needs_you" label={text} />
  if (inv.status === "confirmed") return <StateMark state="checked" />
  return (
    <Pill tone={inv.status === "running" ? "accent" : "neutral"}>{text}</Pill>
  )
}

/** Who said it (AI-002): the state mark alone doesn't tell a model's claim from the operator's. */
export function FromAgent({ origin }: { origin: string }) {
  return origin === "ai" ? (
    <span className="text-xs whitespace-nowrap text-muted-foreground">
      From the agent
    </span>
  ) : null
}

export function PaneHeader({
  title,
  children,
}: {
  title: string
  children?: React.ReactNode
}) {
  return (
    <div className="flex min-h-11 flex-wrap items-center gap-2 border-b bg-card px-3 py-1.5">
      <h2 className="text-sm font-semibold text-muted-foreground">{title}</h2>
      <div className="flex-1" />
      {children}
    </div>
  )
}

export const inputClass =
  "h-8 w-full rounded-md border border-input bg-transparent px-2 text-base outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/40 disabled:opacity-50"

/** A workspace mutation: on success the investigation is read again, on failure the error shows. */
export function useGeointMutation<TData, TError, TVariables>(
  investigationId: string,
  options: UseMutationOptions<TData, TError, TVariables>,
  onSuccess?: (data: TData) => void
) {
  const queryClient = useQueryClient()
  return useMutation<TData, TError, TVariables>({
    ...options,
    onSuccess: (data) => {
      void queryClient.invalidateQueries({
        queryKey: getInvestigationQueryKey({
          path: { investigation_id: investigationId },
        }),
      })
      onSuccess?.(data)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
}
