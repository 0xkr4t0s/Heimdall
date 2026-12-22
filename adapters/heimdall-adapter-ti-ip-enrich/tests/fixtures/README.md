- `2026-12-22_owner_without_key.json`: recorded from `https://api.ipapi.is/?q=216.90.108.31` that day.
- `owner_with_key.json`: written by hand after the full answer in ipapi.is's documentation
  (`developers.html`, read 2026-12-22), with another address put in. Record a real one with the canary
  once a key is there.

The DNS answers are in `adapter.rs`, in the shape the resolver answered on 2026-12-22; the TXT texts are
the examples of Team Cymru's documentation.
