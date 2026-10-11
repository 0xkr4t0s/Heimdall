import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { SparklesIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  extractEntitiesMutation,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"

/** Evidence text the extractor reads: plain text, transcripts and page captures (AI-001). */
export function hasText(mime: string) {
  return mime.startsWith("text/") || mime === "application/xhtml+xml"
}

/** AI-001: start an extraction job on a text evidence item or a note, then open the job. */
export function ExtractButton({
  caseId,
  evidenceSha256,
  noteId,
  variant = "outline",
}: {
  caseId: string
  evidenceSha256?: string
  noteId?: string
  variant?: "outline" | "ghost"
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const extract = useMutation({
    ...extractEntitiesMutation(),
    onSuccess: ({ job_id }) => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      toast.success("Extracting entities. Review them under Proposals.")
      void navigate({
        to: "/cases/$caseId/jobs/$jobId",
        params: { caseId, jobId: job_id },
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <Button
      variant={variant}
      size="sm"
      disabled={extract.isPending}
      onClick={() =>
        extract.mutate({
          path: { case_id: caseId },
          body: noteId
            ? { note_id: noteId }
            : { evidence_sha256: evidenceSha256 },
        })
      }
    >
      {extract.isPending ? <Spinner /> : <SparklesIcon />}
      Extract entities
    </Button>
  )
}
