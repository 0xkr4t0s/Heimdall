//! dnspython 2.9.0's names for DNS numbers (`dns.rdatatype`, `dns.rdataclass`, `dns.rcode`,
//! `dns.opcode`, `dns.flags`, `dns.edns`), and which types it reads with a class of its own.

/// `dns.rdatatype.to_text`: the name, or `TYPE<n>`.
pub fn rdtype_text(value: u16) -> String {
    match RDTYPES.iter().find(|(v, _)| *v == value) {
        Some((_, name)) => (*name).to_owned(),
        None => format!("TYPE{value}"),
    }
}

/// `dns.rdataclass.to_text`: the name, or `CLASS<n>`.
pub fn rdclass_text(value: u16) -> String {
    match value {
        0 => "RESERVED0".to_owned(),
        1 => "IN".to_owned(),
        3 => "CH".to_owned(),
        4 => "HS".to_owned(),
        254 => "NONE".to_owned(),
        255 => "ANY".to_owned(),
        _ => format!("CLASS{value}"),
    }
}

/// `dns.rcode.to_text`: the name, or the number.
pub fn rcode_text(value: u16) -> String {
    let name = match value {
        0 => "NOERROR",
        1 => "FORMERR",
        2 => "SERVFAIL",
        3 => "NXDOMAIN",
        4 => "NOTIMP",
        5 => "REFUSED",
        6 => "YXDOMAIN",
        7 => "YXRRSET",
        8 => "NXRRSET",
        9 => "NOTAUTH",
        10 => "NOTZONE",
        11 => "DSOTYPENI",
        16 => "BADVERS",
        17 => "BADKEY",
        18 => "BADTIME",
        19 => "BADMODE",
        20 => "BADNAME",
        21 => "BADALG",
        22 => "BADTRUNC",
        23 => "BADCOOKIE",
        _ => return value.to_string(),
    };
    name.to_owned()
}

/// `dns.opcode.to_text`: the name, or the number.
pub fn opcode_text(value: u16) -> String {
    let name = match value {
        0 => "QUERY",
        1 => "IQUERY",
        2 => "STATUS",
        4 => "NOTIFY",
        5 => "UPDATE",
        _ => return value.to_string(),
    };
    name.to_owned()
}

/// `dns.flags._to_text`: the named flags in declaration order, then `FLAG<bit>` for each other set
/// bit, lowest first.
fn flags_text(flags: u32, named: &[(u32, &str)]) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut known = 0;
    for (bit, name) in named {
        known |= bit;
        if flags & bit != 0 {
            words.push((*name).to_owned());
        }
    }
    let mut unknown = flags & !known;
    let mut bit = 0;
    while unknown != 0 {
        if unknown & 1 != 0 {
            words.push(format!("FLAG{bit}"));
        }
        unknown >>= 1;
        bit += 1;
    }
    words.join(" ")
}

/// `dns.flags.to_text` (the header flags, rcode and opcode masked out).
pub fn header_flags_text(flags: u16) -> String {
    flags_text(
        u32::from(flags) & 0x87F0,
        &[
            (0x8000, "QR"),
            (0x0400, "AA"),
            (0x0200, "TC"),
            (0x0100, "RD"),
            (0x0080, "RA"),
            (0x0020, "AD"),
            (0x0010, "CD"),
        ],
    )
}

/// `dns.flags.edns_to_text` (the low 16 bits of the OPT TTL).
pub fn edns_flags_text(ednsflags: u32) -> String {
    flags_text(ednsflags & 0xFFFF, &[(0x8000, "DO"), (0x4000, "CO")])
}

/// `dns.edns.EDECode` names.
pub fn ede_name(code: u16) -> Option<&'static str> {
    EDE_CODES.get(usize::from(code)).copied()
}

/// The (class, type) pairs dnspython reads with a class of its own rather than as generic data:
/// the types of `dns/rdtypes/ANY` for every class, those of `dns/rdtypes/IN` for class IN and
/// `CH A` for class CH.
pub fn dnspython_has_class(rdclass: u16, rdtype: u16) -> bool {
    ANY_TYPES.contains(&rdtype)
        || (rdclass == 1 && IN_TYPES.contains(&rdtype))
        || (rdclass == 3 && rdtype == 1)
}

