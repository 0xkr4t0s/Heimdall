import { Link } from "@tanstack/react-router"

import type { DossierSource } from "@/api/gen/types.gen"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { shortHash } from "@/lib/format"

/** Who says a value, each once, with the evidence it was read from. */
export function Sources({
  caseId,
  sources,
}: {
  caseId: string
  sources: DossierSource[]
}) {
  const sourceTitle = useSourceTitle()
  const said = new Map<string, { who: string; sha: string | null }>()
  for (const s of sources) {
    const who = s.model
      ? `AI (${s.model}), accepted by you`
      : sourceTitle(s.adapter ?? s.origin)
    said.set(`${who} ${s.evidence_sha256}`, { who, sha: s.evidence_sha256 })
  }
  return (
    <span className="flex flex-wrap gap-x-3 text-xs text-muted-foreground">
      {[...said].map(([key, { who, sha }]) => (
        <span key={key} className="inline-flex flex-wrap gap-x-1.5">
          {who}
          {sha ? (
            <Link
              to="/cases/$caseId/evidence"
              params={{ caseId }}
              search={{ sha }}
              className="font-mono text-accent-foreground hover:underline"
              aria-label={`Evidence ${shortHash(sha)}`}
            >
              {shortHash(sha)}
            </Link>
          ) : null}
        </span>
      ))}
    </span>
  )
}
