import { defineConfig } from "@hey-api/openapi-ts"

// Generates src/api/ from the backend's OpenAPI document (07: never hand-write API calls).
// Run `npm run gen:api` after changing backend routes or schemas.
export default defineConfig({
  input: "./src/api/openapi.json",
  output: { path: "./src/api/gen", format: "prettier" },
  // The SSE stream is consumed with EventSource (features/jobs/use-job-events.ts), not fetch.
  parser: {
    filters: { operations: { exclude: ["GET /api/jobs/{job_id}/events"] } },
  },
  plugins: [
    {
      name: "@hey-api/client-fetch",
      runtimeConfigPath: "./src/api/client-config.ts",
    },
    "@hey-api/typescript",
    "@hey-api/sdk",
    "@tanstack/react-query",
  ],
})
