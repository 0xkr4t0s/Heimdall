import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { seeDossierBlockMutation } from "@/api/gen/@tanstack/react-query.gen"
import type { DossierLiveBlock } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"

const AT_FIRST = 4

/** What is different in a block since it was put in, or since the operator last said they know. */
export function Changes({
  dossierId,
  live,
  queryKey,
  canMark,
}: {
  dossierId: string
  live: DossierLiveBlock
  /** Of the block's own answer, which then has no changes. */
  queryKey: readonly unknown[]
  canMark: boolean
}) {
  const queryClient = useQueryClient()
  const [all, setAll] = React.useState(false)
  const seen = useMutation({
    ...seeDossierBlockMutation(),
    onSuccess: (block) =>
      queryClient.setQueryData<DossierLiveBlock>(queryKey, block),
    onError: (e) => toast.error(errorMessage(e)),
  })
  const { changes, more_changes: more } = live
  if (changes.length === 0 && more === 0) return null
  const shown = all ? changes : changes.slice(0, AT_FIRST)
  const hidden = changes.length - shown.length
  return (
    <section
      aria-label="Changes"
      className="flex flex-col gap-2 rounded-lg border border-l-4 border-l-primary bg-accent/40 px-4 py-3"
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <h3 className="font-semibold">
          Changed since{" "}
          {live.placed_at ? <Time value={live.placed_at} /> : "it was put in"}
        </h3>
        <div className="flex-1" />
        {canMark ? (
          <Button
            variant="outline"
            size="sm"
            disabled={seen.isPending}
            title="Compares with what is here now from now on"
            onClick={() =>
              seen.mutate({
                path: { dossier_id: dossierId, block_id: live.id },
              })
            }
          >
            Mark as seen
          </Button>
        ) : null}
      </div>
      <dl className="flex flex-col gap-1.5">
        {shown.map((change, n) => (
          <div key={n} className="flex flex-wrap gap-x-4">
            <dt className="w-44 shrink-0 text-muted-foreground">
              <bdi>{change.label}</bdi>
            </dt>
            <dd className="min-w-0 flex-1 basis-60 break-words">
              <Difference added={change.added} removed={change.removed} />
              {change.more ? (
                <span className="block text-muted-foreground">
                  and more that is too long to list
                </span>
              ) : null}
            </dd>
          </div>
        ))}
      </dl>
      {hidden > 0 ? (
        <Button
          variant="link"
          size="sm"
          className="w-fit px-0"
          onClick={() => setAll(true)}
        >
          Show {hidden} more
        </Button>
      ) : null}
      {more > 0 && hidden === 0 ? (
        <p className="text-sm text-muted-foreground">
          and {more.toLocaleString("en")} more changes
        </p>
      ) : null}
    </section>
  )
}

function Difference({
  added,
  removed,
}: {
  added: string[]
  removed: string[]
}) {
  if (added.length === 1 && removed.length === 1)
    return (
      <span className="block">
        <bdi>{added[0]}</bdi>, before: <bdi>{removed[0]}</bdi>
      </span>
    )
  return (
    <>
      {added.length ? (
        <span className="block">
          Now also: <bdi>{added.join(", ")}</bdi>
        </span>
      ) : null}
      {removed.length ? (
        <span className="block">
          No longer: <bdi>{removed.join(", ")}</bdi>
        </span>
      ) : null}
    </>
  )
}
