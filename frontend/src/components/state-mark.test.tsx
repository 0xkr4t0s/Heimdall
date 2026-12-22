import { render, screen } from "@testing-library/react"
import { describe, expect, it } from "vitest"

import { AiMark, StateMark, type MarkState } from "./state-mark"

describe("StateMark (UI-009)", () => {
  it.each<[MarkState, string]>([
    ["needs_you", "Needs you"],
    ["not_checked", "Not checked"],
    ["checked", "Checked by you"],
    ["ruled_out", "Ruled out"],
  ])("says %s in words", (state, words) => {
    render(<StateMark state={state} />)
    expect(screen.getByText(words)).toHaveAttribute("data-mark", state)
  })

  it("tells the states apart by shape", () => {
    const { container } = render(
      <>
        <StateMark state="needs_you" />
        <StateMark state="not_checked" />
        <StateMark state="checked" />
      </>
    )
    const shapes = [...container.querySelectorAll("[aria-hidden]")]
    expect(shapes[0]).toHaveClass("bg-current")
    expect(shapes[1]).toHaveClass("border-dashed")
    expect(shapes[2]).toHaveClass("border-[3px]")
    expect(shapes[2]).not.toHaveClass("border-dashed")
    render(<StateMark state="ruled_out" />)
    expect(screen.getByText("Ruled out")).toHaveClass("line-through")
  })

  it("keeps the mark when the words are more exact", () => {
    render(<StateMark state="needs_you" label="Out of budget" />)
    expect(screen.getByText("Out of budget")).toHaveAttribute(
      "data-mark",
      "needs_you"
    )
  })

  it("names the model behind AI content (AI-002)", () => {
    render(<AiMark model="claude-opus-5" prompt="case_summary.v1" />)
    expect(screen.getByText("Not checked")).toBeInTheDocument()
    expect(screen.getByText("Written by AI")).toBeInTheDocument()
    expect(
      screen.getByText("claude-opus-5 · case_summary.v1")
    ).toBeInTheDocument()
  })
})
