# The harmless container that tries what no container may do (test.sh).
FROM busybox:1.37@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
COPY test.sh /test.sh
USER 65534:65534
ENTRYPOINT ["sh", "/test.sh"]
