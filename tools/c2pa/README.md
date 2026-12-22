# heimdall-c2pa

Reads the C2PA Content Credentials of one image or video and prints them as one line of JSON (card
W1.5, MV-017). The adapter `media_c2pa` starts it through the adapter SDK's tool kit; the tools image
(`deploy/images/tools.Dockerfile`) builds it into `/usr/local/bin`.

```
heimdall-c2pa [--trust FILE.pem] --mime TYPE FILE
heimdall-c2pa --version        # heimdall-c2pa 1.0.0 (c2pa 0.92.9, trust list 2026-12-22)
```

It is a program of its own, with its own lock file, because the `c2pa` crate turns on serde_json's
`preserve_order`. Cargo would apply that to the whole backend, whose canonical JSON and evidence
bytes depend on sorted keys.

It works offline. The crate is built without its HTTP features, so a manifest kept elsewhere is named
and not fetched, and certificate revocation is known only when the manifest carries the answer. It
doesn't read a `.c2pa` file next to the media either: evidence files stand alone.

## Output

| Printed | When |
|---------|------|
| `{"found": true, "state", "store", "certificates"}` | A manifest was read. `state` is `trusted` (the checks hold and the signer is on a trust list), `valid` (they hold, the signer is on none) or `invalid`. `store` is the c2pa crate's own report, keys sorted: every manifest, its assertions, the signature and each check. `certificates` is the signer's chain as PEM |
| `{"found": false, "reason": "none"}` | No manifest. A manifest whose container is damaged beyond recognition also reads as none |
| `{"found": false, "reason": "remote", "remote_url"}` | The file only links to a manifest |
| `{"found": false, "reason": "unreadable", "message"}` | A manifest, or the file, that can't be parsed |
| `{"found": false, "reason": "unsupported"}` | A format the crate doesn't read |

All of these exit 0. A wrong call, an unreadable path or a broken trust file exits 2 with the reason
on stderr and nothing on stdout.

## Trust lists

`trust/` holds the C2PA trust lists (who may sign claims, who may sign time stamps), unchanged from
[c2pa-org/conformance-public](https://github.com/c2pa-org/conformance-public) at commit `90b71b0`,
by the C2PA, CC BY 4.0. They are compiled in; `trust/DATE` is the day they were fetched. `--trust`
adds authorities whose signers count as trusted too. Refresh them with:

```
cd tools/c2pa/trust
for f in C2PA-TRUST-LIST C2PA-TSA-TRUST-LIST; do
  curl -fLO "https://raw.githubusercontent.com/c2pa-org/conformance-public/main/trust-list/$f.pem"
done
date -u +%F > DATE    # and the commit above
```

## Checks

`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` and `cargo deny check`,
here, as `.github/workflows/rust.yml` runs them. The signed media the tests read is in
`adapters/heimdall-adapter-media-c2pa/tests/media/`; `examples/make_fixtures.sh OUT_DIR` makes a new
set (labels, dates and certificates differ each time).
