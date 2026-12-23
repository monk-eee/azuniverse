FROM docker.io/library/debian:trixie-slim
ARG VERSION=0.3.8
RUN set -eu; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates curl; \
    rm -rf /var/lib/apt/lists/*; \
    case "$(dpkg --print-architecture)" in \
        amd64) arch=x86_64 ;; \
        arm64) arch=aarch64 ;; \
        *) echo "Azuniverse needs Linux amd64 or arm64" >&2; exit 1 ;; \
    esac; \
    base="https://github.com/monk-eee/azuniverse/releases/download/v${VERSION}"; \
    archive="azuniverse-${VERSION}-${arch}-unknown-linux-gnu.tar.gz"; \
    curl -fsSL --proto '=https' -O "$base/SHA256SUMS" -O "$base/$archive"; \
    awk -v name="$archive" '$2 == name { print $1 "  " name }' SHA256SUMS | sha256sum --check -; \
    tar -xzf "$archive" -C /usr/local/bin azuniverse; \
    rm SHA256SUMS "$archive"

USER 65534:65534
ENTRYPOINT ["/usr/local/bin/azuniverse"]
CMD ["serve", "--no-identity", "--in-memory", "--test-clock", "--fault-injection"]
