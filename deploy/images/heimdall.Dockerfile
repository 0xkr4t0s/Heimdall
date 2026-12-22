# syntax=docker/dockerfile:1
# Heimdall's images from one source tree (02 §8, card R26), built from the repo root:
#   heimdall (target `heimdall`): the `heimdall` binary, the SPA and the tools it starts; api, workers,
#   collector
#     docker build -f deploy/images/heimdall.Dockerfile --target heimdall .
#   heimdall-browser (target `browser`): the browser worker; adds Playwright's driver and Chromium, and Xvfb
#     docker build -f deploy/images/heimdall.Dockerfile --target browser .
#   heimdall-tools (targets `tools`, and `tools-nomodel` without the Whisper model, for CI): only the
#   programs the workers start through the adapter SDK's tool kit, and nothing of Heimdall itself
#
# The Python that remains lives under tools/py/, one hash-locked environment per tool in /opt/tools
# (each tool's requirements.txt; bump with scripts/update_tools.sh), linked into /usr/local/bin:
#   yt-dlp (+ deno for YouTube's JS challenges, + curl_cffi)  media_ingest
#   maigret, sherlock                                         inv_username (ADR-0027)
#   heimdall-holehe (holehe)                                  inv_email
#   heimdall-transcribe (faster-whisper)                      media_transcribe (ADR-0018)
# heimdall-c2pa (tools/c2pa/, media_c2pa) is Rust, built from its own lock file.
# Debian's tools are held to their series (security updates only): ffmpeg 5.1, ExifTool 12.x and
# Tesseract 5.3 with English, Russian and Arabic data (MV-016).

FROM python:3.12.15-slim-bookworm AS venvs
ENV UV_COMPILE_BYTECODE=1 \
    UV_LINK_MODE=copy \
    UV_PYTHON_DOWNLOADS=never
# Sherlock's stem dependency has no wheel and is built here; the compiler stays out of the final image.
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential \
 && rm -rf /var/lib/apt/lists/*
COPY --from=ghcr.io/astral-sh/uv:0.12.0 /uv /usr/local/bin/uv
COPY tools/py/yt-dlp/requirements.txt /src/yt-dlp/
COPY tools/py/maigret/requirements.txt /src/maigret/
COPY tools/py/sherlock/requirements.txt /src/sherlock/
COPY tools/py/holehe/requirements.txt /src/holehe/
COPY tools/py/transcribe/requirements.txt /src/transcribe/
RUN for tool in yt-dlp maigret sherlock holehe transcribe; do \
      uv venv --python /usr/local/bin/python3 "/opt/tools/$tool" \
      && VIRTUAL_ENV="/opt/tools/$tool" uv pip install --require-hashes -r "/src/$tool/requirements.txt" || exit 1; \
    done
COPY tools/py/holehe/heimdall_holehe.py /opt/tools/holehe/
COPY tools/py/transcribe/heimdall_transcribe.py /opt/tools/transcribe/

# Whisper model for media_transcribe (AI-005), baked in so runs never download one. Another size:
# --build-arg WHISPER_MODEL=medium, plus HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__MODEL=medium (10 §4).
FROM venvs AS whisper
ARG WHISPER_MODEL=small
ARG WHISPER_MODEL_REVISION=main
RUN HF_HUB_DISABLE_TELEMETRY=1 /opt/tools/transcribe/bin/python -c "import sys; from huggingface_hub import snapshot_download; \
snapshot_download('Systran/faster-whisper-' + sys.argv[1], revision=sys.argv[2], local_dir='/models/whisper/' + sys.argv[1], \
allow_patterns=['config.json', 'model.bin', 'tokenizer.json', 'vocabulary.*', 'preprocessor_config.json'])" \
    "$WHISPER_MODEL" "$WHISPER_MODEL_REVISION" \
 && rm -rf /models/whisper/*/.cache

FROM rust:1.97.0-slim-bookworm AS c2pa
WORKDIR /src
COPY tools/c2pa/ ./
RUN cargo build --release --locked

