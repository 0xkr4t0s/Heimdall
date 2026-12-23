import * as React from "react"
import { hashKey, useMutation, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { TableIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  deleteEvidenceMutation,
  getEvidenceQueryKey,
  verifyEvidenceMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Button, buttonVariants } from "@/components/ui/button"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import {
  canGeolocate,
  GeolocateButton,
} from "@/features/geolocate/geolocate-button"
import { fileKind } from "@/features/import/model"
import { ExtractButton, hasText } from "@/features/proposals/extract-button"
import { ReverseSearchButton } from "@/features/search/reverse-search-button"
import { evidenceUrl } from "@/features/search/model"

/** What can be done with an evidence item, on the Evidence tab and in the panel. */
export function EvidenceActions({ item }: { item: EvidenceOut }) {
  const verify = useMutation({
    ...verifyEvidenceMutation(),
    onSuccess: (r) =>
      r.ok
        ? toast.success("Hash matches the stored file")
        : toast.error(r.detail ?? "Hash check failed"),
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <div className="flex flex-wrap gap-2">
      <ReverseSearchButton item={item} />
      {canGeolocate(item.mime) ? (
        <GeolocateButton caseId={item.case_id} sha256={item.sha256} />
      ) : null}
      {fileKind(item) ? (
        <Link
          to="/cases/$caseId/evidence/import"
          params={{ caseId: item.case_id }}
          search={{ sha: item.sha256 }}
          className={buttonVariants({ variant: "outline", size: "sm" })}
        >
          <TableIcon />
          Import into the graph
        </Link>
      ) : null}
      {hasText(item.mime) ? (
        <ExtractButton caseId={item.case_id} evidenceSha256={item.sha256} />
      ) : null}
      {/* A report isn't evidence for one. */}
      {item.adapter === "case_export" ? null : (
        <AddToDossier
          caseId={item.case_id}
          block={{ kind: "evidence", sha256: item.sha256 }}
        />
      )}
      <Button
        variant="outline"
        size="sm"
        render={
          <a
            href={evidenceUrl(item.sha256, item.case_id)}
            download={item.original_name ?? item.sha256}
          />
        }
      >
        Download
      </Button>
      <Button
        variant="outline"
        size="sm"
        disabled={verify.isPending}
        onClick={() => verify.mutate({ path: { sha256: item.sha256 } })}
      >
        Check hash now
      </Button>
    </div>
  )
}

export function DeleteEvidence({
  item,
  onDeleted,
}: {
  item: EvidenceOut
  onDeleted: () => void
}) {
  const queryClient = useQueryClient()
  const [confirm, setConfirm] = React.useState(false)
  const remove = useMutation({
    ...deleteEvidenceMutation(),
    onSuccess: () => {
      setConfirm(false)
      toast.success("Evidence deleted. Its hash stays on record.")
      onDeleted()
      // Any screen may show the file or cite it, so all of it is out of date. The item itself isn't
      // asked for: it is on screen for a moment longer, and the answer would be that it is gone.
      const self = hashKey(
        getEvidenceQueryKey({
          path: { sha256: item.sha256 },
          query: { case_id: item.case_id },
        })
      )
      void queryClient.invalidateQueries({ refetchType: "none" })
      void queryClient.refetchQueries({
        type: "active",
        predicate: (q) => q.queryHash !== self,
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <div className="flex flex-col gap-2 border-t pt-3.5">
      <Button
        variant="destructive"
        size="sm"
        className="self-start"
        onClick={() => setConfirm(true)}
      >
        Delete file
      </Button>
      <span className="text-sm text-muted-foreground">
        Deleting removes the file but keeps a record with its hash. It is logged
        in the audit log.
      </span>
      <ConfirmDialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Delete this file?"
        description="The file is removed unless another case uses it. Its hash, metadata and your reason stay on record."
        confirmLabel="Delete file"
        reasonLabel="Reason"
        pending={remove.isPending}
        onConfirm={(reason) =>
          remove.mutate({
            path: { sha256: item.sha256 },
            query: { case_id: item.case_id, reason },
          })
        }
      />
    </div>
  )
}
