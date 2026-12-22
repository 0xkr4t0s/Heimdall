import * as React from "react"
import { useMutation } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import { importGraphMutation } from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut, ImportOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { SourceField } from "./field"
import { Imported, useImported } from "./result"

// GRAPH-008: a file of FollowTheMoney entities says itself what is what, so there is nothing to map.
export function StreamImport({
  kase,
  sha256,
}: {
  kase: CaseOut
  sha256: string
}) {
  const [source, setSource] = React.useState("")
  const [done, setDone] = React.useState<ImportOut>()
  const imported = useImported(kase.id)
  const load = useMutation({
    ...importGraphMutation(),
    onSuccess: (result) => {
      setDone(result)
      imported()
    },
  })
  if (done) return <Imported done={done} onUndone={setDone} />
  const archived = kase.status === "archived"
  return (
    <section
      aria-label="Entity stream"
      className="flex max-w-3xl flex-col gap-4 rounded-xl border bg-card px-5 py-4"
    >
      <p>
        This file is read as FollowTheMoney entities, one on each line, as
        OpenSanctions, Aleph and Heimdall itself write them. They keep their
        types, properties and links.
      </p>
      <SourceField value={source} onChange={setSource} />
      <div className="flex flex-wrap items-center gap-3">
        <Button
          disabled={archived || load.isPending}
          onClick={() =>
            load.mutate({
              path: { case_id: kase.id },
              body: { evidence_sha256: sha256, source: source.trim() || null },
            })
          }
        >
          {load.isPending ? <Spinner /> : null}
          {load.isPending ? "Importing…" : "Import"}
        </Button>
        <p className="text-sm text-muted-foreground">
          {archived
            ? "This case is archived, so nothing can be added to it."
            : "An import can be undone in one step."}
        </p>
      </div>
      {load.isError ? (
        <p role="alert" className="text-destructive">
          {errorMessage(load.error)}
        </p>
      ) : null}
    </section>
  )
}
