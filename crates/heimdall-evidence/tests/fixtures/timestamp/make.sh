#!/usr/bin/env bash
# Writes the RFC 3161 fixtures of tests/timestamp.rs with the openssl command (3.x). The keys are made
# in a temporary directory and thrown away, so every run gives new tokens: commit all files together.
#
#   manifest.json          the stamped bytes
#   root.pem, other.pem    the test authority's root, and an unrelated root
#   rsa.*, ec.*, sha1.*    a query and its reply, from an RSA signer below an intermediate certificate,
#                          a P-384 signer with SHA-512 (as FreeTSA signs since March 2026), and a signer
#                          named by a SHA-1 certificate id (RFC 3161 before RFC 5816)
#   rejected.tsr           a reply without a token
#   no_eku.tsr             a token built with `openssl cms`, by a signer whose certificate isn't for
#                          time stamping
set -euo pipefail
out=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"

cat >ext.cnf <<'CNF'
[ca]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
[tsa]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, timeStamping
subjectKeyIdentifier = hash
[plain]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = codeSigning
subjectKeyIdentifier = hash
CNF

root() { # name
  openssl req -x509 -newkey rsa:2048 -nodes -keyout "$1.key" -out "$1.pem" -days 36500 -sha256 \
    -subj "/CN=Heimdall test root $1" -config <(printf '[req]\ndistinguished_name=dn\n[dn]\n'; cat ext.cnf) \
    -extensions ca 2>/dev/null
}
issue() { # name, issuer, extension section, key options...
  local name=$1 issuer=$2 section=$3
  shift 3
  openssl req -newkey "$@" -nodes -keyout "$name.key" -out "$name.csr" -subj "/CN=Heimdall test $name" \
    -config <(printf '[req]\ndistinguished_name=dn\n[dn]\n') 2>/dev/null
  openssl x509 -req -in "$name.csr" -CA "$issuer.pem" -CAkey "$issuer.key" -CAcreateserial -days 36500 \
    -sha256 -extfile ext.cnf -extensions "$section" -out "$name.pem" 2>/dev/null
}
root root
root other
issue inter root ca rsa:2048
issue rsa inter tsa rsa:2048
issue ec root tsa ec -pkeyopt ec_paramgen_curve:secp384r1
issue plain root plain rsa:2048

tsa_config() { # signer, chain, digest, certificate id digest
  cat <<CNF
[tsa]
default_tsa = t
[t]
serial = $dir/serial
signer_cert = $dir/$1.pem
signer_key = $dir/$1.key
certs = $dir/$2.pem
signer_digest = $3
default_policy = 1.3.6.1.4.1.55555.1
digests = sha256, sha512
accuracy = secs:1, millisecs:500
clock_precision_digits = 3
ess_cert_id_chain = no
ess_cert_id_alg = $4
CNF
}
echo 01 >serial
printf '{"format": "heimdall-page-capture/1", "requested_url": "https://example.com/"}' >"$out/manifest.json"
stamp() { # fixture, signer, chain, digest, certificate id digest
  tsa_config "$2" "$3" "$4" "$5" >"$1.cnf"
  openssl ts -query -data "$out/manifest.json" -sha256 -cert -out "$out/$1.tsq" 2>/dev/null
  openssl ts -reply -config "$1.cnf" -queryfile "$out/$1.tsq" -out "$out/$1.tsr" 2>/dev/null
}
stamp rsa rsa inter sha256 sha256
stamp ec ec root sha512 sha256
stamp sha1 ec root sha256 sha1

# The authority doesn't take SHA-384 digests.
openssl ts -query -data "$out/manifest.json" -sha384 -cert -out rejected.tsq 2>/dev/null
openssl ts -reply -config rsa.cnf -queryfile rejected.tsq -out "$out/rejected.tsr" 2>/dev/null || true

# The signed content of rsa.tsr (its TSTInfo), signed again by `openssl cms`; `wrap` puts the reply around it.
openssl ts -reply -config rsa.cnf -in "$out/rsa.tsr" -token_out -out rsa.token 2>/dev/null
openssl cms -verify -noverify -inform DER -in rsa.token -out tstinfo.der 2>/dev/null
wrap() {
  python3 -c '
import sys
def tlv(tag, body):
    n = len(body)
    size = bytes([n]) if n < 128 else bytes([0x82]) + n.to_bytes(2, "big")
    return bytes([tag]) + size + body
sys.stdout.buffer.write(tlv(0x30, bytes.fromhex("3003020100") + open(sys.argv[1], "rb").read()))' "$1"
}
openssl cms -sign -binary -nodetach -cades -econtent_type 1.2.840.113549.1.9.16.1.4 -md sha256 \
  -in tstinfo.der -outform DER -out no_eku.token -signer plain.pem -inkey plain.key
wrap no_eku.token >"$out/no_eku.tsr"

cp root.pem other.pem "$out/"
