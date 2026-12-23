import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import { getCaseOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { Across } from "@/api/gen/types.gen"
import { usePaletteSelection } from "@/features/command-palette/selection"
import { Pivots } from "@/features/graph/entity-panel"
import { pivotsOptions } from "@/features/graph/use-run-pivot"
import { EntityRecipes } from "@/features/recipes/entity-recipes"
import { captionOf } from "./model"
import { Section } from "./parts"
import { PartChoice } from "./part-choice"

// A tool runs in one case, on what that case knows, so the case is chosen first.
export function Tools({
  page,
  onJobStarted,
}: {
  page: Across
  onJobStarted: (jobId: string) => void
}) {
  const [partId, setPartId] = React.useState(page.entity?.id ?? "")
  const part =
    page.entities.find((e) => e.id === partId) ??
    page.entities.find((e) => e.id === page.entity?.id)
  const caseId = part?.case.id ?? ""
  const entityId = part?.id ?? ""
  const kase = useQuery({
    ...getCaseOptions({ path: { case_id: caseId } }),
    enabled: part !== undefined,
  })
  const pivots = useQuery({
    ...pivotsOptions(entityId),
    enabled: part !== undefined,
  })
  const archived = kase.data?.status === "archived"
  usePaletteSelection({
    caseId,
    entityId,
    caption: part && kase.data && !archived ? captionOf(part) : undefined,
    onJobStarted,
  })
  if (!part) return null
  return (
    <Section title="Tools">
      <PartChoice
        label="Run in"
        parts={page.entities}
        value={part.id}
        onChange={setPartId}
      />
      {archived ? (
        <p className="text-muted-foreground">
          This case is archived. Reopen it to run tools.
        </p>
      ) : (
        <React.Fragment key={part.id}>
          <EntityRecipes
            caseId={caseId}
            entityId={entityId}
            onJobStarted={onJobStarted}
          />
          <Pivots
            caseId={caseId}
            pivots={pivots.data}
            loading={pivots.isPending || kase.isPending}
            error={
              pivots.isError
                ? errorMessage(pivots.error)
                : kase.isError
                  ? errorMessage(kase.error)
                  : null
            }
            noisyActions={kase.data?.noisy_actions ?? false}
            onJobStarted={onJobStarted}
          />
        </React.Fragment>
      )}
    </Section>
  )
}
