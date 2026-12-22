# 0058 — A rule starts once per alert, within its own limits

- **Status:** Accepted (built by card Q7a; photos added by card Q7c, 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** CORE-016; uses CORE-009, CORE-013, AI-009, AI-011, AI-013; used by GEO-031

## Context
A monitor tells the operator that something is new. What the operator does next is often the same each time: look the new domain up, place the new picture. A rule does it for them, while nobody watches. Four things can go wrong then that can't when a person presses the button:
- It runs too often, or costs too much. An alert can come every 15 minutes for months.
- It feeds itself: what a rule starts finds something, which raises an alert, which starts a rule.
- Its values come from outside. The title and address in an alert are written by whoever made the page.
- It fails quietly, and the operator believes that it works.

## Decision
- **A rule belongs to a case** and names a kind of alert, optionally one monitor, which changes it looks at (new, changed, gone), what to start, and where each field comes from. It is made switched off. Turning it on makes it listen from that moment: what was raised before starts nothing, and neither does an alert older than a day.
- **It can listen to alerts that say what changed.** Today that is the kind `changes`, which every monitor raises; a later kind (areas, W3.7) is added to `LISTENS_TO`. An alert about a rule is never one of them.
- **Once per alert is a unique key, not a check.** Every pair of rule and alert ends as one row of `rule_start` (`started`, `skipped`, `limit` or `failed`), written in the transaction that writes the job and holds the rule's lock. A crash leaves both or neither. An alert that names several new things starts the rule on the first that has every value it needs, and the row says how many were left out.
- **Three limits, all required:** what one start may spend on hosted AI, starts a day, and an amount a day. A day is a UTC day, as for the caps of AI-011. A running start counts at the most it may still spend, one that has ended at what it did spend. What is over a limit isn't made up for later: by then it is no longer new.
- **The budget is held where money is spent.** A recipe's job carries `max_cost_micros`, which the spend ledger reads before each hosted call. The agent's investigation gets its amount as the budget of AI-012, which now also bounds an investigation that runs in rounds. A model without a price is refused in both, because its cost can't be counted.
- **An alert remembers whose work raised it.** `alerts::raise` looks its payload's `job_id` up among the starts, by the job and by the investigation the job belongs to, and marks the alert. A marked alert starts nothing, for any rule.
- **Values come from a closed list**: title, address, its host, evidence hash, a saved photo (`photo_sha256`), the fields that identify or are watched in the result (`values.<field>`), and the monitor's own input (`input.<field>`). They must be text, and the recipe and its tools check them as they check what an operator types.
- **What sends case media out is named in the rule.** Without a rule the operator picks the frames of a new video and sees where they go. A rule on `new_video` therefore has to list its search engines; the recipe's own default, every engine that is on, isn't taken.
- **A photo is placed once per case.** An alert of a followed channel names the saved photos of each post, and `photo_sha256` is the first of them that no rule of the case has started the agent on, whatever came of that. Channels repost, and the same photo again would only cost again. An alert with nothing but such photos starts nothing, and the start says why. The operator can still start the agent on it by hand.
- **The agent gets the hash of a picture or video of the case, and nothing else.** The investigation's title is the rule's name. No text of the alert goes into a title or a note, because the model reads those as the operator's words (ADR-0050). Its outside tools and private values wait for the operator as ever, and its trail says that a rule opened and started it.
- **A rule that doesn't start what it should says so once a day and reason**, as an alert of the new kind `rule` with one unseen alert per rule. The next start that works, or a change to the rule, clears it, and what goes wrong after that is told again.
- **The worker starts, the crate decides.** Recipes and the agent sit beside `heimdall-monitors`, so it asks for a `Starter`, which `heimdall-worker` fills. The API fills only the check of a recipe's input, and starts nothing.

## Alternatives considered
- **One start per new thing** in an alert. The requirement says once per alert, and a search that suddenly finds 50 pages would spend the day's budget on one of them after another in a minute.
- **A chain with a maximum depth** instead of none. A depth of two is hard to picture and hard to price. An operator who wants two steps can have a recipe with two steps.
- **A rule for all cases.** The values of one case would start work in another.
- **Templates** such as `{{title}} site:…`. They make text from outside part of a query that the operator never sees.
- **Letting the agent read the alert as quotes** through U2a's reader. Possible for sessions, not for rounds, and what the alert says is no evidence of where a picture was taken.
- **Counting only what was really spent** toward the day. Several starts at once would each see an empty day.
- **Running the rules in `raise`.** An alert would then fail with the rule, and be started inside whatever transaction raised it.

## Consequences
- A rule on the agent is of use only for monitors whose results name photos: today followed channels (W3.8). The evidence the others name is a page or a record, which the agent refuses, so a rule that takes `photo_sha256` from one of them is refused. Videos aren't named, because the agent looks at pictures only.
- One start per alert holds for photos too: of ten new photos in one check, one is placed and nine are counted as left out. A channel checked more often leaves out fewer.
- A monitor whose `media` is `geolocate` opens a geolocation on each new photo, without the agent. With a rule on it as well, the photo the rule takes has two.
- Whoever raises an alert from a job must put the `job_id` in its payload, or a rule could start from work a rule started. `heimdall_monitors::alerts` says so.
- Both limits in dollars are checked before a call with an estimate of its prompt, so the last call can go over by its answer, as with every cap of AI-011.
- Deleting a monitor deletes the rules on it. Listening to every monitor instead would widen them.
- An operator who raises the budget of an investigation a rule started, or carries it on, does so past the rule's limits; that spending still counts toward the rule's day.
- Q7b shows a job's rule with `GET /rule-starts?job_id=`. Q10b's recipe raises its alert with its `job_id`, so that it starts nothing further.
