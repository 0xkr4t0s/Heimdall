import * as React from "react"

import { errorMessage } from "@/api/errors"

/** One part of the case overview: a heading and what stands under it. */
export function OverviewSection({
  title,
  children,
}: {
  title: string
  children: React.ReactNode
}) {
  const id = React.useId()
  return (
    <section aria-labelledby={id} className="flex min-w-0 flex-col gap-2.5">
      <h2 id={id} className="text-lg font-semibold">
        {title}
      </h2>
      {children}
    </section>
  )
}

/** Without this, what couldn't be read would look like nothing. */
export function CouldNotLoad({
  what,
  error,
}: {
  what: string
  error: unknown
}) {
  return (
    <p role="alert" className="text-destructive">
      Couldn't load {what}: {errorMessage(error)}
    </p>
  )
}

export const quietLink =
  "text-accent-foreground underline-offset-2 hover:underline"
