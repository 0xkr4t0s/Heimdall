/// <reference types="vitest/config" />
import { resolve } from "node:path"
import tailwindcss from "@tailwindcss/vite"
import { tanstackRouter } from "@tanstack/router-plugin/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

// https://vite.dev/config/
export default defineConfig({
  plugins: [
    // Must come before react(): generates src/routeTree.gen.ts from src/routes/.
    tanstackRouter({ target: "react", autoCodeSplitting: true }),
    react(),
    tailwindcss(),
  ],
  server: {
    // Dev only: the API from `heimdall api` (127.0.0.1:8080). Same origin keeps cookies SameSite=Strict.
    proxy: { "/api": { target: "http://127.0.0.1:8080", changeOrigin: false } },
  },
  resolve: {
    alias: {
      "@": resolve(import.meta.dirname, "./src"),
    },
  },
  test: {
    environment: "jsdom",
    setupFiles: ["./src/test/setup.ts"],
    css: false,
    testTimeout: 20_000, // whole screens on a busy CI runner; setup.ts has the wait for one element
    exclude: ["e2e/**", "node_modules/**", "dist/**"],
  },
})
