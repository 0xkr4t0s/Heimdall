import * as React from "react"
import {
  useMutation,
  useQueryClient,
  type UseMutationOptions,
} from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { getInvestigationQueryKey } from "@/api/gen/@tanstack/react-query.gen"
import { cn } from "@/lib/utils"

// Small shared pieces of the Geolocate workspace.

export type Tone = "neutral" | "accent" | "success" | "destructive" | "ai"

const TONES: Record<Tone, string> = {
  neutral: "bg-secondary text-muted-foreground",
  accent: "bg-accent text-accent-foreground",
  success: "bg-success-muted text-success",
  destructive: "bg-destructive-muted text-destructive",
  ai: "bg-ai-muted text-ai",
}

/** A status in words, with its tone; colour never says it alone (docs/12-ui-design.md §6). */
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
        "inline-flex h-5 shrink-0 items-center rounded-full px-2 text-[11.5px] font-semibold whitespace-nowrap",
        TONES[tone],
        className
      )}
    >
      {children}
    </span>
  )
}

export const CLUE_TONE: Record<string, Tone> = {
  proposed: "ai",
  accepted: "accent",
  rejected: "neutral",
}

export const CLUE_STATUS: Record<string, string> = {
  proposed: "Proposed",
  accepted: "Accepted",
  rejected: "Rejected",
}

export const CANDIDATE_TONE: Record<string, Tone> = {
  proposed: "accent",
  confirmed: "success",
  rejected: "destructive",
  eliminated: "neutral",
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
      <h2 className="text-[13px] font-semibold tracking-wide text-muted-foreground uppercase">
        {title}
      </h2>
      <div className="flex-1" />
      {children}
    </div>
  )
}

export const inputClass =
  "h-8 w-full rounded-md border border-input bg-transparent px-2 text-sm outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/40 disabled:opacity-50"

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
