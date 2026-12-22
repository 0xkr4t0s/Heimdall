# Fixtures

All of these are **written by hand**: neither Ahmia nor Tor could be reached when the adapter was
built. `start.html`, `results.html` and `no_results.html` follow what other clients of Ahmia report of
its pages in 2026 (a hidden field in `form#searchForm` that has to be sent with the search; results as
`li.result` with a `redirect_url` link, a paragraph and a `data-timestamp`). `other_engine.html` is a
made-up engine. The onion addresses are made up too, but for Ahmia's own. Replace the first three with
recorded pages once the canary has run.
