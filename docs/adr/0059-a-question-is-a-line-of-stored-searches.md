# 0059 — A question is answered by stored searches, and a changed one makes a copy

- **Status:** Accepted (card Q8a, 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** AI-015; AI-006, AI-011, AI-013, EVD-007, GRAPH-011 to GRAPH-013, NFR-008

## Context
The operator asks "who owns the boat that Anna was on?" and should get an answer they can check. The parts are there: one typed query (Q2a), chains (Q3a), one thing across cases (Q4a), the timeline, a stored conversation with tools (U1a, [ADR-0048](0048-one-continuous-investigator.md)), and the rule that text from outside reaches a model only as quotes ([ADR-0050](0050-text-from-outside-is-quoted-and-calls-are-checked.md)).

Open were: where a question lives, since a job belongs to one case and a question can span all; what it means to change a step of a conversation that can only be added to, because the provider signs the model's reasoning; and how to keep a fluent answer from saying more than the searches showed.

## Decision
- **A question is a row of its own, not a job.** `core.question*` holds it with its steps and its conversation. The `ai` worker takes the ones that wait, as many at once as two, shows that it is alive, and hands back what it couldn't end; another takes over after a minute of silence. What to do next is read from the stored conversation, so a restart, a changed step and a further question need no code of their own.
- **A step's input is the API's own request.** `find` stores the body of `POST /api/explore`, `count` that of `/counts`, and so on. So a step opens in the Explorer as it is, and the operator changes it there. The model writes the query as JSON in a text, because the providers' strict schemas can't express a query that nests; it is checked by the same code as the route's, and the error says what would work.
- **A question that ended is never changed.** To change a step or run it again makes a new question that begins with a copy of the conversation up to that step. The other searches of the same turn keep their results, and everything later is dropped and asked of the model anew. The model is told that the operator changed the search. A further question is the same with the whole conversation. Each copy stands on its own, so any of them can be deleted.
- **The tools only read.** Each runs in a read-only snapshot with a time limit, and none contacts anything. There is no tool that starts a job, writes to the graph or changes a setting, so the worst that planted text can do here is spoil an answer.
- **The scope is a wall under the tools.** The cases a question may use are given to every query as its scope, whatever the query says. A case outside it answers as one that doesn't exist. Only cases with the policy `hosted` are in it. The ones left out are recorded for each question and named to the operator; the model gets their number.
- **The policy is read again before every call.** A case that is closed meanwhile ends the questions that hold something of it, and those can't be continued.
- **Text of files goes through a reader without tools**, which picks quotes that code then finds in the file word for word. Names, titles and values of the graph go to the model as data. The operator's notes are shown.
- **An answer is a list of sentences, each with what it rests on.** It is given with a tool, not as text. Code checks that everything cited was shown in this conversation and still exists. A sentence without such a source is sent back once, then taken out, and the number taken out is kept. `not_held` is a full answer: it says what the cases don't hold, and cites the searches that found nothing.
- **Limits.** 16 turns, 30 searches and 10 minutes a question, and the caps of the ledger (AI-011). A question about one case counts against that case's cap. One across cases belongs to none, so only the caps per day hold it. `ai_usage.question_id` says what each question cost.
- **A deleted file takes along what was read of it** (EVD-007). A trigger empties every question that read it, also one that is being answered. A deleted case takes the questions that hold something of it.
- **The crate is in layer 6**, where the card said 5. `heimdall-nearby` (Q5d) is in layer 5, and what else was at a place is one of the searches. One layer up, the crate calls it directly.

## Alternatives considered
- **A job in a case.** It would give progress and cancelling for free. A question across cases would need a case it doesn't belong to, and its result would leave with that case's export.
- **Change the step in place and continue.** The old answer would be gone, and with it the comparison. The provider also refuses a history whose earlier messages changed.
- **Run the later steps again as they were, without the model.** The later searches use ids that the earlier ones found. With another result they are the wrong searches.
- **Let the model write SQL.** No scope, no limits and no form the operator can open.
- **Give the model the MCP server's tools** ([ADR-0040](0040-an-mcp-server-inside-the-api.md)). They can start jobs, show file text as it is, and answer in a form made for an assistant.
- **Ask a second model whether each sentence follows from its source.** It costs as much as the answer and errs in the same way. The operator opens the source instead.
- **Leave out the local-only cases without a word.** "Nothing found" would then be wrong and look right.

## Consequences
- That a source was shown is checked. That the sentence follows from it isn't. The screen (Q8b) should make opening a source one click.
- A local model can't hold a conversation with tools yet, and neither can a coding subscription ([ADR-0060](0060-coding-subscriptions-in-place-of-the-claude-api.md)). With either, a question fails with `NotConfigured`, and a `local_only` case can't be asked at all.
- A step opened in the Explorer isn't held to the question's cases. It can show rows of a case that was left out, to the operator only.
- A changed step can't use a saved set, because a set can change and can hold ids of other cases.
- The results of runs aren't searched by their text. What earlier runs found about a place comes with `nearby`; the rest is entities, files, notes and the timeline. The collector's positions belong to no case, so any question may use them.
- Deleting a question deletes its conversation. The ledger keeps what it cost.
- A new search is one `ReadTool` and one line in `heimdall_ask::tools::TOOLS`.
