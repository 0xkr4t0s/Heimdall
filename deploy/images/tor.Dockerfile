# Tor SOCKS proxy for the `tor` egress route (06 §2). Reachable only on the internal network.
FROM alpine:3.24
RUN apk add --no-cache tor=0.4.9.14-r0
RUN printf 'SocksPort 0.0.0.0:9050\nSocksPolicy accept 172.16.0.0/12\nSocksPolicy accept 10.0.0.0/8\nSocksPolicy accept 192.168.0.0/16\nSocksPolicy reject *\nDataDirectory /var/lib/tor\nLog notice stdout\n' > /etc/tor/torrc
USER tor
EXPOSE 9050
CMD ["tor", "-f", "/etc/tor/torrc"]
