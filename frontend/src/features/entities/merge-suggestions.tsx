import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  acceptMergeSuggestionMutation,
  listMergeSuggestionsOptions,
  rejectMergeSuggestionMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { SuggestionOut } from "@/api/gen/types.gen"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"

import { invalidateGraph } from "./invalidate"

// GRAPH-003: entities that may be one thing, for the operator to merge or keep apart.
// Strong-identifier matches merge on their own and never show here.
export function MergeSuggestions({ caseId }: { caseId: string }) {
  const suggestions = useQuery(
    listMergeSuggestionsOptions({ path: { case_id: caseId } })
  )
  const items = suggestions.data?.items ?? []
  if (!items.length) return null
  return (
    <section
      className="flex flex-col gap-2.5"
      aria-labelledby="merge-suggestions"
    >
      <h2 id="merge-suggestions" className="text-base font-semibold">
        Merge suggestions
      </h2>
      {items.map((s) => (
        <Suggestion key={s.id} caseId={caseId} suggestion={s} />
      ))}
    </section>
  )
}

function Suggestion({
  caseId,
  suggestion: s,
}: {
  caseId: string
  suggestion: SuggestionOut
}) {
  const queryClient = useQueryClient()
  const handlers = (done: string) => ({
    onSuccess: () => {
      toast.success(done)
      return invalidateGraph(queryClient)
    },
    onError: (e: unknown) => toast.error(errorMessage(e)),
  })
  const accept = useMutation({
    ...acceptMergeSuggestionMutation(),
    ...handlers("Merged"),
  })
  const reject = useMutation({
    ...rejectMergeSuggestionMutation(),
    ...handlers("Kept apart"),
  })
  const path = { case_id: caseId, suggestion_id: s.id }
  const pending = accept.isPending || reject.isPending
  return (
    <Alert
      className="border-accent-foreground/30"
      aria-label={`${s.entity_a.caption} and ${s.entity_b.caption}`}
    >
      <AlertTitle>
        {s.entity_a.caption} and {s.entity_b.caption} may be the same{" "}
        {s.entity_a.schema === s.entity_b.schema ? s.entity_a.schema : "entity"}
      </AlertTitle>
      <AlertDescription>
        {sentence(s.reason)} · score {s.score.toFixed(2)}
      </AlertDescription>
      <div className="mt-1.5 flex gap-1.5">
        <Button
          size="sm"
          disabled={pending}
          onClick={() => accept.mutate({ path })}
        >
          Merge
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={pending}
          onClick={() => reject.mutate({ path })}
        >
          Keep apart
        </Button>
      </div>
    </Alert>
  )
}

function sentence(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1)
}
