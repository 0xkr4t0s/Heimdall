import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import {
  agentToolsOptions,
  getInvestigationOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { useToolTitles } from "@/features/adapters/tool-titles"
import { agentBusy } from "./agent"

const MAX_STEPS = 500
/** How often to look while the agent works. The runtime moves on after a job's stream has ended, so
 * the events alone would miss the step from one round to the next. */
const BUSY_REFRESH_MS = 3_000

/** An investigation with its clues, candidates and trail, and the names of the tools in it. The
 * workspace and the check screen read the same copy. */
export function useInvestigation(investigationId: string) {
  const state = useQuery({
    ...getInvestigationOptions({
      path: { investigation_id: investigationId },
      query: { max_steps: MAX_STEPS },
    }),
    refetchInterval: (query) =>
      agentBusy(query.state.data?.investigation) ? BUSY_REFRESH_MS : false,
  })
  // What the agent is offered, for the tools' names and what allowing outside tools would cover.
  const tools = useQuery(
    agentToolsOptions({ path: { investigation_id: investigationId } })
  )
  const installed = useToolTitles()
  const toolTitles = React.useMemo(
    () =>
      // The agent's own list leaves out what it isn't offered now; the trail may still name it.
      ({
        ...installed,
        ...Object.fromEntries(
          (tools.data?.tools ?? []).map((t) => [t.tool, t.title])
        ),
      }),
    [installed, tools.data]
  )
  return { state, toolTitles, offers: tools.data?.tools ?? [] }
}
