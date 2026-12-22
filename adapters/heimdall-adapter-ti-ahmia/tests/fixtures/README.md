# Fixtures

`recorded_*.html` are Ahmia's own pages, fetched from `https://ahmia.fi` on 2026-12-22 (its onion
service serves the same site): the start page, a search for `debian mirror` and one that finds
nothing. They are as served but for the scripts and style sheets, and `recorded_results.html` keeps 6
of its 100 results.

The others are written by hand for cases those don't show. `start.html` has forms beside the search
form and a hidden value with an `&`; `results.html` has a title with markup, a percent-encoded
address, an old v2 address and a link inside a script; `other_engine.html` is a made-up engine. Their
onion addresses are made up too, but for Ahmia's own.
