# The proxy of a sealed container (proxy.rs): one static program and nothing else, not even a shell.
FROM rust:1.97-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS build
COPY proxy.rs /proxy.rs
RUN rustc --edition 2024 -C opt-level=2 -C target-feature=+crt-static -o /heimdall-proxy /proxy.rs

FROM scratch
COPY --from=build /heimdall-proxy /heimdall-proxy
USER 65534:65534
ENTRYPOINT ["/heimdall-proxy"]
