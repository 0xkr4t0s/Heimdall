//! An RFC 3161 query and the check of its answer.
//!
//! [`check`] takes the reply as the authority sent it (a `.tsr` file) and accepts it only when all of
//! this holds:
//! - the authority granted the request;
//! - the signed content is a TSTInfo over the given SHA-256, with the nonce that was asked with (when
//!   the caller still knows it);
//! - the signature is valid, over attributes that name that content (RFC 5652 §5.4) and the signer's
//!   certificate (RFC 5816, or the older SHA-1 form);
//! - that certificate is for time stamping and nothing else (RFC 3161 §2.3) and leads to one of the
//!   given roots, at the time in the token.
//!
//! Certificate revocation isn't checked. RSA (PKCS#1) and ECDSA signatures with SHA-256, SHA-384 or
//! SHA-512 are supported, which is also what `openssl ts -verify` checks.

use std::time::Duration;

use heimdall_core::evidence::Sha256Hex;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, SignatureVerificationAlgorithm, UnixTime};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use time::OffsetDateTime;
use webpki::{EndEntityCert, KeyUsage, aws_lc_rs as algs};

use super::der::{self, Element, Reader};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// Not an RFC 3161 reply in DER; says what was missing.
    #[error("the reply can't be read: {0}")]
    Malformed(&'static str),
    /// The authority answered without a token.
    #[error("the authority refused the request: {0}")]
    Refused(String),
    /// A token for something else, or one that was changed.
    #[error("the token doesn't hold: {0}")]
    Invalid(&'static str),
    /// The signer's certificate doesn't lead to a configured root, or isn't for time stamping.
    #[error("the signer isn't trusted: {0}")]
    Untrusted(String),
}

type Result<T> = std::result::Result<T, TokenError>;

/// What a checked token says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timestamp {
    /// When the authority saw the hash.
    pub at: OffsetDateTime,
    /// How far off `at` may be, in microseconds, when the authority says.
    pub accuracy_us: Option<u64>,
    /// The authority's policy, as a dotted object identifier.
    pub policy: String,
    /// The token's serial number, hex.
    pub serial: String,
    /// SHA-256 of the signer's certificate.
    pub signer_sha256: String,
    /// The root the signer's certificate leads to.
    pub root: CertificateDer<'static>,
}

const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
const TST_INFO: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x01, 0x04];
const CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
const SIGNING_CERTIFICATE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x0c];
const SIGNING_CERTIFICATE_V2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x2f];
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
/// `id-kp-timeStamping`.
const TIME_STAMPING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x08];

/// The DER of a query (TimeStampReq) for a SHA-256: with a nonce, and asking for the signer's
/// certificates, so that the reply can be checked on its own.
pub fn query(sha256: &Sha256Hex, nonce: u64) -> Vec<u8> {
    let digest = hex::decode(sha256.as_str()).unwrap_or_default();
    let algorithm = der::write(der::SEQUENCE, &[&der::write(der::OID, &[SHA256]), &[0x05, 0x00]]);
    let imprint = der::write(der::SEQUENCE, &[&algorithm, &der::write(der::OCTET_STRING, &[&digest])]);
    der::write(
        der::SEQUENCE,
        &[
            &der::write_integer(1),
            &imprint,
            &der::write_integer(nonce),
            &der::write(der::BOOLEAN, &[&[0xff]]),
        ],
    )
}

/// The certificates in a PEM file; an error when there is none or one can't be used as a root.
pub fn roots_from_pem(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    let unreadable = |e: &dyn std::fmt::Display| {
        TokenError::Untrusted(format!("the root certificates can't be read: {e}"))
    };
    let roots: Vec<_> = CertificateDer::pem_slice_iter(pem)
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| unreadable(&e))?;
    if roots.is_empty() {
        return Err(unreadable(&"no certificate in the file"));
    }
    for root in &roots {
        webpki::anchor_from_trusted_cert(root).map_err(|e| unreadable(&e))?;
    }
    Ok(roots)
}

