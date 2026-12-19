# syntax=docker/dockerfile:1
# Two images from one source tree (02 §8), built from the repo root:
#   heimdall-backend (target `backend`): api, worker, collector
#     docker build -f deploy/images/backend.Dockerfile --target backend .
#   heimdall-browser (target `browser`): the browser worker; adds Playwright's Chromium and Xvfb
#     docker build -f deploy/images/backend.Dockerfile --target browser .
# Media tools: yt-dlp (with deno and curl_cffi) is a Python dependency pinned in uv.lock; ffmpeg comes
# from Debian, held to its 5.1 series (security updates only), as are ExifTool (12.x) and Tesseract (5.3,
# with English, Russian and Arabic data for MV-016) since M1.3. faster-whisper is pinned in uv.lock and its
# model is baked in below (M2.8, ADR-0018); runs never download one. Maigret and Sherlock (inv_username,
# INV-001) each get their own venv under /opt/tools from a hash-locked requirements file
# (tools/py/<tool>/requirements.txt, bump with scripts/update_tools.sh), since their pins aren't the app's.

FROM node:24.21.0-slim AS web
WORKDIR /web
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY frontend/ ./
RUN npm run build

# Third-party dependencies are synced in their own stage because PyICU (needed by followthemoney's
# normality, M2.1) has no wheels and builds against libicu; the compiler stays out of the final image.
FROM python:3.12.15-slim-bookworm AS pydeps
ENV UV_COMPILE_BYTECODE=1 \
    UV_LINK_MODE=copy \
    UV_PYTHON_DOWNLOADS=never
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential pkg-config libicu-dev \
 && rm -rf /var/lib/apt/lists/*
COPY --from=ghcr.io/astral-sh/uv:0.12.0 /uv /usr/local/bin/uv
WORKDIR /app
COPY backend/pyproject.toml backend/uv.lock ./
RUN uv sync --frozen --no-dev --no-install-project
# Sherlock's stem dependency has no wheel, so the tools are built here too.
COPY tools/py/maigret/requirements.txt /tmp/tools/maigret.txt
COPY tools/py/sherlock/requirements.txt /tmp/tools/sherlock.txt
RUN for tool in maigret sherlock; do \
      uv venv --python /usr/local/bin/python3 "/opt/tools/$tool" \
      && VIRTUAL_ENV="/opt/tools/$tool" uv pip install --require-hashes -r "/tmp/tools/$tool.txt" || exit 1; \
    done

FROM python:3.12.15-slim-bookworm AS backend
ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    UV_COMPILE_BYTECODE=1 \
    UV_LINK_MODE=copy \
    UV_PYTHON_DOWNLOADS=never
RUN apt-get update \
 && apt-get install -y --no-install-recommends libmagic1 libicu72 tini 'ffmpeg=7:5.1.*' \
      'libimage-exiftool-perl=12.*' 'tesseract-ocr=5.3.*' tesseract-ocr-eng tesseract-ocr-rus tesseract-ocr-ara \
 && rm -rf /var/lib/apt/lists/*
COPY --from=ghcr.io/astral-sh/uv:0.12.0 /uv /usr/local/bin/uv
RUN useradd --create-home --uid 10001 heimdall
WORKDIR /app
COPY --from=pydeps /app/.venv /app/.venv
COPY --from=pydeps /opt/tools /opt/tools
RUN ln -s /opt/tools/maigret/bin/maigret /usr/local/bin/maigret \
 && ln -s /opt/tools/sherlock/bin/sherlock /usr/local/bin/sherlock
COPY backend/ ./
RUN uv sync --frozen --no-dev
# Whisper model for media_transcribe (AI-005). Another size: --build-arg WHISPER_MODEL=medium, plus
# HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__MODEL=medium at run time (10 §4).
ARG WHISPER_MODEL=small
ARG WHISPER_MODEL_REVISION=main
RUN HF_HUB_DISABLE_TELEMETRY=1 /app/.venv/bin/python -c "import sys; from huggingface_hub import snapshot_download; \
snapshot_download('Systran/faster-whisper-' + sys.argv[1], revision=sys.argv[2], local_dir='/models/whisper/' + sys.argv[1], \
allow_patterns=['config.json', 'model.bin', 'tokenizer.json', 'vocabulary.*', 'preprocessor_config.json'])" \
    "$WHISPER_MODEL" "$WHISPER_MODEL_REVISION" \
 && rm -rf /models/whisper/*/.cache
COPY --from=web /web/dist /app/web
ENV PATH=/app/.venv/bin:$PATH \
    HEIMDALL_WEB_DIST=/app/web \
    HEIMDALL_EVIDENCE_DIR=/evidence
RUN mkdir -p /evidence && chown heimdall:heimdall /evidence
USER heimdall
ENTRYPOINT ["tini", "--"]
CMD ["heimdall", "api", "--host", "0.0.0.0", "--port", "8080"]

# Chromium comes from Playwright (pinned in uv.lock), so the browser always matches the library.
# It runs headed in Xvfb (04 §5.1) as the non-root user with its sandbox on (06 §8). x11vnc serves
# that display on the internal network for the live view, which only the API relays (ADR-0013).
FROM backend AS browser
USER root
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright
RUN apt-get update \
 && apt-get install -y --no-install-recommends xvfb x11vnc fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
 && playwright install --with-deps chromium \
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
