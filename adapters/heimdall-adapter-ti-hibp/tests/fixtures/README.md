# Fixtures

- `2026-12-22_*.json`: real answers of `haveibeenpwned.com`, recorded on that day with the service's
  public test key. The breaches are those of its test addresses at `hibp-integration-tests.com`;
  `no_plan` is what that key gets for any other address (HTTP 401). Breach data by
  [Have I Been Pwned](https://haveibeenpwned.com), CC BY 4.0.
- `breaches.json`: **written by hand**, with made-up breaches: several in one answer, and one marked as
  fabricated, which no test address has.
