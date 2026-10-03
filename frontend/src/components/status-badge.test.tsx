import { render, screen } from "@testing-library/react"
import { describe, expect, it } from "vitest"

import { StatusBadge, type Status } from "./status-badge"

describe("StatusBadge", () => {
  it.each<[Status, string]>([
    ["queued", "Queued"],
    ["running", "Running"],
    ["needs_human", "Needs you"],
    ["succeeded", "Succeeded"],
    ["partial", "Partial"],
    ["failed", "Failed"],
    ["cancelled", "Cancelled"],
  ])("labels job state %s as %s in text, not colour alone", (status, label) => {
    render(<StatusBadge status={status} />)
    expect(screen.getByText(label)).toHaveAttribute("data-status", status)
  })
})
