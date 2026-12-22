# heimdall-adapter-capture-channel

`capture_channel` (card W3.8, CORE-015, [ADR-0042](../../docs/adr/0042-a-followed-channel-is-an-adapter-that-remembers.md)): the posts of a public channel, each saved once per case with its photos and videos. No account. Sources and limits: [docs/11](../../docs/11-data-sources.md), "Followed channels".

| Module | Holds |
|--------|-------|
| `input` | Which channel, from any address or name an operator would paste; which sites are refused and why |
| `telegram` | A page of Telegram's web preview (`t.me/s/<name>`). Pure |
| `feed` | RSS and Atom, and the feed a web page names. Pure |
| `fetch` | Requests: every address checked, a redirect's too, nothing read past its limit |
| `post` | The results: `ChannelPost` and `FollowedChannel` |

## A run

1. Reads the channel: Telegram's newest page, and further back when an earlier run left a `FollowedChannel` with the newest post it saw; or the feed.
2. Asks `ctx.earlier_results` which of the posts this case already has. Those are told again as they were, with `new: false`.
3. Saves each new post: the page or feed it is on (once), and its files, with the post's address as their source.
4. Ends with a `FollowedChannel`. A run that fails has none, so the next one reads back as far as this one should have.

`key` is what a post is known by, so changing how it is made saves every followed channel again. A post is saved as it was when first seen; edits aren't followed.

## Media

`media[]` is `{kind, url, sha256, mime, size, left_out}`. With `sha256` it is saved. With `left_out` it isn't, for that reason. With only `url` (YouTube) it is a page yt-dlp can save it from. `heimdall-monitors` queues the first and the last for the `new_video` recipe.

## Tests

`tests/adapter.rs` runs the adapter against a scripted server that is the proxy of `ctx.http`; its fixtures are hand-written ([README](tests/fixtures/README.md)). The canaries are `#[ignore = "live: …"]`: `cargo test -p heimdall-adapter-capture-channel -- --ignored`.
