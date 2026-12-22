import type { NearbySource } from "@/api/gen/types.gen"
import { cn } from "@/lib/utils"
import { sourceLine } from "./model"

/** Every source of one answer with how it did, those with nothing and those that failed included. */
export function SourceList({
  title,
  note,
  sources,
}: {
  title: string
  note: string
  sources: NearbySource[]
}) {
  return (
    <div className="flex min-w-0 flex-1 basis-80 flex-col gap-2">
      <h4 className="font-medium">{title}</h4>
      <p className="text-sm text-muted-foreground">{note}</p>
      <ul aria-label={title} className="flex flex-col divide-y text-sm">
        {sources.map((s) => {
          const { said, failed } = sourceLine(s)
          return (
            <li key={s.source} className="flex flex-col gap-0.5 py-1.5">
              <span className="font-medium">{s.title}</span>
              <span
                className={cn(
                  "break-words",
                  failed ? "text-destructive" : "text-text-secondary"
                )}
              >
                {said}
              </span>
            </li>
          )
        })}
      </ul>
    </div>
  )
}
