import type * as React from "react"

import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { KIND_ICON, LIVE_KINDS } from "./kinds"
import { KIND_HELP, KIND_LABEL, type Kind } from "./model"

const KINDS: Kind[] = ["text", ...LIVE_KINDS]

/** The kinds of block there are; the same as "/" offers in a text. */
export function AddMenu({
  trigger,
  children,
  onAdd,
}: {
  trigger: React.ReactElement
  /** What the trigger says. */
  children: React.ReactNode
  onAdd: (kind: Kind) => void
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger render={trigger}>{children}</DropdownMenuTrigger>
      <DropdownMenuContent className="w-80">
        {KINDS.map((kind) => {
          const Icon = KIND_ICON[kind]
          return (
            <DropdownMenuItem
              key={kind}
              className="items-start gap-3 py-1.5"
              onClick={() => onAdd(kind)}
            >
              <Icon className="mt-0.5" />
              <span className="flex min-w-0 flex-col">
                <span className="font-medium">{KIND_LABEL[kind]}</span>
                <span className="text-sm text-muted-foreground">
                  {kind === "text" ? "Your own words" : KIND_HELP[kind]}
                </span>
              </span>
            </DropdownMenuItem>
          )
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
