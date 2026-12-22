import type { SanctionsAdjustment, SanctionsNameFit } from "@/api/gen/types.gen"

const ASPECTS: Record<SanctionsAdjustment["aspect"], string> = {
  birth_date: "birth date",
  country: "country",
  gender: "gender",
  number: "number in the name",
  lei: "LEI",
}

function adjustmentLabel({ aspect, agrees }: SanctionsAdjustment): string {
  return `${ASPECTS[aspect]} ${agrees ? "fits" : "differs"}`
}

/** Why the score of a match is what it is, in one line. */
export function reasons(match: {
  identifiers: string[]
  name: SanctionsNameFit | null
  adjustments: SanctionsAdjustment[]
}): string {
  return [
    match.identifiers.length
      ? `same identifier ${match.identifiers.join(", ")}`
      : null,
    match.name ? `${match.name.name} ~ ${match.name.listed}` : null,
    ...match.adjustments.map(adjustmentLabel),
  ]
    .filter(Boolean)
    .join(" · ")
}
