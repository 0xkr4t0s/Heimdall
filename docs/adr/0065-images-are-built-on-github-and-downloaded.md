# 0065 — Images are built on GitHub and downloaded

- **Status:** Accepted (the owner chose public images on 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** NFR-001

## Context
A deployment built its own images. That compiles the whole workspace, takes tens of gigabytes of Docker's disk for the build cache, and keeps the operator's computer busy. On the owner's Mac a build very likely filled Docker's disk while Heimdall was running, and the flight collector kept restarting until there was room again.

## Decision
- **`.github/workflows/images.yml` builds `heimdall`, `heimdall-browser` and `heimdall-tor`** on GitHub's arm64 Linux runner, starts the compose stack on them, and on `main` publishes them to GitHub's registry under `ghcr.io/0xkr4t0s/`, tagged `main` and with the commit.
- **They are public**, like the repository they are built from, so a host downloads them without signing in. The build gets a clean checkout and no secret. Keys, `deploy/.env`, skills, evidence and cases are only ever mounted or passed in where the containers run.
- **A deployment chooses.** Three variables in `deploy/.env` name the images and say to download them ([10 §4](../10-runbook.md#4-updating)). Without them compose builds the images as before.
- **Nothing updates by itself.** A running Heimdall changes only when the operator pulls and starts it again, because starting a new version also migrates the database.
- **The build cache is published too** (`heimdall-cache`). A layer that didn't change keeps its digest, so an update doesn't download the Whisper model and Chromium again.

## Alternatives considered
- **GitHub's macOS runners:** the same processor as the Mac, but they can't run a virtual machine, which Docker needs there.
- **Building arm64 images on an x86 runner:** needs emulation, which is many times slower for a Rust build.
- **Private images:** every host needs a GitHub token, to protect what the public repository already shows.
- **Images as workflow artifacts:** no registry, but they expire, and every update is a full download.

## Consequences
- An update is a download. The host needs no compiler run and no build cache.
- GitHub doesn't let a public image become private again; it can only be deleted. Nothing private may ever be copied into an image.
- `main` on the registry is behind the branch while a build runs. The image's `org.opencontainers.image.revision` label says which commit it holds.
- Only arm64 is published. An x86 host builds its own, or gets a second job in the workflow.
- An image with another Whisper model still has to be built on the host.
