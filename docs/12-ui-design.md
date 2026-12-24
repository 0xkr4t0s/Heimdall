# 12 — UI Design

Version 0.1 · 2026-10-03. Read this before any frontend work. Component choice: [ADR-0011](adr/0011-shadcn-ui-component-layer.md). Requirements: `UI-*` in [01-requirements.md](01-requirements.md).

Reference mockups for every screen, in light and dark, are on the design canvas: <https://claude.ai/artifact/VDQXeCQ9AVd1KbAB4aXsYo> (private to the owner). Where the canvas and this doc disagree, this doc wins.

Being changed: [section V of the roadmap](09-roadmap.md#v--interface-upgrades-first-block) still has cards to build ([ADR-0052](adr/0052-interface-upgraded-screen-by-screen.md)). Until a card merges, this doc describes what is built.

## 1. Direction: "Light table"

Heimdall is a verification workbench. The look is named after a photographer's light table: calm, evenly lit surfaces where media and evidence are the brightest things on screen.

1. **Evidence first.** Media gets room. Every artifact shows where it came from, and its SHA-256 is never more than one click away.
2. **Provenance is visible.** Every fact shows which adapter, job and evidence item it came from. AI output is always marked as AI.
3. **Failures are explained, not hidden.** A partial job shows what failed, why, and what you can do about it (retry, solve, skip).
4. **One accent.** Cobalt blue marks action and selection. Status colours mean only status: amber (`warning`) that something needs you, red (`destructive`) that it failed, green (`success`) that it worked or that you checked it. Violet marks AI content and claims nobody has checked. Each state has one mark on every screen (§6).
5. **Two densities, one look.** *Comfortable* is the default. *Console* is a denser, three-pane, keyboard-first layout for detailed work. They share all tokens; only spacing, type width and layout change (§5).

## 2. Shell and navigation

- **Logo**: an H made of two watchtowers joined by a bridge, with the watchman's light above it, on a dark tile that is the same in both themes. `frontend/public/favicon.svg` is the drawing for up to 64 px, for the browser's tab. The rail and the sign-in page show `frontend/public/logo.svg` (`Logo` in `components/app-shell.tsx`), the same drawing with a light that looks left, right and down every 12 seconds and rests about 4 of them. It is made to be seen at 40 px, the size in the rail: the light leans, its core turns into a white slit, and the tower or bridge it looks at turns blue. With `prefers-reduced-motion` they show the still one.
- **Rail** (shadcn `sidebar`, `collapsible="icon"`): Waiting for you, Cases, Explorer, Search, Monitors, Adapter health, Code; Settings at the bottom. **Waiting for you** is the first screen after sign-in and carries the count of what waits, in amber (UI-007).
- **The browser's tab** names the page: "(4) Evidence · Grain terminal fire · Heimdall", the count first because a tab shows little more than the start. Every route names its page with `staticData: { title: "…" }`; a test fails for one that doesn't.
- **Case workspace**: a header of one line, 48 px high, with the case title (cut short when it is long, whole on hover), the tabs, then New job and Reverse search. The tabs are Overview · Graph · Explorer · Ask · Proposals · Map · Timeline · Incidents · Evidence · Jobs · Notes · Dossiers · Report (UI-001), each a TanStack Router link with its own URL. Those that fit show in this order and the rest are under **More**, which reads "More: Report" while one of them is open. Below 768 px the tabs have a line of their own.
- Tools (reverse search, username search, etc.) open as jobs inside the case. Their working views live under the Jobs tab, e.g. `/cases/:id/jobs/:jobId`.
- Page content has 40 px side padding. A case's screens of tables, maps and the graph, and Adapter health, use the full width; the case overview, reverse search and the screens outside a case are capped at 1000–1400 px, and text keeps its measure. It must stay usable at 1280 px (UI-005); below 768 px, panes stack.
- **Evidence opens in place** (UI-010, `features/evidence/`). A link to an evidence item is an `EvidenceLink`, on every screen. A click opens the item in a panel over the right side, 432 px wide (the whole width on a phone), with what the Evidence tab shows beside its list; both draw it with `EvidenceDetail`. A click with Ctrl, ⌘ or Shift opens the item on the Evidence tab, which is the link's address.
  - Esc, Close and Back return to the same place: the page was never left, keeps its scroll position, and the focus goes back to the link. Another link on the page swaps the item. A link inside the panel (what the item was derived from, what looks like it) goes on from there, and Back returns to the item before; Esc and Close skip them all.
  - The page underneath can still be scrolled and clicked. Its keys, and ⌘K, rest while the panel is open. Esc closes what is on top first: a dialog or menu, then the panel, then whatever the page does with it.
  - An item says its case only where the screen doesn't: outside a case, or in another one.
  - The open item is kept in the state of the browser's history, not in the address: a reload keeps it, and going to another page closes it. An address to share is the Evidence tab's.
  - **What can be done with it** (UI-011, `evidence-tools.tsx`) stands under its details: **Place it**, **Find it elsewhere** and **Read it**, each a list of tools. A row has Run, or how the last run on this item ended in words ("12 matches", "No text found", "Failed" with the reason), which is a link to the job, with a small button to run it again. A tool that can't run says why instead. Run starts the job in place; the row follows it to its end. What isn't one tool's run has a row that opens its own screen: working out where a picture or video was taken, the reverse search with a crop or several engines, starting an investigation from a text (AI-009), and the import of a table. In an archived case only what ran before is shown.
  - Links to the Evidence tab itself, such as the one in the geolocation workspace's path at the top, still go there.
- **The Evidence tab shows pictures** (UI-010, `evidence-gallery.tsx`), with the chosen item's detail beside them.
  - A heading for each thing that came in ([05 §8](05-evidence-spec.md#8-looking-through-evidence-ui-010)): a captured page by its address, anything else by its name, with who saved it, when, and how many files there are. Under it the original, then what was made from it: crops, frames, the text read from it. Files that came the same way one after the other and have nothing made from them, such as several uploads or the small pictures of one run, share a heading.
  - A tile is the item's small picture, the start of its text, or a sign of its kind when it has neither. More than 13 tiles fold to 12 behind **Show all**; the chosen item and what the search found are never folded away while something else is shown.
  - The search (names, addresses and text), the kind, the origin, the list view and the chosen item are in the address: `?q=&kind=&origin=&view=list&sha=`. A match brings its whole group, so a word read from a photo shows the photo too; the tiles that didn't match are faint.
  - **Show as a list** is the table with one row a file, newest first, under the same search and filters.
  - An item that a link names but the page doesn't list is read by itself, and the detail says so when the filters leave it out. On a narrow screen the detail stands below the pictures; while it is out of sight, a click opens the panel instead.
- **A form asks for a file, never for its hash** (UI-011, `evidence-picker.tsx`). A field that takes evidence searches the case's files by name and text and lists those of the kind it takes first, with small pictures; **Show every file** lifts that. New job, rules and monitors draw it the same way.
- The command palette (`command`, ⌘K or Ctrl+K, or its button on the rail) is available everywhere after sign-in (UI-004), except over an open dialog. Top to bottom it offers:
  - **Run on …**: the pivots of the entity open in the graph. A tool that can't run says why. Tools match on their own name, never on the entity's value, so typing a name can't leave Enter on an outside lookup.
  - **See … across cases**, for the same entity.
  - **Ask this case …** and **Ask every case …** (AI-015). They come first only when the text ends in a question mark and the open case, if there is one, may be asked; otherwise they stand after the search, and only for more than one word, because asking costs money. Asking opens the question's page (§8).
  - **Cases** by title or tag, open ones first; archived ones only when searched for.
  - **Entities** from two letters on: in the open case by any part of the name, in other cases by whole words (the global search). One of the open case opens its network in the graph, any other its page across cases (§8).
  - The open case's tabs, its enabled tools (which open the New job form with the tool picked), the app's pages, and **Search everything for …**.

  The first item is highlighted until the operator moves, also when entities arrive late. A screen offers its open entity with `usePaletteSelection` (`features/command-palette/selection.ts`).

## 3. Tokens

This block is the source of truth for `frontend/src/index.css`. It extends the standard shadcn Tailwind v4 theme: keep shadcn's generated `@theme inline` mappings and add the Heimdall ones below.

```css
@import "tailwindcss";
@import "tw-animate-css";
@import "shadcn/tailwind.css";
@import "@fontsource-variable/instrument-sans/wdth.css";
@import "@fontsource-variable/jetbrains-mono";

@custom-variant dark (&:is(.dark *));

:root {
  --radius: 0.625rem;                              /* lg 10px panels, md 8px controls, sm 6px chips */
  --background: oklch(0.969 0.003 247.9);          /* #F3F5F7 */
  --foreground: oklch(0.240 0.023 251.4);          /* #17202A */
  --card: oklch(1 0 0);
  --card-foreground: var(--foreground);
  --popover: oklch(1 0 0);
  --popover-foreground: var(--foreground);
  --primary: oklch(0.492 0.187 264.8);             /* #2A55C9 cobalt */
  --primary-foreground: oklch(1 0 0);
  --secondary: oklch(0.929 0.007 247.9);           /* #E4E8EC chips, segmented tracks */
  --secondary-foreground: var(--foreground);
  --muted: oklch(0.979 0.003 264.5);               /* #F7F8FA inspector panes */
  --muted-foreground: oklch(0.488 0.024 250.6);    /* #56616D, 6:1 on card */
  --accent: oklch(0.943 0.020 267.3);              /* #E6ECFA hover and selected nav */
  --accent-foreground: oklch(0.492 0.187 264.8);
  --destructive: oklch(0.484 0.153 33.3);          /* #A3321B */
  --border: oklch(0.898 0.009 247.9);              /* #D9DEE3 */
  --input: oklch(0.854 0.012 248.0);               /* #C9D0D7 */
  --ring: oklch(0.492 0.187 264.8);
  --chart-1: oklch(0.492 0.187 264.8);
  --chart-2: oklch(0.648 0.138 64.8);
  --chart-3: oklch(0.572 0.096 180.1);
  --chart-4: oklch(0.538 0.181 296.0);
  --chart-5: oklch(0.488 0.024 250.6);
  --sidebar: oklch(1 0 0);
  --sidebar-foreground: var(--foreground);
  --sidebar-primary: var(--primary);
  --sidebar-primary-foreground: var(--primary-foreground);
  --sidebar-accent: var(--accent);
  --sidebar-accent-foreground: var(--accent-foreground);
  --sidebar-border: var(--border);
  --sidebar-ring: var(--ring);

  /* Heimdall additions */
  --text-secondary: oklch(0.393 0.023 250.9);      /* #3D4752 secondary body text */
  --success: oklch(0.471 0.096 157.3);             /* #1F6B45 */
  --success-muted: oklch(0.951 0.019 157.9);
  --warning: oklch(0.479 0.111 58.9);              /* #8A4B06, only what needs the operator */
  --warning-foreground: oklch(1 0 0);
  --warning-muted: oklch(0.972 0.023 75.9);
  --warning-border: oklch(0.813 0.097 74.9);
  --destructive-muted: oklch(0.952 0.020 37.0);
  --destructive-border: oklch(0.784 0.079 35.7);
  --ai: oklch(0.464 0.171 289.4);                  /* #5B3FB0, AI content and what isn't checked */
  --ai-muted: oklch(0.951 0.020 298.2);
  --selection: oklch(0.967 0.013 266.7);           /* selected table row */
  --media: oklch(0.285 0 0);                       /* #2A2A2A behind photos and video: neutral, so it doesn't shift their colours */
  --canvas: oklch(0.991 0 0);                      /* graph and map backdrop */
}

.dark {
  --background: oklch(0.211 0.014 253.1);          /* #14191F cool slate, not near-black */
  --foreground: oklch(0.932 0.009 247.9);
  --card: oklch(0.245 0.018 255.7);                /* #1B2129 */
  --popover: oklch(0.245 0.018 255.7);
  --primary: oklch(0.544 0.178 265.6);             /* #3D66D6, white text 5:1 */
  --primary-foreground: oklch(1 0 0);
  --secondary: oklch(0.298 0.021 254.2);
  --muted: oklch(0.224 0.014 253.1);
  --muted-foreground: oklch(0.710 0.022 248.1);
  --accent: oklch(0.288 0.050 265.9);
  --accent-foreground: oklch(0.721 0.128 265.9);   /* #7FA2F5 links and selection */
  --destructive: oklch(0.754 0.119 35.8);
  --border: oklch(0.325 0.023 253.6);
  --input: oklch(0.386 0.026 252.8);
  --ring: oklch(0.721 0.128 265.9);
  --chart-1: oklch(0.702 0.155 264.5);
  --chart-2: oklch(0.763 0.140 60.6);
  --chart-3: oklch(0.758 0.120 181.3);
  --chart-4: oklch(0.742 0.171 307.0);
  --chart-5: oklch(0.710 0.022 248.1);
  --sidebar: oklch(0.245 0.018 255.7);

  --text-secondary: oklch(0.797 0.018 248.1);
  --success: oklch(0.771 0.117 157.4);
  --success-muted: oklch(0.262 0.031 159.0);
  --warning: oklch(0.818 0.116 74.1);
  --warning-foreground: oklch(0.189 0.026 77.5);
  --warning-muted: oklch(0.256 0.027 73.4);
  --warning-border: oklch(0.479 0.081 71.2);
  --destructive-muted: oklch(0.243 0.033 31.9);
  --destructive-border: oklch(0.429 0.093 33.6);
  --ai: oklch(0.771 0.113 294.7);
  --ai-muted: oklch(0.258 0.046 292.0);
  --selection: oklch(0.268 0.033 261.7);
  --media: oklch(0.149 0 0);                       /* #0B0B0B */
  --canvas: oklch(0.224 0.014 253.1);
}

@theme inline {
  /* ...shadcn's generated mappings stay here... */
  --font-sans: "Instrument Sans Variable", system-ui, sans-serif;
  --font-mono: "JetBrains Mono Variable", ui-monospace, monospace;
  /* Five text sizes, and no others (§4): the first line removes Tailwind's own */
  --text-*: initial;
  --text-xs: 0.75rem;                              /* 12px */
  --text-xs--line-height: 1.35;
  --text-sm: 0.8125rem;                            /* 13px */
  --text-sm--line-height: 1.45;
  --text-base: 0.875rem;                           /* 14px */
  --text-base--line-height: 1.45;
  --text-lg: 1.0625rem;                            /* 17px */
  --text-lg--line-height: 1.35;
  --text-xl: 1.375rem;                             /* 22px */
  --text-xl--line-height: 1.25;
  --color-text-secondary: var(--text-secondary);
  --color-success: var(--success);
  --color-success-muted: var(--success-muted);
  --color-warning: var(--warning);
  --color-warning-foreground: var(--warning-foreground);
  --color-warning-muted: var(--warning-muted);
  --color-warning-border: var(--warning-border);
  --color-destructive-muted: var(--destructive-muted);
  --color-destructive-border: var(--destructive-border);
  --color-ai: var(--ai);
  --color-ai-muted: var(--ai-muted);
  --color-selection: var(--selection);
  --color-media: var(--media);
  --color-canvas: var(--canvas);
}
```

Theme switching: Settings offers Match system / Light / Dark. "Match system" follows `prefers-color-scheme` and toggles `.dark` on `<html>`.

## 4. Typography

- **Instrument Sans** for everything, in five sizes. They replace Tailwind's sizes of the same name, which are larger, and there are no others: `npm run lint` refuses a size written into a component.

  | Class | Size | For |
  |---|---|---|
  | `text-xl` | 22 px / 600 | The page's title, the question of a case, key figures |
  | `text-lg` | 17 px / 600 | Section, card and dialog titles |
  | `text-base` | 14 px | Everything you read, and what you type. The default |
  | `text-sm` | 13 px | Supporting facts, buttons, tabs, menus |
  | `text-xs` | 12 px | Marks, hashes, axis and graph labels. Nothing smaller |

  A component that shadcn generates comes with `text-sm` for its texts and `text-base` for its title: make them `text-base` and `text-lg` where they are read rather than pressed.
- **JetBrains Mono** only for machine values: hashes, timecodes, versions, config hashes, key hints. Never for labels or prose.
- Numbers in tables use `tabular-nums`.
- Times: local time by default, with UTC in a tooltip ([02 §7](02-architecture.md#7-cross-cutting-concerns)). Settings can switch to UTC everywhere.
- Sentence case everywhere. No all-caps labels.

## 5. Density modes

| | Comfortable (default) | Console |
|---|---|---|
| Layout | Header + content, side panels where useful | Three `resizable` panes (tree, list, inspector) + bottom panel (runs and log) |
| Type | 14 px, normal width | 13 px, `font-stretch: 87.5%` (Instrument Sans has a width axis) |
| Table rows | 48–64 px with thumbnails | 30–32 px, no thumbnails |
| Key hints | Hidden (keys still work), except on the check screen (§8), which is worked by its keys | Shown as `<kbd>` on actions |

Implementation: a `data-density="comfortable|console"` attribute on the route's root element switches spacing variables and the layout component. The choice is remembered per screen in `localStorage`; the default comes from Settings. **Waiting for you** has no density switch and always shows its key hints, because it is worked by keyboard. Console mode exists first for reverse-search results, Jobs and Evidence.

## 6. Status vocabulary

### Marks: what the operator has to do with it

Four states, one mark each, the same for clues, candidates, proposals, AI statements, investigations, map layers and graph nodes (UI-009). Shape and words carry the state; colour only repeats it. The component is `StateMark` (`components/state-mark.tsx`).

| State | Words | Mark | Drawn on a photo, the map or the graph | Colour |
|---|---|---|---|---|
| Needs you | Needs you | Filled dot | | `warning` |
| Not checked | Not checked | Dashed ring | Dashed box, outline or ring | `ai` |
| Checked | Checked by you | Thick solid ring | Solid box or outline, thick ring | `success` |
| Ruled out | Ruled out | The words struck through | Box struck through, ring with a line across | `muted-foreground` |

- **Needs you:** nothing moves until the operator acts. Amber is kept for this, for the panel that says what to do and for its button. The words may be more exact: a waiting investigation says what it waits for (§9). One the operator paused is a plain tag.
- **Not checked:** the agent, a model or the operator's own guess says so, and nobody has compared it with the source. Rows that stand alone (clues, proposals) get a dashed border too.
- **Checked by you:** the operator looked and said yes.
- **Ruled out:** by the operator or by a clue; a candidate's detail says which. It stays readable: its name is struck through at full contrast, never faded or hidden.
- **On the map**, a clue's area takes its clue's mark, and an area the picture can't be in is hatched. Tool layers aren't claims and keep their own colours. A layer that is switched off has a hollow dot; its name isn't struck through, because that means ruled out.
- **On the graph**, an entity gets a dashed ring, and its row says how many values aren't checked, while a proposal waits to add values to it. A proposed entity isn't in the graph until it is accepted.
- **On a photo**, marks use the dark theme's colours in both themes, because the light theme's are too dark to see there.

AI content (AI-002) says so in words beside its mark, since the mark alone doesn't: "From the agent" on clues and candidates, also once they are checked; `AiMark` ("Not checked", "Written by AI", the model and prompt version) on proposals, summaries and suggestions.

### Badges: how a job, run or tool is doing

Use one `StatusBadge` component (dot + text) everywhere. Colour never carries meaning alone; the text always says the state.

| State | Label | Colours |
|---|---|---|
| `queued` | Queued | `secondary` / `muted-foreground` |
| `running` | Running | `accent` / `accent-foreground` |
| `needs_human` | Needs you | The mark above, without a pill |
| `succeeded` | Succeeded | `success-muted` / `success` |
| `partial` | Partial | `destructive-muted` / `destructive`, half a dot |
| `failed` | Failed | `destructive-muted` / `destructive` |
| `cancelled` | Cancelled | `secondary` / `muted-foreground` |

Adapter health adds Healthy (success), Canary failing (destructive), Reconnecting, Off and Not set up (secondary). Canary failing means two canary failures in a row (08 §5) and outranks the latest runs; the Canary column shows the last outcome, its time, and the streak and message when it isn't passing.

A caution that asks for nothing (a date that doesn't fit, a tool's note on its result) is plain text with a triangle or a grey tag. What is wrong and has to be put right first, such as a crop outside the frame, is red.

## 7. Component map

| Need | shadcn component(s) | Notes |
|---|---|---|
| App rail | `sidebar` | `collapsible="icon"` |
| Case tabs | links, and `dropdown-menu` for More | Router-driven; `features/cases/case-tabs.tsx` measures which fit |
| Tables (cases, evidence, jobs, results, adapters) | `table` + TanStack Table | Shared `DataTable` wrapper with density support |
| Status | `badge` | `StateMark` and `StatusBadge`, see §6 |
| Buttons | `button` | Add a `warning` variant (Needs you actions, e.g. "Open live browser") |
| Segmented filters | `toggle-group` | |
| Progress per run | `progress` | |
| Command palette | `command` | ⌘K, UI-004 |
| Login code | `input-otp` | 6-digit TOTP |
| Adapter on/off | `switch` | |
| Settings choices | `radio-group`, `select` | |
| Panels and side detail | `card`, `sheet`, `scroll-area` | |
| Notices (cross-case match, merge suggestion, CAPTCHA) | `alert` | Uses accent tokens; warning only when the operator has to act |
| Confirmations (delete evidence, cancel job) | `alert-dialog` | |
| Toasts (job finished, saved) | `sonner` | |
| Row actions | `dropdown-menu` | |
| UTC on hover | `tooltip` | |
| Console panes | `resizable` | |
| Loading | `skeleton` | |
| Charts (adapter metrics, later) | `chart` | `chart-1…5` tokens |

Graph (Cytoscape.js) and map (MapLibre) render on `bg-canvas`. Their node, edge and layer styles read the same CSS variables at runtime, so they follow the theme.

## 8. Screen inventory

| Screen | Route (proposed) | Reqs | Milestone |
|---|---|---|---|
| Sign in | `/login` | NFR-002 | M0 |
| Waiting for you: what needs the operator, across cases, as a list worked from the top, with the chosen item's detail beside it (under it on a narrow screen). A row says what is asked, why, in which case and since when. The detail shows what the decision needs (the picture and the places that fit, what outside tools would send, the proposed names, the two entities, what an alert found) and the action: open the browser, choose the images a recipe asks for, check it, allow, raise the budget, read a plan, review, merge, mark as seen. A case investigation is named by its title and opens on its own screen, and so do the proposals its agent made. The unseen alerts of one monitor are one item (CORE-009); one about damaged evidence belongs to no single case. **Later** puts an item at the end until the next visit; it still counts. Keys: ↑ ↓ Home End choose, Enter opens or does the item's one action, Y and N answer a question, H is Later. Y and N do nothing in the first 0.7 s after an item appears, so a double press can't answer the next one unread. Below: what is running, the investigations the operator paused (not counted, §6), and the jobs that ended since the last visit. A visit ends after 30 minutes without using the app. A switch turns on a browser notification for what is new while another tab is open; it gives the number and nothing about the case. When nothing waits, the screen says what is running | `/?item=` | UI-007 | V |
| Case list | `/cases` | CORE-001 | M0 |
| Case overview. The brief is the question: its first line is the heading, the rest stands under it, with when the case was last opened here and how much changed. **Waiting for you** lists what waits in this case, each with the way to its action. **What this case says so far** has one line for each confirmed location and accepted finding (checked by you), each open place and group of proposals (not checked), each open investigation of a goal (leading to its run view) and each open question of the newest summary, with its evidence or clues beside it; an open question has Ask this case where a model may read the case. **Since you were last here** lists jobs that run or ended, failures included, and new files; on a first visit it lists the latest jobs. What couldn't be read is said, never shown as nothing. Beside it the newest pictures, which open in the side panel, the case's AI setting and its use against the caps, with a `progress` bar when a cap is set and an alert when runs are stopped (AI-011), and the last note. A part with nothing to say takes no room: a summary or suggestions that were never made are one button each. Also on it: an `alert` listing people and organisations that may be on a sanctions or PEP list, with the best match, why it is listed and its score, or saying that the screening failed or did not reach everyone, INV-006; the same for the reference datasets, without entities that were added from them, INV-011; an `alert` listing entities also in other cases, each linking to both networks, GRAPH-006; open merge suggestions as `alert` cards with Merge and Keep apart, GRAPH-003; a Summary card and a Suggested next steps card, each with an optional focus, the not checked mark, model and prompt version, and every point or suggestion with its cited facts linking to the entity in the graph or the notes; each suggestion has Run, or the status of the job started from it, M2.10 | `/cases/:id` | UI-013, CORE-010, AI-002/003/004/011, GRAPH-003/006, INV-006, INV-011 | M0 (AI parts M2), V (V10) |
| Evidence (near-duplicate badge and match list, M2; the tools that take an item, V7); one item also in a panel over any other screen (V5, §2). Shown as small pictures under a heading for each thing that came in, or as a list (V6b, §2) | `/cases/:id/evidence` | EVD-001/002/005/007/008, MV-014, UI-011 | M0 |
| Import data, from Evidence, from a file's details and from the empty graph: upload, the case's files that can be imported, and what was imported so far, each with Undo. A spreadsheet opens as a form beside its first rows. Left: what each row is about, one card for each thing and each link, with its type, the column behind each property and the columns that make rows speak of the same one. Right: the sheet, where each column says what it is used for; a click opens what else it can be used for and how it is written. What the file leaves open (day or month first, decimals, the country of phone numbers) is asked above in a "Needs you" card. The form starts from what was kept for these columns, else from their names; **Fill in with AI** replaces it with a model's proposal, with the AI mark and what to check, and **Undo change** goes back. Import is off until this form was previewed; the preview has counts by type, values left out with the reason, and the first entities. An entity stream needs no form | `/cases/:id/evidence/import?sha=` | GRAPH-008/009/010, AI-002 | Q |
| Jobs. **Show results** lists what the job found, results of one kind together: as the rows of one table (DNS records, places, ships) or as a card each (a registration, a page capture, a transcript). A column that no row has a value for is left out. A row or card links the evidence it rests on where the result names it, shows saved pictures from the case's own copy, and has **Show JSON** under it. What a model wrote has the not checked mark. An onion page and a captured site are text, never a link. A result of a kind without a view is listed by field name | `/cases/:id/jobs` | CORE-003/004/005, UI-002, UI-012 | M0, V (V8) |
| Adapter health | `/adapters` | CORE-012 | M0 |
| Settings | `/settings` | UI-005, AI-006, AI-011, NFR-008/009, GEO-003 (Maps) | M0 |
| Reverse search: start (pick, upload, paste or link an image or video) | `/cases/:id/reverse-search?images=` | MV-001, MV-006 | M1 |
| Reverse search: video workspace (keyframes job) and results (search job) | `/cases/:id/jobs/:jobId?crops=` | MV-001…009 | M1 |
| Overhead search: the heat layer on the map (switch to hide it, map layer choice), its scale, the best places as a list that moves the map, attribution, then the job itself | `/cases/:id/jobs/:jobId` | GEO-027 | W1 |
| Satellite pictures over time: two dates to compare with a divider to swipe or side by side, zoom, **Save comparison**; a saved comparison opens in the same view; a scene search lists its scenes to draw; then the job itself | `/cases/:id/jobs/:jobId` | GEO-005 | W1 |
| Recipes: Start in the entity panel and under **Recipes** in New job; the job's card lists the steps, each with its state in words and what it left out. A recipe that waits for frames has the needs you mark and opens the video workspace, where Search sends the picked frames and crops as the answer, with a switch to also open a geolocation | `/cases/:id/graph`, `/cases/:id/jobs`, `/cases/:id/jobs/:jobId` | CORE-013 | W2 |
| CAPTCHA hand-off | `/cases/:id/jobs/:jobId/handoff/:runId` | UI-003 | M1 |
| Graph: entity list, Cytoscape canvas (double-click expands), type, source and time filters, entity panel with values, statements and provenance, pivots with Run and how each last ended (UI-011), "In other cases" links (GRAPH-006), "Sanctions and PEP" (each match with score, topics, what speaks for and against it and its designations; "Not screened" with the command to run while no list is loaded; nothing for other kinds of entity, INV-006), "Reference datasets" (each match with score, facts, what speaks for and against it, its links with the pages of both ends, and "Add to case" or "Open in this case", INV-011), and `EntityResolution` (merge history with Undo, merge with another entity, split chosen statements off); `?root=` opens one entity's network, and `?ids=` draws up to 100 chosen entities and the links between them, without filters | `/cases/:id/graph?root=`, `?ids=` | GRAPH-002…007, INV-006, INV-011 | M2 |
| Explorer: one table over the graph, of one case or all. Beside it, counts by type, mark, source, case and any property added. A click on a count or on a value adds it as a filter, and Back undoes it, because the whole search is the page's address; the filters stand above as chips that can be turned round or removed. Columns follow the type searched for until others are chosen. Relationships are a list of their own, each named by what it joins. The name opens the entity panel beside the table (the counts give way on a window under 1280 px). With the rows chosen, or with all when none are: Follow links replaces the table with what they are linked to (at most 200 chosen rows), Open in graph (at most 100, in one case), Run a tool (at most 1,000 entities). The run dialog says how many runs in how many jobs, per case, and what is left out and why before anything starts; after a failure it says what didn't start and starts only that. Table or Map: the map draws the entities with coordinates of their own and says how many have none. Save set keeps the search, or the rows as a fixed list; Saved sets opens or deletes one. **How connected?** asks how the rows, or all, are linked (below). A search that names entities (one made by Follow links) can be saved with that place open: Saved sets then asks what to start from, and the entity panel lists it under **Searches from here** for what it takes (GRAPH-012) | `/explore`, `/cases/:id/explore` | GRAPH-011, GRAPH-007 | Q (Q2b) |
| Connections, "How are these connected?": two ends, each an entity, a saved set or a saved search from a chosen start; without a second one, how the entities of the first are linked with each other. Beside the list of chains, shortest first, all of them drawn from left to right; choosing a chain brings it out in the picture. Each link is a sentence said the way it runs ("Omar Roe directs Quay Ltd."), with who says so, when, and its evidence files; a match between cases says it is one, and its line is dashed. Copy takes a chain as text with the whole hashes. A thing in the middle can be left out ("Look again without"), and what connects too much and was gone round is listed with **Go through it**. A search that stopped early says how far it looked and never "none". Choices: how long, also longer ones, by which link, what counts as too many links, other cases or not. The question is the page's address. A name opens the entity panel under the picture. Opened from the entity panel (**Connected to…**; in the graph the other end is then picked there or in the list), from a set in the graph, from the Explorer and from the palette | `/cases/:id/graph/connections`, `/explore/connections` | GRAPH-012 | Q (Q3b) |
| Ask: a box for a question in plain words over the list of those asked before, each with how it stands. The box also stands on the case's overview and, in one row, over the Explorer. In a case that no hosted model may see it is off and says why. In a case, **Investigate…** beside Ask carries what is written to a new investigation and starts nothing | `/ask`, `/cases/:id/ask` | AI-015, AI-009 | Q (Q8b), V (V11) |
| Question: the answer, marked as not checked and with its model, each sentence with the entities, files and steps it rests on, one click away; what is missing when the cases hold no answer or only a part, and which cases were left out and why. It shows as plain text. Under it every step in words with what it found: its result, exactly what was asked and what the model was given, and where to open it: in the Explorer, on the map, in the graph, as chains, or on the page, timeline, search or file it is about. What was near a place opens on **What else was here?**, which looks in every case. **Run again** makes a step anew. A search is changed where it opens: the Explorer and the Connections screen then carry a bar with **Answer with this search** and **Back to the question**; the other steps have a form in place. A changed step says "Changed by you". Each of these, and **Ask further**, makes a new question; the ones that hang together are listed above the answer, and the old answer stays. Opened from a step, a search is held to the question's cases by a filter that can be seen and removed. While it is answered the steps come in one by one, with Stop. One that failed says why and what to do. The cost stands under the title | `/ask/:id`, `/cases/:id/ask/:id` | AI-015, AI-002 | Q (Q8b) |
| Investigations: a form to start one from a goal, a text of the case or both, with who reads it, that it costs money and that no lookup runs before a plan is approved; under it the case's investigations with how each stands. `goal` and `sha` in the address fill the form in and start nothing. In a case that no hosted model may see, or an archived one, it is off and says why. Geolocations of a picture aren't listed; they stay under Evidence and the workspace | `/cases/:id/investigations` | AI-009, GEO-026 | V (V11) |
| Investigation: watch and steer one case investigation (13 §4.8). On top its state in one sentence, minutes and dollars used of the budget with a way to change it, and Pause, Go on, Stop and Close. Left the goal and the approved plan with how far each step is. In the middle a plan that waits: what each step would send in full, what stays on the machine, what leaves a trace outside and which private values go with it, a box to leave each step out, approve, or send back with a note. Then what it asks about tools, then the run, newest first: what the agent said, its findings with the words they rest on and Accept or Reject, and its lookups folded into one line that opens. **Findings only** hides the rest. Accepting a link says what it accepts with it. What was decided on stays listed until the page is left. A place is confirmed here, since there is no picture to compare. At the bottom a note the agent reads before its next step; a change of plan is such a note. Right what left the machine (the model, each service with what it was asked, whether a file of the case went out), as far as the trail and the cost ledger hold it, and what isn't allowed. Under 1024 px the columns stack, the run first | `/cases/:id/investigations/:id` | AI-009, GEO-026, AI-002 | V (V11) |
| One thing across cases: a person, company or other thing in every case that knows it, on a page of its own because it belongs to none of them. Header: its name, its type, how many cases, **Look back to** a date, **Links in the Explorer**. Left: every value, with a line for each case that says it (source, confidence below 100%, since when, evidence); values that can't all be right come first and stand side by side, with a triangle, because nothing has to be done; its links, grouped by what the other end is to it; pictures and videos, then other files that something about it cites; a map of what has coordinates, itself or one link away. Right: the cases it is known in and why they count as one, **Same as…** and **Not the same** with a reason, what the operator said before with **Take back**; the notes, and a new one in a case of choice; recipes and pivots in a case of choice. Looking back, a bar says that this is what the cases held by then, what changed since comes first, and everything that would run or write is gone. Media and places follow what it was linked to then, with today's files and coordinates. Opened by **See across cases** in the entity panel (graph and Explorer), from a search hit, and from the palette | `/entities/:id?at=` | GRAPH-013, GRAPH-007 | Q (Q4b) |
| AI proposals, beside their source. Left: the proposals by the item they were read from, each with its mark and how many are left; one that was decided keeps its place. Middle: the source of the chosen value, a text with the passage marked and the name of every other proposal underlined (a click leads to it), or the picture with the quote; under a text the pictures of the same page. It follows the value, because a case investigation can quote several files. Right: the values with a tick, Edit and the file each is from, then Accept (A), Reject (R), Skip (J) and Accept all left from this source (Shift A). Undo (Z) takes back the last decision, or the chosen one's; when it can't, the reason stands beside it. A and R wait for a moment on a new proposal, so that a double press doesn't decide the next one unread. Sources done on an earlier visit are behind "Show n decided earlier". Below 1024 px the source is under the values. Extract entities sits on text evidence and on notes | `/cases/:id/proposals` | AI-001/002, UI-014 | M2, V9 |
| Search: one query over notes, OCR text, transcripts, page text and job results; case and kind filters; hits link to the note, evidence item (in the panel, §2) or job | `/search?q=&case=&kind=` | CORE-007 | M2 |
| Geolocate workspace, console density, outside the case layout so the panes get the full width: header (case and evidence links, status, Close or Reopen), then the agent bar (mode switch, Run or Continue, Next round, Pause, Stop, what the agent does or waits for in one sentence, budget used with Edit budget, the case's AI use and AI policy), then three panes with keyboard-resizable dividers. Media: the subject with clue boxes with their marks (§6), draw or type a box to add a clue, the clue list with Accept and Reject. Map: candidates with their marks and uncertainty circle, the areas clues rule in or out, switchable layers for the candidate space (grey), OpenStreetMap hits (teal), the sun (amber) and street-level views (foreground), **Add candidate** and **Draw area** whose forms a map click fills in, and below it the ranked shortlist beside what was ruled out, each candidate with its score breakdown, clues, Confirm location and Reject, and **Check side by side** above it. Trail: the one-time outside-tools question with what each waiting call sends, the question about calls that would send private details of the case (each named, **Send it** per call, **Go on without them**), every step headed by its round, oldest first, with evidence thumbnails, and a note for the next round. A place with clues is confirmed on the check screen (next row); one without opens a dialog that marks what was compared, picks the reference and saves the verification bundle ([13 §11](13-geolocation.md#11-ui-the-geolocate-workspace-ui-006)) | `/cases/:id/geolocate/:investigationId` | UI-006, GEO-010…019 | MG |
| Check a location: "Is this South Quay?" with the shortlist as tabs, then the subject and a reference side by side, as large as fits above one row of clues on a laptop. Each clue has a number, a white box on both pictures (the ring colour while it is selected) and a card with a pair of close-ups and three buttons: Same (success), Different (destructive), Can't tell (grey). Dragging on a picture draws the selected clue. The agent's reasoning is a closed button under the cards. A bar that stays in view holds the accuracy, a note, the count of marks, Not this place and Confirm, which works once every clue is marked. Keys: 1, 2, 3 mark and go on to the next clue, left and right choose one, Esc goes back ([13 §11.3](13-geolocation.md#113-the-check-screen-v4a)) | `/cases/:id/geolocate/:investigationId/check?candidate=` | UI-008, GEO-012 | V |
| Case map: the map beside a list of what is on it. Confirmed geolocations (the checked mark, from `HdGeolocation` entities, linking to the investigation and the graph) and GPS in file metadata (accent colour, labelled as the file's own claim, linking to the evidence item), plus the case's geolocation investigations (MG.8a), and the news reports of conflict events its `geo_gdelt` jobs found, one dot per place sized by the number of reports, with a switch and a note that nobody checked them (W3.6). The case's areas, its watched aircraft and ships with their tracks and those around them, each kind with a switch, whether the collector runs, and forms to watch an aircraft or a ship and to draw or type an area; one picked on the map can be watched from there. The watched places (Q10b) with their squares on the map, what the last picture of each came to and a link to its before and after; **Watch this place** opens a form on the selected place, or on a click on the map: name, middle, size, how often, and what a comparison may cost. It says what is missing when a tool is off or the case uses no AI. The bell in an area's row says whether alerts are on and opens their form: aircraft, ships, only the watched ones or every one, what to tell (enters, leaves, goes dark after, loiters for) and how important it is (W3.7). Under the map the time bar: **Now**, or 24 hours, 7 days, 30 days or chosen dates with a slider, play, and lanes that show when there is something to see. What can't be from the chosen time leaves the map and stays in the list with a note (W3.5, ships W3.9; rules in [13 §11.1](13-geolocation.md)) | `/cases/:id/map` | GEO-001, GEO-002, GEO-003, GEO-006, GEO-031, GEO-007 | MG / W3 |
| What else was here?: a place with a distance and a window of at most 28 days on top, the place also by a click on the map. Under it the map (the circle asked about; a dot per hit, hollow when it was perhaps not there or not then; a dashed circle for how exact a position is) beside the list by time, the undated last, with a switch per kind and a count of what is switched off. A chosen hit opens in the list: how exact its place and time are, its visits, what the source says, its page and evidence, and **Add to the case**, or that the case has it. Then who stayed near whom, and every source with how it did, twice: what Heimdall holds, which shows at once and asks nobody, and the outside sources after **Ask outside sources**. Failed and incomplete ones are in the destructive colour, and an empty list says when a source failed. A satellite picture is only in the list, as it covers the place. The question is the page's address. Opened by "What else was here?" on a confirmed location (case map, geolocation workspace), a file's GPS position, a place in the graph, an incident and any empty point of the case map, with the time known there; a time that isn't known is left to the operator. A finished search opens from its job | `/cases/:id/map/nearby?at=&km=&from=&to=&job=` | GEO-030, GEO-003 | Q (Q5e) |
| Code: a notice that what is typed leaves the computer, then what is missing (no helper, not running, too old) or the terminal of the session, in the theme's colours and with a border instead of a frame of its own. New session or Stop is in the header. A link or text the program offers appears as a card with a button, because a page in the terminal can't open or copy anything itself. Under it the sessions on this computer with their size, Go on, Free build files and Delete, and Remove Claude's sign-in. **Fix this tool** on a failed run opens it with a drafted prompt to read and change; Put in the terminal doesn't send it | `/code?job=&run=` | AI-016 | K |
| Review of a session's changes, from Review changes in its row, in one column in the order it is read: what isn't committed, what keeps the change from being sent, its size, **Look closely at these** (each marked area in words, what to look for there, and links to its files), the checks with each step's result and the end of its output, the diff of every file with line numbers and with characters that don't show made visible, and last the pull request: title and text drafted from the commits, a box to tick after reading, and a button that asks once more and names the repository. It is read once and stays as it is; **Look again** reads the session anew. After sending, a link to the pull request, or to GitHub's page for opening it | `/code/:sessionId` | AI-016 | K |
| Command palette | everywhere (§2) | UI-004 | any (X.1) |
| An error while a screen draws: a card in that screen's place with Try again, which reads its data afresh; the rail, and a case's tabs, keep working (`components/screen-error.tsx`, the router's default) | every route | UI-009 | V |
| Monitors: first the alerts, new ones or all, each with its title, importance, time and case, what is new or changed (a changed field with its old and new value; web pages open in a new tab), the reason when a monitor stopped, the damaged files of an integrity alert with their cases, who did what, when and where in an area (GEO-007, with a link to the case's map), and Mark as seen. Under them what is being watched: tool and input, case, interval, last and next check, how much it knows, and Check now, Pause or Resume, Delete, and Show what it found: everything it raised, also what was no alert to see, such as a new satellite picture on which nothing changed (GEO-031). A monitor that stopped by itself carries the amber mark (§6), one the operator paused doesn't. New monitor asks for a name, case, tool (only those that can be watched and are on, with what it will report), the tool's own input, an interval and how important its alerts are. For a tool that finds photos and videos (followed channels, CORE-015) it also asks what happens to new ones (only saved unless another choice is made, with what a search sends out), and the monitor's row shows that choice, which can be changed there, and how many wait to be searched. Last the **rules** (CORE-016): what each listens to and starts in one sentence, on or off, what it used of today's limits, and Turn on or off, Change, What it did (each alert it looked at, with the work it started and how that stands, or why there is none) and Delete. A rule is made with **When this happens again…** on an alert, here or in Waiting for you, or **Add a rule** on a monitor. The form asks what it looks at, which recipe to start or the geolocation agent (only on a monitor that finds photos, with the photo the last alert would have given), where each text field comes from, with the value the last alert would have given, which search engines a video's frames may go to, and the three limits. It is saved switched off. An alert says what the rules did with it. `?rule=` brings one into view: work a rule started names it with that link, on its job, its investigation and in Waiting for you | `/monitors` | CORE-008, CORE-009, CORE-015, CORE-016, EVD-005, GEO-007 | W3, Q |
| Notes, empty states | — | CORE-010 | Not designed yet |
| Timeline: the case's images and videos on one time axis, sorted by best estimate. Each row has the estimate in words, its trust, a warning when a date doesn't fit, and a lane with the possible time as a band and a mark per claim. Trust is how filled a mark is (full, half, hollow); a claim that was set aside is a grey diamond. A row opens to every claim with its source, the reason for its trust, conflicts, and links to the evidence, job, geolocation or page. Under them, **Where it was posted** lists the copies the case knows, earliest verified date first, each with its account, what is doubtful about it (not verified, may be earlier) and **Add account to graph** ([03 §9](03-data-model.md#9-copies-and-who-posted-them-first), INV-010). The axis follows all media or only the open items; dates far outside it are an arrow at the edge ([03 §7](03-data-model.md#7-time-claims)) | `/cases/:id/timeline` | MV-018 | W1 |
| Incidents: the case's events beside the one that is open, with its images and videos numbered as the timeline sorts them. On top, in words, how many are located and how far apart, and whether all can be from one moment. Then the map: a numbered marker (success colour) per confirmed location with its accuracy circle; markers that would hide each other become one ("1, 3"), and clicking it goes through its items. Then the Timeline tab's rows on one axis, each with its number, its confirmed location or **Geolocate**, a warning naming the items it can't share a moment with, and Remove; the last lane is the time possible for all of them. A marker and a row select each other. **New incident** and **Add media** pick from the case's images and videos ([03 §8](03-data-model.md#8-incidents)) | `/cases/:id/incidents?event=` | MV-019 | W1 |
| Dossiers: the case's documents, last changed first, with New dossier | `/cases/:id/dossiers` | CORE-017 | Q9b |
| Dossier editor: one sheet of blocks in reading order. Text reads as in the report and turns into what was typed when clicked; "/" at the start of a line opens a menu to put a block in there, or a heading or list. Every other block shows what the case has now, asked for one by one, with its heading or caption written in place. Its tools (open where it comes from, change, up, down, add below, remove with Undo, a handle to drag) stand at its corner on hover and focus, always on a touch screen; everything but dragging works from the keyboard, and a move keeps the focus and is read out. What changed since a block was put in stands above it with "Mark as seen", and the page counts such blocks. It saves itself a moment after the last change and says so; a block that can't be saved or exported says why where it stands, and a dossier saved from another tab asks which of the two stays. Export asks which files go along; the exports made are listed below. Read only in an archived case. **Add to dossier** stands on the entity panel, the Explorer, a case's Connections, evidence, the timeline and the case map | `/cases/:id/dossiers/:dossierId` | CORE-017, CORE-011 | Q9b |
| Report: a form (title, opening text, and for entities, evidence files and notes a choice of all, some or, where it makes sense, none; "Choose" opens a filterable tick list), the narrative (Draft with AI with an optional focus, the draft with its sources and the AI mark, "Edit and use" to take it over as text to change; what the text cites is listed under it), then the reports made so far with live progress, what each holds, Download report, Download ZIP and, when there is one, Download time stamp. An archived case shows only the list ([05 §7](05-evidence-spec.md)) | `/cases/:id/report` | CORE-011, AI-003 | W1 (W1.1, W1.2) |

Settings shows only whether each API key is set; values never reach the UI (NFR-008). The Anthropic key can be entered there in a password field: after saving, Settings shows only its last 4 characters, with Replace and Remove ([ADR-0028](adr/0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)). Under it, Other AI providers has two lists. APIs billed by use (AI-017, [ADR-0074](adr/0074-other-ai-companies-apis-in-place-of-the-claude-api.md)) takes a key, then a model with whether it reads pictures, whether it listens to sound (AI-018, only where the connection carries sound; elsewhere a line says that speech is written down on this computer) and its price, filled in where the provider's list says so. Your subscriptions (AI-014, [ADR-0060](adr/0060-coding-subscriptions-in-place-of-the-claude-api.md)) lists each plan with the provider's own words and a mark for where it stands; a key can only be saved after a switch accepts them, unless the provider clearly allows this use. A plan that runs on the operator's computer says what the local helper still needs, then shows the address to open with the code to type there or a field for the one to bring back. The chosen provider's name replaces "Claude API" in each case's AI choice, with a link to the provider's usage page. Then Spend caps (AI-011) shows today's AI use and takes the caps per case and per day, in tokens or US dollars, and the hosted model's price per million tokens; an empty field means no cap. AI assistants (CORE-014) has the switch for the MCP server, the tokens with what each may do and when it was last used, Revoke after a question, and a form for a new one; the token shows once, with the command that connects Claude Code.

Number plates (UI-015) is a section of its own: a country filter, then each service with its countries, what it returns, what it costs, a link to get a key, and Add key, Replace and Remove as for the Anthropic key. When an investigation has read a number plate, a strip above its work shows the plate and its country with Look it up, which names the services it sends the plate to. Without a key for any service of that country it says which keys would do and links to this section. It asks for the country when the clue doesn't say, and for the state where plates need one; a plate with an unread character can't be looked up.

## 9. Writing

- Name things by what the operator does, not by internals: "Certificate search", not `ti_crtsh`. Screens name a tool by its title from the tool list (`features/adapters/tool-titles.ts`). The ID stays on Adapter health and may show in console density.
- A waiting investigation says what it waits for: "Ready to check", "Round ready to check", "Needs an answer", "Out of budget", "Paused" or "Round failed" (`statusText` in `features/geolocate/model.ts`).
- Buttons say what happens ("Capture page", "Resume job"), and the result uses the same verb.
- Errors say what happened and what to do: "Blocked: the site answered with a challenge page. Blocked runs are not retried automatically." with a Retry button. No apologies.
- Empty states invite the next action ("No evidence yet. Upload a file or capture a page.").

## 10. Quality floor

- Text contrast ≥ 4.5:1 in both themes (the tokens above meet this for body and muted text on `card` and `background`).
- Visible focus ring (`ring` token) on every interactive element; full keyboard operation.
- Real `button`, `a`, `input` and `label` elements. Icon-only buttons have `aria-label`.
- Respect `prefers-reduced-motion`. Motion only answers an action (opening, expanding, confirming). The one exception is the logo's light (§2).
- No network requests to third parties from the UI: fonts, icons and images are bundled or served by the API ([06-security-opsec.md](06-security-opsec.md)).
