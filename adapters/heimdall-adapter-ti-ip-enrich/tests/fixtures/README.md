Written by hand, not recorded: the build sandbox reached none of the sources.

- `owner_with_key.json`: after the full answer in ipapi.is's documentation (`developers.html`, read
  2026-12-22), with the example address of Team Cymru's documentation put in.
- `owner_without_key.json`: after the field list in its `free-tier.html`, read the same day. The page
  doesn't show the types of `company` and `asn`; the parser takes them as objects, text or a number.

The DNS answers are in `adapter.rs`; the TXT texts are the examples of Team Cymru's documentation.
Record real answers over these with the canary (see the crate's README).
