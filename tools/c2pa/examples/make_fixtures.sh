#!/usr/bin/env bash
# Makes the signed media the tests use (tools/c2pa and adapters/heimdall-adapter-media-c2pa), with a
# certificate authority made for it whose keys are thrown away. Needs openssl, ffmpeg and cargo:
#   tools/c2pa/examples/make_fixtures.sh OUT_DIR
set -euo pipefail
out="$(cd "$1" && pwd)"
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 36500 \
  -keyout "$work/ca.key" -out "$out/test_ca.pem" -subj "/C=XX/O=Heimdall test/CN=Heimdall test CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout "$work/signer.key" -out "$work/signer.csr" -subj "/C=XX/O=Heimdall test/CN=Heimdall test camera"
printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
  "extendedKeyUsage=emailProtection" "subjectKeyIdentifier=hash" "authorityKeyIdentifier=keyid" > "$work/ext"
openssl x509 -req -in "$work/signer.csr" -CA "$out/test_ca.pem" -CAkey "$work/ca.key" -days 36500 \
  -extfile "$work/ext" -out "$work/signer.pem"
openssl pkcs8 -topk8 -nocrypt -in "$work/signer.key" -out "$work/signer.pk8"
cat "$work/signer.pem" "$out/test_ca.pem" > "$work/chain.pem"

ffmpeg -v error -y -f lavfi -i testsrc=size=160x120:rate=1 -frames:v 1 -q:v 5 -bitexact "$out/plain.jpg"
ffmpeg -v error -y -f lavfi -i testsrc=size=160x120:rate=5:duration=1 -c:v libx264 -pix_fmt yuv420p \
  -bitexact "$work/plain.mp4"
cargo run --quiet --locked --example make_fixtures -- "$out" "$work"
