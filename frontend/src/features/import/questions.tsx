import type { TableMapping } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { setColumnRead, type Question } from "./model"
import { CountrySelect } from "./sheet"

/** ADR-0068: what the file leaves open is asked, never guessed. */
export function Questions({
  questions,
  mapping,
  onChange,
}: {
  questions: Question[]
  mapping: TableMapping
  onChange: (next: TableMapping) => void
}) {
  if (!questions.length) return null
  const say = (column: string, change: Parameters<typeof setColumnRead>[2]) =>
    onChange(setColumnRead(mapping, column, change))
  return (
    <section
      aria-label="Questions about the file"
      className="flex flex-col gap-3 rounded-xl border border-warning-border bg-warning-muted px-4 py-3.5"
    >
      <StateMark state="needs_you" />
      <ul className="flex flex-col gap-3">
        {questions.map(({ column, asks }) => (
          <li
            key={`${column}/${asks}`}
            className="flex flex-wrap items-center gap-x-3 gap-y-2"
          >
            {asks === "dates" ? (
              <>
                <span>
                  Is 03/04 in <b className="font-semibold">{column}</b> the 3rd
                  of April or the 4th of March?
                </span>
                <span className="flex gap-2">
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => say(column, { dates: "dmy" })}
                  >
                    Day first
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => say(column, { dates: "mdy" })}
                  >
                    Month first
                  </Button>
                </span>
              </>
            ) : asks === "decimal" ? (
              <>
                <span>
                  What stands before the decimals in{" "}
                  <b className="font-semibold">{column}</b>?
                </span>
                <span className="flex gap-2">
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => say(column, { decimal: "." })}
                  >
                    A point (1.5)
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => say(column, { decimal: "," })}
                  >
                    A comma (1,5)
                  </Button>
                </span>
              </>
            ) : (
              <>
                <span>
                  Which country are the numbers in{" "}
                  <b className="font-semibold">{column}</b> from, where they
                  have no country code?
                </span>
                <CountrySelect
                  label={`Country of ${column}`}
                  value=""
                  onChange={(phone_country) => say(column, { phone_country })}
                />
              </>
            )}
          </li>
        ))}
      </ul>
      <p className="text-sm text-text-secondary">
        Values that can't be read for sure are left out until you say.
      </p>
    </section>
  )
}
