# syntax=docker/dockerfile:1
# The tools image (card R24, ADR-0043): the programs the Rust worker starts through the adapter SDK's
# tool kit, JSON in and out, and nothing of Heimdall itself. The Rust image (card R26) is built FROM it
# and adds the binary. Built from the repo root:
#   docker build -f deploy/images/tools.Dockerfile --target tools -t heimdall-tools .
# Targets: `tools` (everything, with the Whisper model) and `tools-nomodel` (the same without the
# model, for CI and quick builds).
#
# The Python that remains lives under tools/py/, one hash-locked environment per tool in /opt/tools
# (each tool's requirements.txt; bump with scripts/update_tools.sh), linked into /usr/local/bin:
#   yt-dlp (+ deno for YouTube's JS challenges, + curl_cffi)  media_ingest
#   maigret, sherlock                                         inv_username (ADR-0027)
#   heimdall-transcribe (faster-whisper)                      media_transcribe (ADR-0018)
# heimdall-c2pa (tools/c2pa/, media_c2pa) is Rust, built here from its own lock file.
# Until gate G3 these are the versions the Python backend runs (tools/py/test_pins.py checks it).
# Debian's tools are held as in backend.Dockerfile: ffmpeg 5.1, ExifTool 12.x, Tesseract 5.3 with
# English, Russian and Arabic data (MV-016).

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
COPY tools/py/transcribe/requirements.txt /src/transcribe/
RUN for tool in yt-dlp maigret sherlock transcribe; do \
      uv venv --python /usr/local/bin/python3 "/opt/tools/$tool" \
      && VIRTUAL_ENV="/opt/tools/$tool" uv pip install --require-hashes -r "/src/$tool/requirements.txt" || exit 1; \
    done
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
COPY tools/py/transcribe/heimdall-transcribe /usr/local/bin/heimdall-transcribe
COPY --from=c2pa /src/target/release/heimdall-c2pa /usr/local/bin/heimdall-c2pa
RUN ln -s /opt/tools/yt-dlp/bin/yt-dlp /usr/local/bin/yt-dlp \
 && ln -s /opt/tools/yt-dlp/bin/deno /usr/local/bin/deno \
 && ln -s /opt/tools/maigret/bin/maigret /usr/local/bin/maigret \
 && ln -s /opt/tools/sherlock/bin/sherlock /usr/local/bin/sherlock \
 && useradd --create-home --uid 10001 heimdall \
 && yt-dlp --version && deno --version && maigret --version && sherlock --version \
 && heimdall-transcribe --version && heimdall-c2pa --version && ffmpeg -version && exiftool -ver && tesseract --list-langs
USER heimdall
ENTRYPOINT ["tini", "--"]

FROM tools-nomodel AS tools
COPY --from=whisper /models /models
