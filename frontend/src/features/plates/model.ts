import type { PlateServiceStatus } from "@/api/gen/types.gen"

// INV-012, UI-015: which service knows a country's number plates.

const NAMES = new Intl.DisplayNames("en", { type: "region" })

/** `United Kingdom` for `GB`; the code itself when it isn't a country's. */
export function countryName(code: string): string {
  try {
    return NAMES.of(code) ?? code
  } catch {
    return code
  }
}

export const servicesFor = (services: PlateServiceStatus[], country: string) =>
  services.filter((s) => s.countries.includes(country))

/** Every country some service knows, by name. */
export function countriesOf(services: PlateServiceStatus[]): string[] {
  const codes = new Set(services.flatMap((s) => s.countries))
  return [...codes].sort((a, b) =>
    countryName(a).localeCompare(countryName(b), "en")
  )
}

/** `A`, `A or B`, `A, B or C`. */
export function either(names: string[]): string {
  return names.length < 2
    ? names.join("")
    : `${names.slice(0, -1).join(", ")} or ${names.at(-1)}`
}
