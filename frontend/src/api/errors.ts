// RFC 9457 problem details from the API (docs/07-api-spec.md §1), as a real Error with a status.
export type ProblemDetails = {
  type?: string
  title?: string
  status?: number
  detail?: string
  errors?: { loc: (string | number)[]; msg: string }[]
}

export class ApiError extends Error {
  readonly status: number
  readonly problem: ProblemDetails

  constructor(status: number, problem: ProblemDetails) {
    super(
      problem.detail ??
        problem.title ??
        // No status: no answer came at all.
        (status ? `Request failed (${status})` : "The server can't be reached")
    )
    this.name = "ApiError"
    this.status = status
    this.problem = problem
  }

  /** Field errors keyed by the last part of their location, for forms. */
  fieldErrors(): Record<string, string> {
    const out: Record<string, string> = {}
    for (const e of this.problem.errors ?? []) out[String(e.loc.at(-1))] = e.msg
    return out
  }
}

export function errorMessage(error: unknown): string {
  if (error instanceof ApiError) return error.message
  if (error instanceof Error) return error.message
  return "Something went wrong. Try again."
}

export function isUnauthorized(error: unknown): boolean {
  return error instanceof ApiError && error.status === 401
}
