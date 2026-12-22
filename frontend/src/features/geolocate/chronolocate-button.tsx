import { useMutation } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { ClockIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { chronolocateInvestigationMutation } from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"

/** GEO-025: works out when the media of a confirmed location was taken, and opens the job. */
export function ChronolocateButton({
  caseId,
  investigationId,
}: {
  caseId: string
  investigationId: string
}) {
  const navigate = useNavigate()
  const start = useMutation({
    ...chronolocateInvestigationMutation(),
    onSuccess: ({ job_id }) =>
      void navigate({
        to: "/cases/$caseId/jobs/$jobId",
        params: { caseId, jobId: job_id },
      }),
    onError: (e) => toast.error(errorMessage(e)),
  })

  return (
    <Button
      size="sm"
      variant="outline"
      disabled={start.isPending}
      onClick={() =>
        start.mutate({ path: { investigation_id: investigationId } })
      }
    >
      {start.isPending ? <Spinner /> : <ClockIcon />}
      Work out when it was taken
    </Button>
  )
}
