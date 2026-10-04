import { defineConfig, devices } from "@playwright/test"

// E2E against the real compose stack (docs/08-test-plan.md §4): the api service serves the built
// SPA and /api on one origin. Run through scripts/e2e-smoke.sh, which seeds the operator.
export default defineConfig({
  testDir: "./e2e",
  timeout: 60_000,
  retries: 0,
  workers: 1, // one shared stack and one operator (TOTP codes can't be reused)
  reporter: [["list"]],
  use: {
    baseURL: process.env.HEIMDALL_E2E_BASE_URL ?? "http://localhost:8080",
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
})
