import { cn } from "@/lib/utils"

// Segmented filter from the design (docs/12-ui-design.md §7 lists toggle-group; this is the single-select form).
export function Segmented<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string
  value: T
  options: { value: T; label: string; count?: number }[]
  onChange: (value: T) => void
}) {
  return (
    <div
      role="group"
      aria-label={label}
      className="flex flex-wrap gap-0.5 rounded-[9px] bg-secondary p-[3px]"
    >
      {options.map((option) => {
        const on = option.value === value
        return (
          <button
            key={option.value}
            type="button"
            aria-pressed={on}
            onClick={() => onChange(option.value)}
            className={cn(
              "h-8 rounded-[7px] px-3 text-base",
              on
                ? "bg-card font-semibold text-foreground shadow-[0_0_0_1px_var(--border)]"
                : "text-muted-foreground"
            )}
          >
            {option.label}
            {option.count !== undefined ? (
              <span className="ml-1.5 font-normal text-muted-foreground">
                {option.count}
              </span>
            ) : null}
          </button>
        )
      })}
    </div>
  )
}