/// Checks a reply (see the module) for `sha256`. `nonce` is what the query was sent with; `None` for a
/// stored token, whose nonce was checked when it was received.
pub fn check(
    reply: &[u8],
    sha256: &Sha256Hex,
    nonce: Option<u64>,
    roots: &[CertificateDer<'static>],
) -> Result<Timestamp> {
    let signed = Signed::read(token_of(reply)?)?;
    let info = TstInfo::read(signed.content)?;
    if info.hash != SHA256 || info.imprint != hex::decode(sha256.as_str()).unwrap_or_default() {
        return Err(TokenError::Invalid("it is for another hash"));
    }
    if let Some(nonce) = nonce {
        let sent = nonce.to_be_bytes();
        let sent = &sent[sent.iter().take_while(|b| **b == 0).count().min(7)..];
        if info.nonce != Some(sent) {
            return Err(TokenError::Invalid("it answers another query (the nonce differs)"));
        }
    }
    let signer = signed.verify()?;
    let root = trusted_root(signer, &signed.certificates, info.at, roots)?;
    Ok(Timestamp {
        at: info.at,
        accuracy_us: info.accuracy_us,
        policy: info.policy,
        serial: hex::encode(info.serial),
        signer_sha256: hex::encode(Sha256::digest(signer)),
        root,
    })
}

/// The token (a CMS ContentInfo) in a TimeStampResp.
fn token_of(reply: &[u8]) -> Result<Element<'_>> {
    let mut outer = Reader::new(reply);
    let response = outer.expect(der::SEQUENCE, "no time-stamp reply")?;
    outer.end("more than one reply")?;
    let mut response = response.reader();
    let mut status = response.expect(der::SEQUENCE, "no status")?.reader();
    let code = der::small(status.expect(der::INTEGER, "no status")?.body)?;
    // 0 granted, 1 granted with modifications (which are in the token, and checked there).
    if code > 1 {
        let mut reason = format!("status {code}");
        if let Some(texts) = status.optional(der::SEQUENCE)? {
            let mut texts = texts.reader();
            while let Some(text) = texts.optional(der::UTF8_STRING)? {
                let text = String::from_utf8_lossy(text.body);
                // It goes into logs: one short line.
                let text: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
                reason.push_str(": ");
                reason.push_str(&text);
            }
        }
        return Err(TokenError::Refused(reason));
    }
    let token = response.expect(der::SEQUENCE, "no token")?;
    response.end("data after the token")?;
    Ok(token)
}

/// The OID of an AlgorithmIdentifier.
fn algorithm<'a>(reader: &mut Reader<'a>) -> Result<&'a [u8]> {
    let mut id = reader.expect(der::SEQUENCE, "no algorithm")?.reader();
    Ok(id.expect(der::OID, "no algorithm")?.body)
}

fn digest(algorithm: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    match algorithm {
        SHA256 => Ok(Sha256::digest(data).to_vec()),
        SHA384 => Ok(Sha384::digest(data).to_vec()),
        SHA512 => Ok(Sha512::digest(data).to_vec()),
        _ => Err(TokenError::Invalid("its digest algorithm isn't SHA-256, SHA-384 or SHA-512")),
    }
}

/// The parts of the token's SignedData that count.
struct Signed<'a> {
    /// The signed bytes: a TSTInfo.
    content: &'a [u8],
    certificates: Vec<&'a [u8]>,
    digest_algorithm: &'a [u8],
    /// The signed attributes as they stand in the token, under the tag `[0]`.
    attributes: Element<'a>,
    signature: &'a [u8],
}

impl<'a> Signed<'a> {
    fn read(token: Element<'a>) -> Result<Self> {
        let mut info = token.reader();
        if info.expect(der::OID, "no content type")?.body != SIGNED_DATA {
            return Err(TokenError::Malformed("the token isn't signed data"));
        }
        let mut wrapped = info.expect(der::context_constructed(0), "no signed data")?.reader();
        let mut data = wrapped.expect(der::SEQUENCE, "no signed data")?.reader();
        data.expect(der::INTEGER, "no version")?;
        data.expect(der::SET, "no digest algorithms")?;
        let mut encapsulated = data.expect(der::SEQUENCE, "no content")?.reader();
        if encapsulated.expect(der::OID, "no content type")?.body != TST_INFO {
            return Err(TokenError::Malformed("the signed content isn't a time stamp"));
        }
        let mut content = encapsulated.expect(der::context_constructed(0), "no content")?.reader();
        let content = content.expect(der::OCTET_STRING, "no content")?.body;
        let mut certificates = Vec::new();
        if let Some(set) = data.optional(der::context_constructed(0))? {
            let mut set = set.reader();
            while !set.is_empty() {
                let certificate = set.any()?;
                // The other choices (attribute certificates and the like) have context tags.
                if certificate.tag == der::SEQUENCE {
                    certificates.push(certificate.raw);
                }
            }
        }
        data.optional(der::context_constructed(1))?;
        let mut signers = data.expect(der::SET, "no signer")?.reader();
        let mut signer = signers.expect(der::SEQUENCE, "no signer")?.reader();
        // RFC 3161 §2.4.2: the authority's signature and no other.
        signers.end("more than one signer")?;
        signer.expect(der::INTEGER, "no signer version")?;
        // The signer's name for its certificate. The signed attributes name it too, by its hash, and
        // that is what `verify` goes by.
        signer.any()?;
        let digest_algorithm = algorithm(&mut signer)?;
        let attributes = signer.expect(der::context_constructed(0), "no signed attributes")?;
        // Which signature it is follows from the digest and the certificate's key.
        algorithm(&mut signer)?;
        let signature = signer.expect(der::OCTET_STRING, "no signature")?.body;
        Ok(Self { content, certificates, digest_algorithm, attributes, signature })
    }

