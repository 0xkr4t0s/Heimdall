import * as React from "react"

/** The entity open on screen, which the palette offers tools for. */
export type PaletteSelection = {
  caseId: string
  entityId: string
  caption: string
  /** Told about each job the palette starts, so the screen can follow it. */
  onJobStarted: (jobId: string) => void
}

export const SelectionContext = React.createContext<
  (selection: PaletteSelection | null) => void
>(() => {})

/** Offers `selection` to the command palette while the calling component is on screen. */
export function usePaletteSelection({
  caseId,
  entityId,
  caption,
  onJobStarted,
}: Omit<PaletteSelection, "caption"> & {
  /** Undefined while there is nothing to offer (loading, or an entity of another case). */
  caption: string | undefined
}) {
  const select = React.useContext(SelectionContext)
  React.useEffect(() => {
    if (caption === undefined) return
    select({ caseId, entityId, caption, onJobStarted })
    return () => select(null)
  }, [select, caseId, entityId, caption, onJobStarted])
}
