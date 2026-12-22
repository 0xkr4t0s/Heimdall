import type { EntitySetOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { EntityPicker } from "@/features/connections/entity-picker"
import { entities } from "./model"

/** Asks what a saved search with an open start should start from (GRAPH-012). */
export function StartDialog({
  saved,
  caseId,
  chosen,
  onStart,
  onClose,
}: {
  saved: EntitySetOut
  caseId?: string
  /** The rows chosen in the table. */
  chosen: string[]
  onStart: (ids: string[]) => void
  onClose: () => void
}) {
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>Start “{saved.name}”</DialogTitle>
          <DialogDescription>
            {saved.note || "This search asks each time what to start from."}
          </DialogDescription>
        </DialogHeader>
        {chosen.length ? (
          <Button
            variant="outline"
            className="w-fit"
            onClick={() => onStart(chosen)}
          >
            Start from the {entities(chosen.length)} chosen
          </Button>
        ) : null}
        <EntityPicker
          // Nothing outside the case is linked to what is in it.
          caseId={saved.case_id ?? caseId}
          onlyCase={saved.case_id !== null || caseId !== undefined}
          label="Start from"
          accepts={saved.starts_from ?? undefined}
          onPick={(id) => onStart([id])}
        />
      </DialogContent>
    </Dialog>
  )
}
