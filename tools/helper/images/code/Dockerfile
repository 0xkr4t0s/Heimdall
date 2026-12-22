# The coding container (card K2, AI-016, ADR-0062): Claude Code as Anthropic ships it, the toolchains
# of Heimdall and what its tests need. It holds no source: that is cloned into a volume.
FROM rust:1.97.0-slim-bookworm@sha256:6d220bf85c74e842a79da63997af8d2e74455c0b8847d8bb3a5888572334991d AS rust
RUN rustup component add clippy rustfmt

FROM node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS node
COPY package.json package-lock.json /opt/claude/
# `npm ci` takes nothing but the version and the checksums of package-lock.json.
RUN npm ci --prefix /opt/claude --no-audit --no-fund && /opt/claude/node_modules/.bin/claude --version

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
# The same system as CI (.github/workflows/rust.yml).
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      build-essential ca-certificates cmake curl git jq less libmagic-dev pkg-config procps python3 ripgrep \
      ffmpeg libimage-exiftool-perl tesseract-ocr tesseract-ocr-eng tesseract-ocr-rus tesseract-ocr-ara \
      postgresql-16 postgresql-16-postgis-3 redis-server \
 && rm -rf /var/lib/apt/lists/* /var/lib/postgresql /etc/postgresql \
 && install -d -o 65534 -g 65534 /work /claude
COPY --from=rust /usr/local/rustup /usr/local/rustup
COPY --from=rust /usr/local/cargo/bin /usr/local/cargo/bin
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
COPY --from=node /opt/claude /opt/claude
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
 && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
 && ln -s /opt/claude/node_modules/.bin/claude /usr/local/bin/claude
# What holds for every session whatever is changed inside: Claude Code reads both files before any other,
# and nothing in the container can write here.
COPY managed-settings.json CLAUDE.md /etc/claude-code/
COPY --chmod=755 change.sh check.py check.sh clone.sh session.sh services.sh terminal.py /opt/heimdall/
# Everything that is written goes to the session's volume.
ENV PATH=/usr/local/cargo/bin:/usr/lib/postgresql/16/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/work/target/debug \
    LANG=C.UTF-8 TERM=xterm-256color COLORTERM=truecolor \
    HOME=/work/home TMPDIR=/work/tmp CLAUDE_CONFIG_DIR=/claude \
    RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/work/cargo CARGO_TARGET_DIR=/work/target npm_config_cache=/work/npm \
    NO_PROXY=localhost,127.0.0.1,::1 no_proxy=localhost,127.0.0.1,::1 \
    SQLX_OFFLINE=true HEIMDALL_TEST_REQUIRE_SERVICES=1
WORKDIR /work
USER 65534:65534
