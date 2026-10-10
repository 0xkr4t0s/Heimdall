import { Link } from "@tanstack/react-router"

import type { AdapterOut } from "@/api/gen/types.gen"
import { Switch } from "@/components/ui/switch"

/** MV-003: every engine can be switched on or off for a search. Engines that are off platform-wide say why. */
export function EngineToggles({
  engines,
  off,
  onChange,
}: {
  engines: AdapterOut[]
  off: ReadonlySet<string>
  onChange: (name: string, on: boolean) => void
}) {
  if (engines.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">
        No reverse image engines are installed.
      </p>
    )
  }
  return (
    <fieldset className="flex flex-col gap-2.5">
      <legend className="mb-1 text-[13px] text-muted-foreground">
        Engines
      </legend>
      {engines.map((engine) => {
        return (
          <div key={engine.name} className="flex items-center gap-3">
            <Switch
              aria-label={`Search with ${engine.title}`}
              checked={engine.enabled && !off.has(engine.name)}
              disabled={!engine.enabled}
              onCheckedChange={(on) => onChange(engine.name, on)}
            />
            <div className="flex min-w-0 flex-col">
              <span className="font-medium">{engine.title}</span>
              {!engine.enabled ? (
                <span className="text-[13px] text-muted-foreground">
                  Off: {engine.off_reason ?? "turned off"}.{" "}
                  <Link
                    to="/adapters"
                    className="text-accent-foreground hover:underline"
                  >
                    Adapter health
                  </Link>
                </span>
              ) : null}
            </div>
          </div>
        )
      })}
    </fieldset>
  )
}
