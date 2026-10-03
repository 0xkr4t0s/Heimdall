import type { CreateClientConfig } from "./gen/client.gen"

// Same origin in production (the API serves the SPA) and in dev (Vite proxies /api), so cookies just work.
export const createClientConfig: CreateClientConfig = (config) => ({
  ...config,
  baseUrl: typeof window === "undefined" ? "" : window.location.origin,
  credentials: "same-origin",
  throwOnError: true,
})
