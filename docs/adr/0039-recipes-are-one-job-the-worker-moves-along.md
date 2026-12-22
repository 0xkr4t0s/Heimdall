# 0039 — A recipe is one job, and the worker that ends a step starts the next

- **Status:** Accepted (card W2.4)
- **Date:** 2026-12-22
- **Related requirements:** CORE-013, CORE-003, CORE-004, CORE-005, AI-009, UI-007

## Context
A recipe chains adapter runs: `domain_pivot` can only look up subdomains once the certificates are in, `new_video` can only search frames once somebody has picked them. Until now a job's runs were all made when it was created, and the UI did the chaining: it tagged plain jobs with a recipe's name and started the next one itself. That needs an open page, can't be used by the investigation agent (AI-009) or a scheduled task, and leaves the parts of one piece of work as separate jobs.

The geolocation agent already moves from round to round without an open page ([ADR-0033](0033-the-worker-that-ends-a-job-starts-the-next-round.md)). Its rounds are separate jobs tied together by the investigation. A recipe has nothing outside the job to tie its steps together.

## Decision
- **One recipe is one job, and its runs are added step by step.** The card's own test asks for it, and progress, cancel, results, fusion and the event stream already work per job. The job is `running` until its last step has ended, also while it waits for the operator; then its status comes from its runs, as ever.
- **The state is on the job**: `jobs.job.recipe_state` (migration `0016`), with the phase, the input, each step with its runs and notes, and the open question.
- **The transaction that ends a job's last run adds the next step.** The runner calls a `RecipeHook` under the job's row lock, before it works out the job's status. Either the run's end and the next step's runs are both committed or neither is, so there is no moment at which a crash strands a chain, and nothing has to look for stranded ones. Of two runs that end together, the later one takes the step.
- **Steps run one after another.** A step begins when every run of the job has ended, thumbnail runs included.
- **A recipe is a pure function.** `plan(step, what was found so far)` answers with runs, a question, a choice, an investigation to open, or nothing to do and why. The engine alone writes to the database, and every run it makes passes the same checks as one of `POST /jobs`: the tool is on, its input is valid, and the case allows noisy actions.
- **Tools are named by adapter name or by a prefix** (`revimg_*`, `ti_ip_*`), and a value goes into the field the adapter's own manifest names for it (`[pivot]`). An adapter added later joins the step without a change to the recipe. A tool that is off is left out, and the step's notes say so.
- **Waiting holds nothing.** A question ends the walk with the phase `waiting` and a `waiting_for_input` event; no run is in flight and no worker is held. The answer goes to `POST /jobs/{job_id}/recipe/answer`, which moves the chain on under the same lock. It has no deadline.
- **A chain does what it still can.** A failed step doesn't end it: the next one plans with what was found. A cancel ends it, as `cancelled`. An archived case ends it with the rest skipped. A fault in the recipe itself ends it as `failed`, and the runs keep what they found.
- **`new_video` can run unattended** (`frames: auto` takes frames spread over the video), for channel archiving (W3.8). Asked to geolocate, it opens the investigation and leaves starting the agent to the operator, because that spends AI budget.

## Alternatives considered
- **One job per step, tied by a recipe run id**, as the agent's rounds are: a second object with its own status, cancel, event stream and list, and results spread over jobs that every reader would have to put together again.
- **A table of steps**: the steps are always read and written together with their job and never queried on their own.
- **A sweep that looks for jobs whose step has ended**: it adds a delay and a second way for a step to start. The transaction leaves nothing for it to find.
- **Recipes as data** (a list of adapters per step in TOML): the three first recipes already need code between their steps (which names, how many, when to ask), so the format would grow into a language.

## Consequences
- The next step is planned inside the transaction that ends a run, so a plan must be quick. It reads the job's results from Postgres and asks no source.
- A job holds at most 100 runs over all its steps. A recipe that finds more says what it left out.
- `partial` is the ordinary end of a recipe in which one source failed.
- A step can't start while another branch still runs. Recipes that need parallel branches would need this decision reopened.
- The jobs the UI tags `reverse_video_search` and `reverse_image_search` stay as they are.
