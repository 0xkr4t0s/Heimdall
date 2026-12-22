import { readFileSync } from "node:fs"

import { defineConfig } from "@hey-api/openapi-ts"

type Document = {
  paths: Record<string, unknown>
  components: { schemas: Record<string, unknown> }
}

// Routes that are new in Rust: each crate documents its own (heimdall-api serves the same files,
// `openapi::added`). `src/api/openapi.json` stays the Python API's document until the switch.
const ADDED = [
  "../crates/heimdall-geoint/data/openapi_added.json",
  "../crates/heimdall-agent/data/openapi_added.json",
  "../crates/heimdall-graph/data/openapi.json",
  "../crates/heimdall-timeline/data/openapi.json",
  "../crates/heimdall-api/data/chronolocation.json",
]

const read = (path: string) =>
  JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8")) as Document

const input = read("./src/api/openapi.json")
for (const path of ADDED) {
  const { paths, components } = read(path)
  for (const [into, from] of [
    [input.paths, paths],
    [input.components.schemas, components.schemas],
  ])
    for (const [name, value] of Object.entries(from)) {
      if (name in into) throw new Error(`${path}: ${name} is already taken`)
      into[name] = value
    }
}

// Generates src/api/ from the backend's OpenAPI document (07: never hand-write API calls).
// Run `npm run gen:api` after changing backend routes or schemas.
export default defineConfig({
  input,
  output: { path: "./src/api/gen", format: "prettier" },
  // The SSE stream is consumed with EventSource (features/jobs/use-job-events.ts), not fetch.
  parser: {
    filters: { operations: { exclude: ["GET /api/jobs/{job_id}/events"] } },
  },
  plugins: [
    {
      name: "@hey-api/client-fetch",
      runtimeConfigPath: "./src/api/client-config.ts",
      baseUrl: false, // set at runtime, in client-config.ts
    },
    "@hey-api/typescript",
    "@hey-api/sdk",
    "@tanstack/react-query",
  ],
})
