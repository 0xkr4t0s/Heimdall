import * as React from "react"

import { cn } from "@/lib/utils"

/** The app's plain select (features/jobs/new-job-dialog.tsx), in the size of a dense form. */
export function Select({
  className,
  ...props
}: React.ComponentProps<"select">) {
  return (
    <select
      className={cn(
        "h-8 max-w-full min-w-0 rounded-md border border-input bg-transparent px-2 text-base outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:opacity-50",
        className
      )}
      {...props}
    />
  )
}

/** A label above its control. */
export function Labelled({
  label,
  className,
  children,
}: {
  label: string
  className?: string
  children: React.ReactNode
}) {
  return (
    <label className={cn("flex min-w-0 flex-col gap-1 text-sm", className)}>
      <span className="text-muted-foreground">{label}</span>
      {children}
    </label>
  )
}

/** A part of the form that is closed until it is wanted. */
export function More({
  title,
  children,
}: {
  title: string
  children: React.ReactNode
}) {
  return (
    <details className="group rounded-xl border bg-card px-5 py-3">
      <summary className="cursor-pointer text-base font-medium">
        {title}
      </summary>
      <div className="flex flex-col gap-3 pt-3">{children}</div>
    </details>
  )
}

/** Files loaded under one source name share their things (docs/03 §5.1). */
export function SourceField({
  value,
  onChange,
}: {
  value: string
  onChange: (value: string) => void
}) {
  const id = React.useId()
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={id} className="text-sm text-muted-foreground">
        Name of the source (optional)
      </label>
      <input
        id={id}
        value={value}
        maxLength={100}
        placeholder="e.g. company register 2025"
        onChange={(e) => onChange(e.target.value)}
        className="h-8 max-w-sm rounded-md border border-input bg-transparent px-2.5 text-base outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
      />
      <p className="text-sm text-muted-foreground">
        Give several files the same name and they are read as one source: what
        is the same in both becomes one entity. Without a name, each file stands
        on its own.
      </p>
    </div>
  )
}
