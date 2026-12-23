import * as React from "react"
import { ImagesIcon, ListIcon, SearchIcon } from "lucide-react"

import { Segmented } from "@/components/segmented"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { KINDS, ORIGINS, type EvidenceSearch } from "./groups"

const ANY = "any"
const ORIGIN_ITEMS = [{ value: ANY, label: "From anywhere" }, ...ORIGINS]
const KIND_ITEMS = [{ value: ANY, label: "Everything" }, ...KINDS] as const

/** Search, filters and the switch between pictures and the list. All of it is in the address. */
export function EvidenceToolbar({
  search,
  onSearchChange,
}: {
  search: EvidenceSearch
  onSearchChange: (change: Partial<EvidenceSearch>) => void
}) {
  const list = search.view === "list"
  return (
    <div role="search" className="flex flex-wrap items-center gap-2">
      <SearchBox
        value={search.q ?? ""}
        onChange={(q) => onSearchChange({ q: q || undefined })}
      />
      <Segmented
        label="Kind"
        value={search.kind ?? ANY}
        options={[...KIND_ITEMS]}
        onChange={(kind) =>
          onSearchChange({ kind: kind === ANY ? undefined : kind })
        }
      />
      <Select
        items={ORIGIN_ITEMS}
        value={search.origin ?? ANY}
        onValueChange={(value) =>
          onSearchChange({
            origin: ORIGINS.find((o) => o.value === value)?.value,
          })
        }
      >
        <SelectTrigger aria-label="Where it came from" className="h-9 min-w-40">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {ORIGIN_ITEMS.map((o) => (
            <SelectItem key={o.value} value={o.value}>
              {o.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <Button
        variant="outline"
        className="ml-auto h-9"
        onClick={() => onSearchChange({ view: list ? undefined : "list" })}
      >
        {list ? <ImagesIcon /> : <ListIcon />}
        {list ? "Show as pictures" : "Show as a list"}
      </Button>
    </div>
  )
}

/** Searches while the operator types, once they pause; Enter doesn't wait. */
function SearchBox({
  value,
  onChange,
}: {
  value: string
  onChange: (value: string) => void
}) {
  const [draft, setDraft] = React.useState(value)
  // What the address held when it was last looked at, and what this box last put there: an address
  // that changed otherwise, by Clear or a link, takes the place of what was typed.
  const [seen, setSeen] = React.useState(value)
  const [sent, setSent] = React.useState(value)
  if (value !== seen) {
    setSeen(value)
    if (value !== sent) {
      setDraft(value)
      setSent(value)
    }
  }
  const timer = React.useRef<ReturnType<typeof setTimeout>>(undefined)
  React.useEffect(() => () => clearTimeout(timer.current), [])
  const send = (text: string) => {
    clearTimeout(timer.current)
    const next = text.trim()
    if (next === value) return
    setSent(next)
    onChange(next)
  }
  return (
    <div className="relative w-full max-w-72 min-w-48 flex-1">
      <SearchIcon
        aria-hidden="true"
        className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
      />
      <Input
        type="search"
        aria-label="Search evidence"
        placeholder="Search names, addresses and text"
        className="h-9 pl-8"
        value={draft}
        onChange={(e) => {
          const text = e.target.value
          setDraft(text)
          clearTimeout(timer.current)
          timer.current = setTimeout(() => send(text), 300)
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing) send(draft)
        }}
      />
    </div>
  )
}
