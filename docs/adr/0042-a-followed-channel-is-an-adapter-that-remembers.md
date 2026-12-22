# 0042 — A followed channel is an adapter that remembers, and its media wait in a queue

- **Status:** Accepted (built by card W3.8)
- **Date:** 2026-12-22
- **Related requirements:** CORE-015; builds on CORE-008 ([ADR-0041](0041-monitors-are-jobs-compared-by-key.md)) and CORE-013 ([ADR-0039](0039-recipes-are-one-job-the-worker-moves-along.md))

## Context
CORE-015 asks for three things of a followed public channel: its new posts are evidence, their photos and videos go through reverse search and geolocation, and a rerun adds nothing already captured. Preferably without an account.
- A monitor compares what a check found **after** the check. By then the adapter has fetched and saved everything it saw, so a monitor alone would save each photo again at every check.
- Few sites show a channel's posts to someone who isn't signed in. Telegram does, on a web preview of twenty posts a page. YouTube, Mastodon, Bluesky and most news sites and blogs have an RSS or Atom feed. X, Instagram, Facebook, TikTok, LinkedIn and Threads don't.
- One busy channel posts more photos in a day than the search engines should see from Heimdall in an hour.
- `heimdall-monitors` and `heimdall-recipes` are in the same layer, so neither can call the other.

## Decision
- **One adapter, `capture_channel`, reads both kinds of source**: Telegram's web preview, and any feed, given by its own address or by a page that names it. A site that needs an account is refused with the reason.
- **An adapter can ask what it already told of a thing in this case**: `ctx.earlier_results(kind, keys)` gives the newest earlier result for each `key`. `capture_channel` saves only posts it has no result for, and repeats the earlier result, evidence hash and all, for the others, with `new: false`. So a rerun by hand, by a second monitor or after a failure adds nothing either, and the monitor needs no special case: it compares posts by `key`, as it compares everything.
- **A post's evidence is what the site sent**: the page or feed it was on, once per run and only when a new post is on it, and each photo, video and recording as its own item with the post's address as its source. A file that can't be saved says why on the post, and the post is saved all the same.
- **A gap is told.** A Telegram run reads back to the newest post of the last complete run, at most `max_pages` pages. If it doesn't get there, or a feed holds nothing known any more, the run says that posts may be missing.
- **What happens to new photos and videos is the monitor's `media`**: `keep` (the default), `search` (reverse search), or `geolocate` (reverse search, and a geolocation opened on each). Nothing goes to an outside search engine unless the operator chose `search` or `geolocate` for that monitor: the same rule as an investigation's one approval of outside tools (GEO-014). The New monitor form says that they are then sent without asking each time; choosing it there is the operator's yes, and going back to `keep` withdraws it. The geolocation agent isn't started: that spends AI budget, and is the operator's to start.
- **They wait in `monitors.media`, and the minute tick starts one `new_video` recipe at a time**, over all monitors, the longest waiting first. What the first check finds is saved but not queued, as it raises no alert. The same file or video is queued once per case. What can't be started keeps its reason and raises one alert.
- **The worker connects the two crates.** `heimdall_monitors::MediaRecipe` is a trait the engine is given; `heimdall-worker` implements it with `Recipes::stage`.
- **YouTube's videos are left to the recipe.** The feed names a player, not a file, so the post names the video's page and `media_ingest` saves it with yt-dlp. With `keep`, only the post is saved; the form says so.

## Alternatives considered
- **The monitor hands the adapter the keys it knows.** Works for one monitor. A run by hand, a second monitor and a deleted and recreated one would each save everything again, and the job's input would grow with the channel.
- **Leaving out known posts instead of repeating them.** Shorter results, but a run by hand would show an empty channel, and a monitor created after it would never learn of the posts it missed.
- **Telegram's API.** Complete, with edits and private channels, and it needs an account and its session key on the machine.
- **yt-dlp or snscrape for the posts.** yt-dlp reads one Telegram post at a time, and only its video. snscrape does what `capture_channel` does and has not been released since 2023.
- **`capture_page` for every post.** The fullest evidence, at one browser load per post on the queue the operator waits for. It stays one click away for the post that matters.
- **Starting every recipe at once and letting the queue sort it out.** Twenty photos on four engines are eighty browser runs in front of the operator's next search.

## Consequences
- **Edits and deletions aren't followed.** A post is saved as it was when first seen. A later edit isn't noticed.
- A post's photo is the size the preview shows. Telegram's web preview leaves out documents, long videos and what a channel has restricted; the post then says so.
- `ix_jobs_run_result_key` indexes the `key` of every result that has one. Another adapter that follows something gives its results a `key` and can use `earlier_results` as it is.
- With `geolocate`, every photo of a followed channel leaves an open geolocation in the case. For a channel that posts much that isn't worth locating, `search` is the better choice. It can be changed at any time, for what comes after.
- Migration `0019` is applied after `0021` to `0025` on a database that already has those. It depends on none of them.
