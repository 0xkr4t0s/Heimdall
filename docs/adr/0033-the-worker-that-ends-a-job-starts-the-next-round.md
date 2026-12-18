# 0033 — The worker that ends an investigation's job starts the next round

- **Status:** Accepted (merged 2026-12-18)
- **Date:** 2026-12-18
- **Related requirements:** GEO-011, GEO-014 (CORE-005, AUD-001)

## Context
ADR-0030 made one agent round one adapter run, and each tool call a job of its own. It left open who turns a round's tool calls into jobs, and who starts the next round when those jobs finish. On autopilot (the default) nobody is at the screen, so something in the backend has to move an investigation along, and it has to hold when a worker dies mid-round, when a run is retried, and when two tool jobs of one round finish in the same moment on two workers.

Three more facts shape the answer:
- Jobs had no link to an investigation. The runner knew a job's case, not that a job was round 3 of an investigation or one of its tool calls.
- An investigation can wait for a long time: for the operator to allow outside tools, to raise a budget, or to press Next round in step mode. Nothing should hold a worker slot while it waits.
- The audit log is one hash chain, so every audited write takes one global lock. Anything that locks an investigation, then cancels jobs, then audits has to do it in an order that no other transaction reverses.

## Decision
- **The state of the loop lives on the investigation**, in `geoint.investigation.agent` (jsonb, migration `0012`): the round number, the phase (`idle`, `round`, `tools`), the round's job, the calls that haven't finished, why it waits, and the outside-tool decision. Jobs get a nullable `investigation_id` (same migration), set only for the jobs the runtime starts: one `geolocate_round` job per round and one `geolocate_tool` job per tool call. They are ordinary jobs in every other way.
- **One function moves it: `AgentRuntime.advance(investigation_id)`** (`heimdall/jobs/agent.py`). It opens a transaction, locks the investigation row, reads the state and the jobs fresh, and does whatever is due: records the results of finished calls as `tool_result` steps, starts calls that may start, and, when every call of the round has its result, queues the next round or sets the wait. It is idempotent: when nothing is due it does nothing.
- **Whoever sees a change calls it.**
  1. **The worker that ends a job** of an investigation calls `advance` right after it commits the job's final status. This is the normal path, and it is why the next round starts within moments of the last tool job, with no polling delay.
  2. **The API** calls the runtime when the operator acts (run, next round, pause, resume, cancel, allow, withdraw), and after changes that concern it (the investigation closed or confirmed, a job of it cancelled before it started).
  3. **A sweep** on the `ai` worker calls `advance` for every investigation that is `running` or has a round or tool calls in flight, at start-up and once a minute. It repairs what a crashed worker left: a job that ended, or an investigation that was closed, with nobody there to call `advance`.
- **A round only says what it wants** (`ctx.geoint.finish_round(tool_calls, done)`); nothing is started inside the round's run. The runtime starts the calls once the round's job has ended successfully. A retried run that asks again replaces what it asked the first time, so a retry can't double the calls.
- **Counting is the runtime's.** It adds to `used.rounds` when it queues a round and to `used.tool_calls` when it starts a call's job, in the same transaction, and checks the budget at those two points. Rounds report only the tokens they spent.
- **One lock order everywhere:** investigation row, job rows, run rows, then the audit log's lock. Transactions that cancel jobs lock them before their first audit entry, and the runner now locks a run's job before the run. Job and run rows are locked `FOR NO KEY UPDATE`: a run that captures evidence holds the audit lock while it inserts an event that refers to its job, and a full `FOR UPDATE` on the job would make that insert wait for a transaction that is itself waiting for the audit lock.
- **Jobs are enqueued after the commit.** If the process dies between the commit and the enqueue, the run is still `queued` in the database and the workers' start-up recovery (ADR-0006) enqueues it; the investigation's state already names the job, so no second one is created.

## Alternatives considered
- **A poller only** (a periodic task that looks at running investigations): simplest, and safe, but the loop would idle for up to the polling interval after every round and every tool job, several times per round. Kept as the repair path, not the main one.
- **The API process listens for job events** (Redis pub/sub) and starts rounds: the API would become a background worker, events are lost while it restarts, and with more than one API process each would react. The API also doesn't enqueue on its own behalf anywhere else.
- **The round's own run waits for its tool jobs and loops** (one long run per investigation, or a round that blocks on its tools): a run that waits holds a slot of the `ai` queue and its timeout, a worker restart loses the whole round, and tool calls made from inside a run would bypass the job path (ADR-0030 rejected the single long job for the same reasons).
- **A database trigger or `LISTEN/NOTIFY`** on job status: moves workflow rules into SQL, and a listener has the same lost-event problem as pub/sub.
- **The link on the step only** (`step.job_id`, no column on the job): enough to draw the trail, but the runner would need a query over steps for every job that ends to learn whether to call `advance`, and "which jobs belong to this investigation" would be a join through jsonb-described steps. One nullable, indexed column is cheaper and lets job lists filter by investigation.

## Consequences
- An investigation survives worker restarts at any point, and any number of workers can finish its jobs at once. The integration tests hammer `advance` and the sweep while a round runs and assert one job per round and one result per call.
- A new step kind, `runtime`, records what the runtime decided (waiting and why, a failed round, a stop), so the trail explains every pause without reading logs.
- The `ai` worker gains a once-a-minute cron task. With no running investigation it is one indexed query.
- `ai_geolocate` (MG.7b) only has to be an adapter with input `{investigation_id, round}` that ends each round with `finish_round`. `demo_geolocate` plays a script through the same contract, for tests and for driving the workspace without a model.
- `advance` runs in the worker that ended the job, so a failure in it is logged and left for the sweep rather than failing the job that triggered it.
- Operator actions on the agent and the worker's `advance` contend for one row lock per investigation. They are short transactions, and jobs of one investigation are few.
