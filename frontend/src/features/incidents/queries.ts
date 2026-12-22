import type { QueryClient } from "@tanstack/react-query"

import {
  getIncidentQueryKey,
  listIncidentsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { IncidentOut } from "@/api/gen/types.gen"
import { invalidateGraph } from "@/features/entities/invalidate"

/** Shows an incident as a change left it. The change is in the list and in the graph too. */
export function keepIncident(queryClient: QueryClient, incident: IncidentOut) {
  const { case_id, entity_id: event_id } = incident
  queryClient.setQueryData(
    getIncidentQueryKey({ path: { case_id, event_id } }),
    incident
  )
  void queryClient.invalidateQueries({
    queryKey: listIncidentsQueryKey({ path: { case_id } }),
  })
  void invalidateGraph(queryClient)
}
