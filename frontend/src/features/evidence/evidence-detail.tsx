import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { listNearDuplicatesOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { EvidenceOut, NearDuplicatesOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { evidenceUrl } from "@/features/search/model"
import { formatBytes, shortHash } from "@/lib/format"
import { DeleteEvidence, EvidenceActions } from "./evidence-actions"
import { EvidenceLink } from "./evidence-link"
import { EvidenceTools } from "./evidence-tools"

/**
 * One evidence item: what it is, where it came from, what looks like it, and what can be done with
 * it. The Evidence tab shows it beside its list, the panel over any other screen.
 */
export function EvidenceDetail({
  item,
  onDeleted,
}: {
  item: EvidenceOut
  onDeleted: () => void
}) {
  const sourceTitle = useSourceTitle()
  // MV-014: images that look like other evidence, in this case or any other.
  const nearDuplicates = useQuery(
    listNearDuplicatesOptions({ path: { case_id: item.case_id } })
  )
  const lookalikes = nearDuplicates.data?.find((g) => g.sha256 === item.sha256)

  return (
    <div className="flex min-w-0 flex-col gap-3.5">
      <h2 className="text-lg font-semibold break-all">
        {item.original_name ?? shortHash(item.sha256)}
      </h2>
      {item.mime.startsWith("image/") ? (
        <img
          src={evidenceUrl(item.sha256, item.case_id)}
          alt=""
          className="max-h-56 w-full rounded-lg bg-media object-contain"
        />
      ) : null}
      <dl className="grid grid-cols-[104px_1fr] gap-x-3 gap-y-2.5 text-sm">
        <dt className="text-muted-foreground">SHA-256</dt>
        <dd className="font-mono text-xs leading-relaxed break-all">
          {item.sha256}
        </dd>
        <dt className="text-muted-foreground">Size and type</dt>
        <dd>
          {formatBytes(item.size)}, {item.mime}
        </dd>
        <dt className="text-muted-foreground">Captured</dt>
        <dd>
          <Time value={item.captured_at} />
        </dd>
        <dt className="text-muted-foreground">Origin</dt>
        <dd>{item.origin}</dd>
        {item.source_url ? (
          <>
            <dt className="text-muted-foreground">Source</dt>
            <dd className="break-all">{item.source_url}</dd>
          </>
        ) : null}
        {item.adapter ? (
          <>
            <dt className="text-muted-foreground">Captured by</dt>
            <dd>
              {sourceTitle(item.adapter)}{" "}
              <span className="font-mono text-xs">{item.adapter_version}</span>
            </dd>
          </>
        ) : null}
        {item.derived_from_sha256 ? (
          <>
            <dt className="text-muted-foreground">Derived from</dt>
            <dd>
              <EvidenceLink
                caseId={item.case_id}
                sha256={item.derived_from_sha256}
                className="font-mono text-xs text-accent-foreground hover:underline"
              >
                {shortHash(item.derived_from_sha256)}
              </EvidenceLink>
            </dd>
          </>
        ) : null}
      </dl>
      {lookalikes ? (
        <NearDuplicateList group={lookalikes} caseId={item.case_id} />
      ) : null}
      <EvidenceTools item={item} />
      <EvidenceActions item={item} />
      <DeleteEvidence item={item} onDeleted={onDeleted} />
    </div>
  )
}

function NearDuplicateList({
  group,
  caseId,
}: {
  group: NearDuplicatesOut
  caseId: string
}) {
  const more = group.total - group.matches.length
  return (
    <section
      aria-label="Near-duplicates"
      className="flex flex-col gap-2 border-t pt-3.5"
    >
      <h3 className="text-sm font-semibold">
        Looks like {group.total} other {group.total === 1 ? "item" : "items"}
      </h3>
      <ul className="flex flex-col gap-1.5 text-sm">
        {group.matches.map((m) => (
          <li
            key={`${m.case_id}/${m.sha256}`}
            className="flex flex-wrap items-baseline gap-x-2"
          >
            <EvidenceLink
              caseId={m.case_id}
              sha256={m.sha256}
              className="font-medium break-all underline-offset-4 hover:underline"
            >
              {m.original_name ?? shortHash(m.sha256)}
            </EvidenceLink>
            <span className="text-muted-foreground">
              {m.case_id === caseId ? (
                "this case"
              ) : (
                <Link
                  to="/cases/$caseId/evidence"
                  params={{ caseId: m.case_id }}
                  className="underline-offset-4 hover:underline"
                >
                  {m.case_title}
                </Link>
              )}
              ,{" "}
              {m.sha256 === group.sha256
                ? "same file"
                : `distance ${m.distance}`}
            </span>
          </li>
        ))}
      </ul>
      {more > 0 ? (
        <span className="text-sm text-muted-foreground">and {more} more</span>
      ) : null}
    </section>
  )
}