FROM python:3.12.15-slim-bookworm AS tools-nomodel
ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1
RUN apt-get update \
 && apt-get install -y --no-install-recommends tini 'ffmpeg=7:5.1.*' \
      'libimage-exiftool-perl=12.*' 'tesseract-ocr=5.3.*' tesseract-ocr-eng tesseract-ocr-rus tesseract-ocr-ara \
 && rm -rf /var/lib/apt/lists/*
COPY --from=venvs /opt/tools /opt/tools
COPY tools/py/holehe/heimdall-holehe /usr/local/bin/heimdall-holehe
COPY tools/py/transcribe/heimdall-transcribe /usr/local/bin/heimdall-transcribe
COPY --from=c2pa /src/target/release/heimdall-c2pa /usr/local/bin/heimdall-c2pa
RUN ln -s /opt/tools/yt-dlp/bin/yt-dlp /usr/local/bin/yt-dlp \
 && ln -s /opt/tools/yt-dlp/bin/deno /usr/local/bin/deno \
 && ln -s /opt/tools/maigret/bin/maigret /usr/local/bin/maigret \
 && ln -s /opt/tools/sherlock/bin/sherlock /usr/local/bin/sherlock \
 && useradd --create-home --uid 10001 heimdall \
 && yt-dlp --version && deno --version && maigret --version && sherlock --version \
 && heimdall-holehe --version && heimdall-transcribe --version && heimdall-c2pa --version && ffmpeg -version && exiftool -ver && tesseract --list-langs
USER heimdall
ENTRYPOINT ["tini", "--"]

FROM tools-nomodel AS tools
COPY --from=whisper /models /models

# ---------- Heimdall ----------

FROM node:24.21.0-slim AS web
WORKDIR /web
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY frontend/ ./
RUN npm run build

# The binary (ADR-0043), on the Debian release it runs on: it links that release's glibc and libmagic.
# GEOS is built from source and linked in (cmake, C++). Queries are checked against .sqlx, so no
# database is needed. The registry and target directories are cache mounts: a rebuild compiles only
# what changed. The image's version is the one rust-toolchain.toml pins.
FROM rust:1.97.0-slim-bookworm AS build
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential cmake pkg-config libmagic-dev \
 && rm -rf /var/lib/apt/lists/*
# playwright-rs' build script assembles Playwright's driver here (ADR-0046: playwright-core and a
# pinned Node, both checked against its digests); the binary looks for it at this very path, which the
# `browser` image fills.
ENV SQLX_OFFLINE=true \
    PLAYWRIGHT_DRIVER_CACHE_DIR=/opt/playwright-driver
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY .sqlx .sqlx
COPY migrations migrations
COPY xtask xtask
COPY crates crates
COPY adapters adapters
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --package heimdall-cli \
 && install -D target/release/heimdall /out/heimdall
# A failed driver download is only a warning in the build script; an image without it can't browse.
RUN test -x "$(echo /opt/playwright-driver/*/node)" && test -f "$(echo /opt/playwright-driver/*/package/cli.js)"

FROM tools AS heimdall
USER root
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libmagic1 \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p /evidence && chown heimdall:heimdall /evidence
COPY --from=build /out/heimdall /usr/local/bin/heimdall
COPY --from=web /web/dist /app/web
ENV HEIMDALL_WEB_DIST=/app/web \
    HEIMDALL_EVIDENCE_DIR=/evidence
USER heimdall
RUN heimdall --help >/dev/null
CMD ["heimdall", "api", "--host", "0.0.0.0", "--port", "8080"]

# Chromium comes from the driver the binary was built with, so the browser always matches it. It runs
# headed in Xvfb (04 §5.1) as the non-root user with its sandbox on (06 §8). x11vnc serves that display
# on the internal network for the live view, which only the API relays (ADR-0013). The driver's Node
# needs libatomic1, which the slim base leaves out.
FROM heimdall AS browser
USER root
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright
COPY --from=build /opt/playwright-driver /opt/playwright-driver
RUN apt-get update \
 && apt-get install -y --no-install-recommends libatomic1 xvfb x11vnc fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
 && /opt/playwright-driver/*/node /opt/playwright-driver/*/package/cli.js install --with-deps chromium \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p /profiles && chown heimdall:heimdall /profiles
COPY deploy/images/browser-entrypoint.sh /usr/local/bin/browser-entrypoint
# The root filesystem is read-only; Chromium's and fontconfig's per-user state goes to /tmp.
ENV HOME=/tmp/home \
    XDG_CONFIG_HOME=/tmp/home/.config \
    XDG_CACHE_HOME=/tmp/home/.cache \
    HEIMDALL_BROWSER__PROFILES_DIR=/profiles \
    DISPLAY=:99
USER heimdall
ENTRYPOINT ["tini", "--", "browser-entrypoint"]
CMD ["heimdall", "worker", "--queue", "browser"]