    /// The one value of a signed attribute.
    fn attribute(&self, name: &[u8]) -> Result<Option<Element<'a>>> {
        let mut found = None;
        let mut attributes = self.attributes.reader();
        while !attributes.is_empty() {
            let mut attribute = attributes.expect(der::SEQUENCE, "no attribute")?.reader();
            if attribute.expect(der::OID, "no attribute name")?.body != name {
                continue;
            }
            let mut values = attribute.expect(der::SET, "no attribute value")?.reader();
            let value = values.any()?;
            values.end("an attribute with two values")?;
            if found.replace(value).is_some() {
                return Err(TokenError::Malformed("an attribute twice"));
            }
        }
        Ok(found)
    }

    /// The certificate the signed attributes name, among those in the token.
    fn signer(&self) -> Result<&'a [u8]> {
        let is_v2 = self.attribute(SIGNING_CERTIFICATE_V2)?;
        let v2 = is_v2.is_some();
        let attribute = match is_v2 {
            Some(value) => value,
            None => self
                .attribute(SIGNING_CERTIFICATE)?
                .ok_or(TokenError::Invalid("it doesn't name the signer's certificate"))?,
        };
        let mut ids = attribute.reader().expect(der::SEQUENCE, "no certificate id")?.reader();
        // The first is the signer's.
        let mut id = ids.expect(der::SEQUENCE, "no certificate id")?.reader();
        let hash_algorithm = match id.optional(der::SEQUENCE)? {
            Some(chosen) if v2 => chosen.reader().expect(der::OID, "no algorithm")?.body,
            _ => SHA256,
        };
        let hash = id.expect(der::OCTET_STRING, "no certificate hash")?.body;
        for &certificate in &self.certificates {
            let actual =
                if v2 { digest(hash_algorithm, certificate)? } else { Sha1::digest(certificate).to_vec() };
            if actual == hash {
                return Ok(certificate);
            }
        }
        Err(TokenError::Invalid("the signer's certificate isn't in it"))
    }

    /// Checks the signature and returns the signer's certificate.
    fn verify(&self) -> Result<&'a [u8]> {
        let kind = self.attribute(CONTENT_TYPE)?.ok_or(TokenError::Invalid("no signed content type"))?;
        if (kind.tag, kind.body) != (der::OID, TST_INFO) {
            return Err(TokenError::Invalid("its signature is for another kind of content"));
        }
        let signed = self.attribute(MESSAGE_DIGEST)?.ok_or(TokenError::Invalid("no signed digest"))?;
        if (signed.tag, signed.body) != (der::OCTET_STRING, &*digest(self.digest_algorithm, self.content)?) {
            return Err(TokenError::Invalid("its content was changed after signing"));
        }
        let certificate = self.signer()?;
        let der = CertificateDer::from(certificate);
        let signer = EndEntityCert::try_from(&der).map_err(|e| TokenError::Untrusted(e.to_string()))?;
        // The signature is over the attributes as a SET OF, not under the tag they are sent with.
        let mut message = self.attributes.raw.to_vec();
        message[0] = der::SET;
        let algorithms: [&dyn SignatureVerificationAlgorithm; 4] = match self.digest_algorithm {
            SHA256 => [
                algs::RSA_PKCS1_2048_8192_SHA256,
                algs::ECDSA_P256_SHA256,
                algs::ECDSA_P384_SHA256,
                algs::ECDSA_P521_SHA256,
            ],
            SHA384 => [
                algs::RSA_PKCS1_2048_8192_SHA384,
                algs::ECDSA_P256_SHA384,
                algs::ECDSA_P384_SHA384,
                algs::ECDSA_P521_SHA384,
            ],
            // `digest` above took no other.
            _ => [
                algs::RSA_PKCS1_2048_8192_SHA512,
                algs::ECDSA_P256_SHA512,
                algs::ECDSA_P384_SHA512,
                algs::ECDSA_P521_SHA512,
            ],
        };
        // Only the one for the certificate's kind of key can succeed.
        if algorithms.iter().any(|a| signer.verify_signature(*a, &message, self.signature).is_ok()) {
            Ok(certificate)
        } else {
            Err(TokenError::Invalid("its signature is wrong"))
        }
    }
}

