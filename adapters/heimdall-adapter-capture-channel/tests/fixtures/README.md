# Fixtures

Written by hand; no real channel, person or file is in them.

- `telegram.html`: a page of Telegram's web preview (`t.me/s/<name>`), with the classes and attributes
  that yt-dlp's Telegram extractor and snscrape's Telegram scraper read.
- `youtube.xml`: a channel's feed (`youtube.com/feeds/videos.xml?channel_id=…`).
- `mastodon.xml`: an account's feed (`https://<server>/@<name>.rss`).

The live tests in `../adapter.rs` compare them with what the sites send today.
