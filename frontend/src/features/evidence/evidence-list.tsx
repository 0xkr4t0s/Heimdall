import { CopyIcon } from "lucide-react"

import type { EvidenceOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Badge } from "@/components/ui/badge"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { formatBytes, shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"

/** The case's evidence as a table, newest first. */
export function EvidenceList({
  items,
  selected,
  lookalikes,
  onSelect,
}: {
  items: EvidenceOut[]
  selected: string | undefined
  /** Items with a near-duplicate, here or in another case (MV-014). */
  lookalikes: ReadonlySet<string>
  onSelect: (sha256: string) => void
}) {
  const sourceTitle = useSourceTitle()
  return (
    <div className="overflow-x-auto rounded-xl border bg-card">
      <table className="w-full min-w-[640px] text-left">
        <thead className="border-b text-sm text-muted-foreground">
          <tr>
            <th className="px-5 py-3 font-normal">Item</th>
            <th className="px-3 py-3 font-normal">Captured</th>
            <th className="px-3 py-3 font-normal">Captured by</th>
            <th className="px-3 py-3 font-normal">SHA-256</th>
          </tr>
        </thead>
        <tbody>
          {items.map((item) => {
            const on = item.sha256 === selected
            return (
              <tr
                key={item.sha256}
                aria-selected={on}
                className={cn(
                  "border-b last:border-b-0",
                  on && "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
                )}
              >
                <td className="px-5 py-3">
                  <button
                    type="button"
                    onClick={() => onSelect(item.sha256)}
                    className="flex flex-col text-left"
                  >
                    <span className="font-semibold">
                      {item.original_name ?? shortHash(item.sha256)}
                    </span>
                    <span className="text-sm text-muted-foreground">
                      {item.mime}, {formatBytes(item.size)}
                    </span>
                    {lookalikes.has(item.sha256) ? (
                      <Badge variant="secondary" className="mt-1">
                        <CopyIcon />
                        Near-duplicate
                      </Badge>
                    ) : null}
                  </button>
                </td>
                <td className="px-3 py-3 text-text-secondary">
                  <Time value={item.captured_at} />
                </td>
                <td className="px-3 py-3 text-text-secondary">
                  {item.adapter
                    ? sourceTitle(item.adapter)
                    : item.origin === "upload"
                      ? "You"
                      : item.origin}
                </td>
                <td className="px-3 py-3 font-mono text-xs text-text-secondary">
                  {shortHash(item.sha256)}
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
    </div>
  )
}
