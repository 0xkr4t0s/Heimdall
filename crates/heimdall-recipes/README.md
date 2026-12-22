# heimdall-recipes

Server-side recipes (card W2.4, CORE-013): named chains of adapter runs, each run as one job whose steps are added as the one before them ends ([ADR-0039](../../docs/adr/0039-recipes-are-one-job-the-worker-moves-along.md)). Layer 5.

| Module | Holds |
|--------|-------|
| `recipe` | The `Recipe` trait, what a step can go by (`Seen`) and what it can do (`Plan`). Pure |
| `domain_pivot`, `username_sweep`, `new_video`, `site_watch` | The recipes. Pure |
| `engine` | `Recipes`: `stage`/`start` a recipe, `answer` a waiting one, and the `RecipeHook` the runner calls when a job's last run ends |
| `routes` | `router()`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

The state's types (`RecipeState`, `Step`, `Question`) and the hook are in `heimdall_jobs::recipe`, because the runner and the job routes read them. `heimdall-worker` passes `Recipes` in `runner::Deps::recipes`; a process without it uses `NoRecipes`.

## Starting one from code

`Recipes::stage` takes a `Start { case_id, recipe, input, actor, investigation_id }` and writes in the caller's transaction, as `heimdall_jobs::service::stage_job` does; `start` also commits and launches. With `investigation_id` the job belongs to that geolocation investigation, whose runtime hears when it ends. Unattended callers start `new_video` with `frames: "auto"`, or it waits for the operator.

## Rules a recipe keeps

- `plan` is a pure function of the input, the steps so far and the job's results of the kinds in `reads()`. It runs inside the transaction that ended a run, so it must be quick.
- A result can be there twice (a run that was retried), so values go through `unique`.
- A tool is an adapter name, or a prefix ending in `*`. With a prefix, hand the value over with `Want::pivot`: the engine puts it into the field that adapter's manifest names. A new prefix needs its name for the operator in `engine::missing`.
- Say what a step leaves out: `note` on `Plan::Run`, the reason in `Plan::Skip`. The engine adds the tools that are off, refused the input, are noisy in a case that doesn't allow it, or found no room.
- What earlier jobs of the same recipe found is in `Seen::earlier`, for a recipe that asks for it with `earlier()`: one result kind, of the jobs in the case whose input was the same in the fields it names. `site_watch` finds the last clear picture there.
- A step never repeats a run the job already has with the same adapter and input.

## Adding one

A module with a type that implements `Recipe`, its line in `RECIPES`, and its title in `frontend/src/features/recipes/model.ts`. `tests/routes.rs` then holds its form (`input_schema`) and its `check` to each other; add an example input there. No route, table or worker change is needed.

## Tests

On the test Postgres and Redis. `tests/chains.rs` runs the recipes on stand-in adapters (`tests/common`), `tests/domain_pivot.rs` runs the card's own test on the real `ti_dns`, `ti_rdap` and `ti_crtsh` against scripted servers, and `tests/routes.rs` holds every answer to `data/openapi.json`.
