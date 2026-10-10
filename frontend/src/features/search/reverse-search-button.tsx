import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { SearchIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut } from "@/api/gen/types.gen"
import { Button, buttonVariants } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { KEYFRAMES } from "./model"

/** MV-001/006 from an evidence item: an image opens a search with it; a video gets its keyframes. */
export function ReverseSearchButton({ item }: { item: EvidenceOut }) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const caseId = item.case_id
  const keyframes = useMutation({
    ...createJobMutation(),
    onSuccess: ({ job_id }) => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      void navigate({
        to: "/cases/$caseId/jobs/$jobId",
        params: { caseId, jobId: job_id },
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  if (item.mime.startsWith("image/")) {
    return (
      <Link
        to="/cases/$caseId/reverse-search"
        params={{ caseId }}
        search={{ images: [item.sha256] }}
        className={buttonVariants({ variant: "outline", size: "sm" })}
      >
        <SearchIcon />
        Reverse search
      </Link>
    )
  }
  if (item.mime.startsWith("video/")) {
    return (
      <Button
        variant="outline"
        size="sm"
        disabled={keyframes.isPending}
        onClick={() =>
          keyframes.mutate({
            path: { case_id: caseId },
            body: {
              adapters: [KEYFRAMES],
              input: { video_sha256: item.sha256 },
              recipe: "reverse_video_search",
            },
          })
        }
      >
        {keyframes.isPending ? <Spinner /> : <SearchIcon />}
        Pick frames to search
      </Button>
    )
  }
  return null
}
