import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { CheckIcon, ExternalLinkIcon, ImageIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  addCopyAccountMutation,
  getCopiesOptions,
  getCopiesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CopyDate, MediaCopy, MediaTimeline } from "@/api/gen/types.gen"
import { Badge } from "@/components/ui/badge"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { thumbUrl } from "@/features/search/model"
import { formatDate, formatTime, shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"

// INV-010: where the case has seen a picture or video, earliest verified date first, and who posted
// it there. Shown under the item's dates in the Timeline tab.

/** Copies shown before "Show more". */
const SHOWN = 5

const LINK = "text-accent-foreground underline-offset-4 hover:underline"

const MATCH: Record<MediaCopy["match"], string> = {
  same_file: "Downloaded there",
  exact: "Exact match",
  looks_same: "Looks the same",
}

export function Copies({
  caseId,
  item,
}: {
  caseId: string
  item: MediaTimeline
}) {
  const heading = React.useId()
  const [all, setAll] = React.useState(false)
  const found = useQuery(
    getCopiesOptions({ path: { case_id: caseId, sha256: item.sha256 } })
  )
  return (
    <section
      aria-labelledby={heading}
      className="flex flex-col gap-2 border-t px-5 py-3 md:pl-12"
    >
      <h3 id={heading} className="text-sm font-semibold">
        Where it was posted
      </h3>
      {found.isPending ? (
        <Skeleton className="h-10 w-full" />
      ) : found.isError ? (
        <p className="text-[13px] text-destructive">
          {errorMessage(found.error)}
        </p>
      ) : found.data.copies.length === 0 ? (
        <p className="text-[13px] text-muted-foreground">
          No copies known yet. A reverse image search of the{" "}
          {item.media_kind === "video" ? "video's frames" : "image"} finds pages
          that show it.
        </p>
      ) : (
        <>
          <p className="max-w-2xl text-[13px] text-muted-foreground">
            Earliest verified date first, of the copies this case has found. An
            older one may exist.
          </p>
          <ol aria-label={`Copies of ${item.name ?? shortHash(item.sha256)}`}>
            {found.data.copies.slice(0, all ? undefined : SHOWN).map((copy) => (
              <CopyRow
                key={copy.key}
                caseId={caseId}
                sha256={item.sha256}
                copy={copy}
                first={copy.key === found.data.first}
                firstAccount={copy.key === found.data.first_account}
              />
            ))}
          </ol>
          {!all && found.data.copies.length > SHOWN ? (
            <div>
              <Button variant="outline" size="sm" onClick={() => setAll(true)}>
                Show {found.data.copies.length - SHOWN} more
              </Button>
            </div>
          ) : null}
        </>
      )}
    </section>
  )
}

function CopyRow({
  caseId,
  sha256,
  copy,
  first,
  firstAccount,
}: {
  caseId: string
  sha256: string
  copy: MediaCopy
  first: boolean
  firstAccount: boolean
}) {
  const [date] = copy.dates
  const source = date ?? copy.account
  return (
    <li className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b py-2.5 text-[13px] last:border-b-0">
      <Thumb caseId={caseId} url={copy.thumb_url} />
      <div className="flex min-w-0 flex-[1_1_18rem] flex-col gap-0.5">
        <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="text-sm font-semibold">
            {date ? dateText(date) : "No date known"}
          </span>
          {first ? <Badge variant="secondary">Earliest known</Badge> : null}
          {date && !date.verified ? (
            <Badge variant="outline">Not verified</Badge>
          ) : null}
          {copy.may_be_earlier ? (
            <Badge className="bg-warning-muted text-warning">
              May be earlier
            </Badge>
          ) : null}
        </span>
        {copy.account ? (
          <span className="text-text-secondary">
            {copy.account.username} on {copy.account.service}
            {copy.account.confirmed ? "" : ", by the address of the post"}
          </span>
        ) : null}
        <a
          href={copy.url}
          target="_blank"
          rel="noreferrer noopener"
          className={cn(LINK, "flex min-w-0 items-center gap-1")}
        >
          <span className="truncate">{copy.title || copy.url}</span>
          <ExternalLinkIcon aria-hidden="true" className="size-3.5 shrink-0" />
        </a>
        <span className="flex flex-wrap gap-x-3.5 gap-y-1 text-muted-foreground">
          <span>
            {[copy.domain, MATCH[copy.match]].filter(Boolean).join(" · ")}
          </span>
          {source?.evidence_sha256 ? (
            <Link
              to="/cases/$caseId/evidence"
              params={{ caseId }}
              search={{ sha: source.evidence_sha256 }}
              className={LINK}
            >
              Evidence{" "}
              <span className="font-mono text-xs">
                {shortHash(source.evidence_sha256)}
              </span>
            </Link>
          ) : source?.evidence_deleted ? (
            <span>Its evidence was deleted</span>
          ) : null}
          {source ? (
            <Link
              to="/cases/$caseId/jobs/$jobId"
              params={{ caseId, jobId: source.job_id }}
              className={LINK}
            >
              Job
            </Link>
          ) : null}
        </span>
      </div>
      <AddAccount
        caseId={caseId}
        sha256={sha256}
        copy={copy}
        primary={firstAccount}
      />
    </li>
  )
}

function dateText(date: CopyDate): string {
  // A day without a time stands as it was given.
  const at = /^\d{4}-\d{2}-\d{2}$/.test(date.stated)
    ? formatDate(date.stated)
    : formatTime(date.until).text
  switch (date.kind) {
    case "platform":
    case "post_id":
      return `Posted ${at}`
    case "crawl":
      return `Seen there ${at}`
    case "page":
      return `The page says ${at}`
  }
}

/** The account as a `UserAccount`, linked to the media with the time and address of the post. */
function AddAccount({
  caseId,
  sha256,
  copy,
  primary,
}: {
  caseId: string
  sha256: string
  copy: MediaCopy
  primary: boolean
}) {
  const queryClient = useQueryClient()
  const add = useMutation({
    ...addCopyAccountMutation(),
    onSuccess: (out) => {
      toast.success("Added to the graph", {
        description: `${out.caption}, linked to this item`,
      })
      void queryClient.invalidateQueries({
        queryKey: getCopiesQueryKey({ path: { case_id: caseId, sha256 } }),
      })
      void queryClient.invalidateQueries({
        predicate: (q) =>
          ["getGraph", "getGraphFacets", "getEntity"].includes(
            (q.queryKey[0] as { _id?: string })._id ?? ""
          ),
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const { account } = copy
  if (!account) return null
  if (account.linked)
    return (
      <Link
        to="/cases/$caseId/graph"
        params={{ caseId }}
        className={cn(
          buttonVariants({ variant: "ghost", size: "sm" }),
          "text-text-secondary"
        )}
      >
        <CheckIcon aria-hidden="true" />
        In graph
      </Link>
    )
  return (
    <Button
      variant={primary ? "default" : "outline"}
      size="sm"
      disabled={add.isPending}
      aria-label={`Add account to graph: ${account.username}`}
      onClick={() =>
        add.mutate({
          path: { case_id: caseId, sha256 },
          body: { key: copy.key },
        })
      }
    >
      Add account to graph
    </Button>
  )
}

/** The case's copy of the thumbnail (GET /api/thumbs); never the engine's own URL (06 §5). */
function Thumb({ caseId, url }: { caseId: string; url: string | null }) {
  const [failed, setFailed] = React.useState(false)
  return (
    <span className="flex h-10 w-14 shrink-0 items-center justify-center overflow-hidden rounded bg-secondary text-muted-foreground">
      {url && !failed ? (
        <img
          src={thumbUrl(caseId, url)}
          alt=""
          loading="lazy"
          onError={() => setFailed(true)}
          className="size-full object-cover"
        />
      ) : (
        <ImageIcon aria-hidden="true" className="size-4" />
      )}
    </span>
  )
}
