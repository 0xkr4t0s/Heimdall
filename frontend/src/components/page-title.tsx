import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { useMatches, useParams } from "@tanstack/react-router"

import { getCaseOptions } from "@/api/gen/@tanstack/react-query.gen"

declare module "@tanstack/react-router" {
  interface StaticDataRouteOption {
    /** The page's name in the browser's tab. Every page has one (UI-007). */
    title?: string
  }
}

/**
 * Names the open page in the browser's tab: "(4) Evidence · Grain terminal fire · Heimdall", with
 * how many things wait first, because a tab shows little more than the start.
 */
export function PageTitle({ waiting = 0 }: { waiting?: number }) {
  const page = useMatches({
    select: (matches) => matches.at(-1)?.staticData.title,
  })
  const { caseId } = useParams({ strict: false })
  const kase = useQuery({
    ...getCaseOptions({ path: { case_id: caseId ?? "" } }),
    enabled: caseId !== undefined,
  })
  const name = [page, caseId ? kase.data?.title : undefined, "Heimdall"]
    .filter(Boolean)
    .join(" · ")
  const title = waiting > 0 ? `(${waiting}) ${name}` : name
  React.useEffect(() => {
    document.title = title
  }, [title])
  return null
}
