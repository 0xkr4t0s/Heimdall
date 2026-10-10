import { useQueries } from "@tanstack/react-query"

import { getEvidenceOptions } from "@/api/gen/@tanstack/react-query.gen"
import { frameFromEvidence, type Frame } from "./model"

/** Query images described from their evidence records: timecode, crop source or file name. */
export function useFrames(caseId: string, shas: string[]): Frame[] {
  const evidence = useQueries({
    queries: shas.map((sha256) =>
      getEvidenceOptions({ path: { sha256 }, query: { case_id: caseId } })
    ),
  })
  return shas.map((sha256, i) => {
    const item = evidence[i]?.data
    return item ? frameFromEvidence(item) : { sha256 }
  })
}