/// Whether a certificate has the critical extended key usage RFC 3161 §2.3 asks of an authority:
/// time stamping, alone.
fn is_for_time_stamping(certificate: &[u8]) -> Result<bool> {
    let mut certificate = Reader::new(certificate).expect(der::SEQUENCE, "no certificate")?.reader();
    let mut fields = certificate.expect(der::SEQUENCE, "no certificate")?.reader();
    while !fields.is_empty() {
        let field = fields.any()?;
        if field.tag != der::context_constructed(3) {
            continue;
        }
        let mut extensions = field.reader().expect(der::SEQUENCE, "no extensions")?.reader();
        while !extensions.is_empty() {
            let mut extension = extensions.expect(der::SEQUENCE, "no extension")?.reader();
            if extension.expect(der::OID, "no extension name")?.body != EXTENDED_KEY_USAGE {
                continue;
            }
            let critical = extension.optional(der::BOOLEAN)?.is_some_and(|b| b.body == [0xff]);
            let value = extension.expect(der::OCTET_STRING, "no extension value")?;
            let mut uses = value.reader().expect(der::SEQUENCE, "no key usage")?.reader();
            let first = uses.expect(der::OID, "no key usage")?;
            return Ok(critical && first.body == TIME_STAMPING && uses.is_empty());
        }
    }
    Ok(false)
}

/// The root the signer's certificate leads to at `at`, through the other certificates in the token.
fn trusted_root(
    signer: &[u8],
    certificates: &[&[u8]],
    at: OffsetDateTime,
    roots: &[CertificateDer<'static>],
) -> Result<CertificateDer<'static>> {
    let untrusted = |e: webpki::Error| TokenError::Untrusted(e.to_string());
    let anchors = roots
        .iter()
        .map(webpki::anchor_from_trusted_cert)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(untrusted)?;
    let others: Vec<CertificateDer<'_>> =
        certificates.iter().filter(|c| **c != signer).map(|c| CertificateDer::from(*c)).collect();
    if !is_for_time_stamping(signer)? {
        return Err(TokenError::Untrusted("its certificate isn't for time stamping only".to_owned()));
    }
    let der = CertificateDer::from(signer);
    let signer = EndEntityCert::try_from(&der).map_err(untrusted)?;
    let since_epoch =
        u64::try_from(at.unix_timestamp()).map_err(|_| TokenError::Invalid("its time is before 1970"))?;
    let path = signer
        .verify_for_usage(
            webpki::ALL_VERIFICATION_ALGS,
            &anchors,
            &others,
            UnixTime::since_unix_epoch(Duration::from_secs(since_epoch)),
            // An issuing certificate need not name a use, but one that does must allow this one. What
            // the signer's own must say is checked above.
            KeyUsage::required_if_present(TIME_STAMPING),
            None,
            None,
        )
        .map_err(untrusted)?;
    let index = anchors.iter().position(|a| a == path.anchor());
    index.map(|i| roots[i].clone()).ok_or_else(|| TokenError::Untrusted("no root".to_owned()))
}

/// The signed content (RFC 3161 §2.4.2).
struct TstInfo<'a> {
    policy: String,
    hash: &'a [u8],
    imprint: &'a [u8],
    serial: &'a [u8],
    at: OffsetDateTime,
    accuracy_us: Option<u64>,
    nonce: Option<&'a [u8]>,
}

impl<'a> TstInfo<'a> {
    fn read(content: &'a [u8]) -> Result<Self> {
        let mut outer = Reader::new(content);
        let mut info = outer.expect(der::SEQUENCE, "no time-stamp info")?.reader();
        outer.end("data after the time-stamp info")?;
        if der::small(info.expect(der::INTEGER, "no version")?.body)? != 1 {
            return Err(TokenError::Malformed("an unknown version"));
        }
        let policy = der::dotted(info.expect(der::OID, "no policy")?.body)?;
        let mut imprint = info.expect(der::SEQUENCE, "no message imprint")?.reader();
        let hash = algorithm(&mut imprint)?;
        let imprint = imprint.expect(der::OCTET_STRING, "no message imprint")?.body;
        let serial = der::unsigned(info.expect(der::INTEGER, "no serial number")?.body)?;
        let at = der::generalized_time(info.expect(der::GENERALIZED_TIME, "no time")?.body)?;
        let accuracy_us = info.optional(der::SEQUENCE)?.map(accuracy_us).transpose()?;
        info.optional(der::BOOLEAN)?;
        let nonce = info.optional(der::INTEGER)?.map(|n| der::unsigned(n.body)).transpose()?;
        // The authority's name and extensions, which nothing here uses.
        Ok(Self { policy, hash, imprint, serial, at, accuracy_us, nonce })
    }
}

fn accuracy_us(accuracy: Element<'_>) -> Result<u64> {
    let mut parts = accuracy.reader();
    let mut total = 0;
    for (tag, unit) in [(der::INTEGER, 1_000_000), (der::context(0), 1000), (der::context(1), 1)] {
        if let Some(part) = parts.optional(tag)? {
            total += u64::from(der::small(part.body)?) * unit;
        }
    }
    Ok(total)
}
