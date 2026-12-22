# Fixtures

- `2026-12-22_no_key.json`, `2026-12-22_bad_key.json`: real refusals of
  `factchecktools.googleapis.com`, recorded on that day without a key (HTTP 403) and with a wrong one
  (HTTP 400).
- `search_page_1.json`, `search_page_2.json`, `image_search.json`: **written by hand** after the
  API's discovery document (`$discovery/rest?version=v1alpha1`, read 2026-12-22), with made-up
  publishers. Replace them with recorded answers once a key is there.
