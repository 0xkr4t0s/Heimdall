import * as React from "react"

/** `value` once it has stayed the same for `ms`. */
export function useDebounced(value: string, ms: number): string {
  const [settled, setSettled] = React.useState(value)
  React.useEffect(() => {
    const timer = setTimeout(() => setSettled(value), ms)
    return () => clearTimeout(timer)
  }, [value, ms])
  return settled
}
