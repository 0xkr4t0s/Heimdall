# A subscription's container (card S2, AI-014): the provider's own program as it ships it, and the few
# lines that put one question to it. It holds no sign-in: that is in a volume.
FROM node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202
# The base has no certificates of its own, and not every program brings some: those Node.js was built with.
RUN mkdir -p /etc/ssl/certs \
 && node -p 'require("tls").rootCertificates.join("\n")' > /etc/ssl/certs/ca-certificates.crt \
 && install -d -o 65534 -g 65534 -m 700 /sign-in
COPY package.json package-lock.json /opt/ask/
# `npm ci` takes nothing but the versions and the checksums of package-lock.json. The copies for another
# C library, and the one the Copilot SDK brings of a program that is there already, only take room.
RUN npm ci --prefix /opt/ask --no-audit --no-fund \
 && rm -rf /root/.npm /opt/ask/node_modules/@github/copilot-sdk-linux* /opt/ask/node_modules/@*/*musl* \
 && for program in claude copilot grok; do \
      if [ -e /opt/ask/node_modules/.bin/$program ]; then \
        HOME=/tmp/build COPILOT_CACHE_HOME=/opt/ask/cache /opt/ask/node_modules/.bin/$program --version || exit 1; \
      fi; \
    done \
 && rm -rf /tmp/build
COPY lib.mjs ask.mjs provider.mjs /opt/ask/
WORKDIR /tmp
USER 65534:65534
CMD ["node", "/opt/ask/ask.mjs"]
