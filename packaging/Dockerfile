FROM docker.io/library/debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
ARG TARGETARCH
ARG VERSION
ARG REVISION
LABEL org.opencontainers.image.source="https://github.com/monk-eee/azuniverse" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
COPY LICENSE-APACHE LICENSE-MIT /usr/share/doc/azuniverse/
COPY --chmod=0755 ${TARGETARCH}/azuniverse /usr/local/bin/azuniverse
USER 65534:65534
EXPOSE 18010
HEALTHCHECK --interval=5s --timeout=3s --start-period=10s --retries=3 \
    CMD ["bash", "-ec", "exec 3<>/dev/tcp/127.0.0.1/18010; printf 'GET /status HTTP/1.1\\r\\nHost: 127.0.0.1:18010\\r\\nConnection: close\\r\\n\\r\\n' >&3; grep -q '\"ready\":true' <&3"]
ENTRYPOINT ["/usr/local/bin/azuniverse"]
CMD ["serve", "--in-memory", "--no-identity", "--workbench-listen", "0.0.0.0:18010"]
