Synthetic DoH answers in the text form `dns.message.from_text` reads (what `dig` prints), one per
`<qname>_<TYPE>.txt`; tests turn them into wire format. Written by hand (the build sandbox has no
route to a resolver), on reserved names (RFC 2606) and documentation addresses (RFC 5737, RFC 3849).
