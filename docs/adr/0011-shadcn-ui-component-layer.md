# 0011 — shadcn/ui as the frontend component layer

- **Status:** Accepted
- **Date:** 2026-10-03
- **Related requirements:** UI-001, UI-002, UI-004, UI-005

## Context
The UI is built mostly by AI coding agents, with one operator as its only user. Agents need one predictable set of components, or every screen invents its own buttons, tables and dialogs. The stack is already React + Vite + Tailwind ([ADR-0003](0003-tech-stack.md)). The design direction ("Light table", with dark mode and a console density) is set in [12-ui-design.md](../12-ui-design.md) and has to come out of one set of theme tokens.

## Decision
- Use **shadcn/ui** (CLI `shadcn` 4.x, checked 2026-10-03) for all UI primitives. Components are generated into `frontend/src/components/ui/` and are our own code: change them there, never wrap them in a second abstraction.
- Primitives: **Base UI**, the shadcn default since July 2026 (`npx shadcn@latest init -t vite`). Do not mix in Radix-based variants.
- **Tailwind v4** with CSS-variable theming. The theme lives in `frontend/src/index.css` and is copied from the token block in [12-ui-design.md §3](../12-ui-design.md#3-tokens). Dark mode is the `.dark` class on `<html>`.
- Icons: **lucide-react** (the shadcn default).
- Fonts are **bundled** with Fontsource (`@fontsource-variable/instrument-sans`, `@fontsource-variable/jetbrains-mono`). The UI loads nothing from third-party CDNs.
- No second component library (MUI, Mantine, Chakra, Ant). Specialised views keep their libraries from ADR-0003: Cytoscape.js for the graph, MapLibre + deck.gl for the map. Their chrome (toolbars, panels, menus) uses shadcn components.
- Data tables use the shadcn `table` component with TanStack Table. The command palette (UI-004) uses `command`. Console mode's panes use `resizable`.

## Alternatives considered
- **Hand-rolled Tailwind components:** full control, but agents would each re-implement focus handling, dialogs and menus, and accessibility would vary between screens.
- **MUI / Mantine / Chakra:** complete kits, but their own styling systems fight Tailwind, and theming to the Light table look takes more code than shadcn's CSS variables.
- **Radix primitives (`-b radix`):** mature and widely documented. Base UI is now the shadcn default and is what new blocks and docs target, so it keeps agents on the main path.

## Consequences
- One theme file drives light, dark and every component, so UI-005 comes almost free.
- Generated component code sits in the repo. Upgrades are explicit: re-run `shadcn add <component>` and review the diff.
- Heimdall needs a few tokens and variants shadcn lacks (warning, success, AI-generated content, selection). They are defined in 12-ui-design.md, and the `button` and `badge` variants are extended to match.
- M0.1 runs `shadcn init`. M0.9 builds the shell from the `sidebar`, `tabs`, `table`, `badge`, `progress`, `input-otp` and `sonner` components.