const ANY_TYPES: &[u16] = &[
    2, 5, 6, 12, 13, 15, 16, 17, 18, 19, 20, 21, 24, 25, 27, 29, 37, 39, 41, 43, 44, 46, 47, 48, 50, 51, 52,
    53, 55, 56, 59, 60, 61, 62, 63, 66, 67, 68, 99, 104, 105, 106, 107, 108, 109, 249, 250, 256, 257, 258,
    260, 261, 262, 32769,
];
const IN_TYPES: &[u16] = &[1, 11, 22, 23, 26, 28, 33, 35, 36, 42, 45, 49, 64, 65];

const EDE_CODES: &[&str] = &[
    "OTHER",
    "UNSUPPORTED_DNSKEY_ALGORITHM",
    "UNSUPPORTED_DS_DIGEST_TYPE",
    "STALE_ANSWER",
    "FORGED_ANSWER",
    "DNSSEC_INDETERMINATE",
    "DNSSEC_BOGUS",
    "SIGNATURE_EXPIRED",
    "SIGNATURE_NOT_YET_VALID",
    "DNSKEY_MISSING",
    "RRSIGS_MISSING",
    "NO_ZONE_KEY_BIT_SET",
    "NSEC_MISSING",
    "CACHED_ERROR",
    "NOT_READY",
    "BLOCKED",
    "CENSORED",
    "FILTERED",
    "PROHIBITED",
    "STALE_NXDOMAIN_ANSWER",
    "NOT_AUTHORITATIVE",
    "NOT_SUPPORTED",
    "NO_REACHABLE_AUTHORITY",
    "NETWORK_ERROR",
    "INVALID_DATA",
    "SIGNATURE_EXPIRED_BEFORE_VALID",
    "TOO_EARLY",
    "UNSUPPORTED_NSEC3_ITERATIONS_VALUE",
    "UNABLE_TO_CONFORM_TO_POLICY",
    "SYNTHESIZED",
    "INVALID_QUERY_TYPE",
    "RATE_LIMITED",
    "OVER_QUOTA",
];

const RDTYPES: &[(u16, &str)] = &[
    (0, "TYPE0"),
    (1, "A"),
    (2, "NS"),
    (3, "MD"),
    (4, "MF"),
    (5, "CNAME"),
    (6, "SOA"),
    (7, "MB"),
    (8, "MG"),
    (9, "MR"),
    (10, "NULL"),
    (11, "WKS"),
    (12, "PTR"),
    (13, "HINFO"),
    (14, "MINFO"),
    (15, "MX"),
    (16, "TXT"),
    (17, "RP"),
    (18, "AFSDB"),
    (19, "X25"),
    (20, "ISDN"),
    (21, "RT"),
    (22, "NSAP"),
    (23, "NSAP-PTR"),
    (24, "SIG"),
    (25, "KEY"),
    (26, "PX"),
    (27, "GPOS"),
    (28, "AAAA"),
    (29, "LOC"),
    (30, "NXT"),
    (33, "SRV"),
    (35, "NAPTR"),
    (36, "KX"),
    (37, "CERT"),
    (38, "A6"),
    (39, "DNAME"),
    (41, "OPT"),
    (42, "APL"),
    (43, "DS"),
    (44, "SSHFP"),
    (45, "IPSECKEY"),
    (46, "RRSIG"),
    (47, "NSEC"),
    (48, "DNSKEY"),
    (49, "DHCID"),
    (50, "NSEC3"),
    (51, "NSEC3PARAM"),
    (52, "TLSA"),
    (53, "SMIMEA"),
    (55, "HIP"),
    (56, "NINFO"),
    (59, "CDS"),
    (60, "CDNSKEY"),
    (61, "OPENPGPKEY"),
    (62, "CSYNC"),
    (63, "ZONEMD"),
    (64, "SVCB"),
    (65, "HTTPS"),
    (66, "DSYNC"),
    (67, "HHIT"),
    (68, "BRID"),
    (99, "SPF"),
    (103, "UNSPEC"),
    (104, "NID"),
    (105, "L32"),
    (106, "L64"),
    (107, "LP"),
    (108, "EUI48"),
    (109, "EUI64"),
    (128, "NXNAME"),
    (249, "TKEY"),
    (250, "TSIG"),
    (251, "IXFR"),
    (252, "AXFR"),
    (253, "MAILB"),
    (254, "MAILA"),
    (255, "ANY"),
    (256, "URI"),
    (257, "CAA"),
    (258, "AVC"),
    (260, "AMTRELAY"),
    (261, "RESINFO"),
    (262, "WALLET"),
    (32768, "TA"),
    (32769, "DLV"),
];
