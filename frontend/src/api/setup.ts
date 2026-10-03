import { client } from "./gen/client.gen"
import { ApiError, type ProblemDetails } from "./errors"

const UNSAFE = new Set(["POST", "PUT", "PATCH", "DELETE"])

export function readCookie(name: string): string | undefined {
  return document.cookie
    .split("; ")
    .find((c) => c.startsWith(`${name}=`))
    ?.slice(name.length + 1)
}

let installed = false

/** Installs the CSRF header and typed errors on the generated client. Idempotent. */
export function setupApiClient(): void {
  if (installed) return
  installed = true

  // 06 §5: state-changing requests echo the CSRF token the API set at sign-in.
  client.interceptors.request.use((request) => {
    if (UNSAFE.has(request.method)) {
      const token = readCookie("heimdall_csrf")
      if (token) request.headers.set("X-CSRF-Token", decodeURIComponent(token))
    }
    return request
  })

  client.interceptors.error.use((error, response) => {
    const problem: ProblemDetails =
      typeof error === "object" && error !== null
        ? (error as ProblemDetails)
        : { detail: String(error) }
    return new ApiError(response?.status ?? problem.status ?? 0, problem)
  })
}
