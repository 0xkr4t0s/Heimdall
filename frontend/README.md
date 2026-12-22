# Heimdall frontend

React + Vite + TypeScript, Tailwind v4 and shadcn/ui (Base UI primitives), TanStack Router/Query/Table.
Design rules, theme tokens and the screen list: [`docs/12-ui-design.md`](../docs/12-ui-design.md). Component decision: [ADR-0011](../docs/adr/0011-shadcn-ui-component-layer.md).

```bash
npm install
npm run dev        # http://localhost:5173
npm test           # vitest, no network
npm run lint
npm run typecheck  # regenerates the route tree, then tsc -b
npm run build
```

## Layout

- `src/routes/`: file-based routes (TanStack Router). Keep route files thin; they import from `features/`. `src/routeTree.gen.ts` is generated (`npm run routes`) and committed.
- `src/features/<area>/`: screens and their parts (cases, evidence, jobs, adapters, settings, ...).
- `src/components/ui/`: shadcn components, generated with `npx shadcn@latest add <name>`. They are our code: edit them here.
- `src/components/`: Heimdall components shared across features (`AppShell`, `StatusBadge`, `StateMark`, `PageHeader`).
- `src/index.css`: theme tokens. Keep in sync with `docs/12-ui-design.md` §3.
- `src/api/`: generated OpenAPI client (`npm run gen:api`). `openapi.json` is the Python API's document; routes that are new in Rust come from their crate's `data/openapi.json`, listed in `openapi-ts.config.ts`. `npx openapi-ts` alone regenerates the client after changing one of those.

## Rules

- Colours come from tokens (`bg-card`, `text-muted-foreground`, `bg-warning-muted`, ...). No raw hex values in components.
- Job, run and adapter states use `StatusBadge`; needs you, not checked, checked and ruled out use `StateMark`. Never colour alone. Amber (`warning`) only for what needs the operator.
- Text sizes are `text-xs`, `text-sm`, `text-base`, `text-lg` and `text-xl` (12, 13, 14, 17, 22 px). Lint refuses others.
- No requests to third-party hosts from the UI: fonts and icons are bundled.
- UI preferences (theme, density, time display) go through `lib/preferences.ts`. Case data never goes in browser storage.
