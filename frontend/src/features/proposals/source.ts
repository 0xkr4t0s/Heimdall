import { useQuery } from "@tanstack/react-query"

import { getEvidenceOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut } from "@/api/gen/types.gen"
import { shortHash } from "@/lib/format"

/** "port.example/quay": an address without what every address has. */
export function shortUrl(url: string) {
  return url.replace(/^https?:\/\/(www\.)?/, "").replace(/\/$/, "")
}

export function sourceName(item: EvidenceOut): string {
  return (
    item.original_name ??
    (item.source_url ? shortUrl(item.source_url) : shortHash(item.sha256))
  )
}

export function useSource(caseId: string, sha256: string | null) {
  return useQuery({
    ...getEvidenceOptions({
      path: { sha256: sha256 ?? "" },
      query: { case_id: caseId },
    }),
    enabled: sha256 !== null,
  })
}
