# Vantyr DNS pilot — RUNTIME ONLY.
#
# The `vantyr-dns` binary is built OFF-BOX and copied in (see README.md).
# No Rust toolchain, Cargo cache, builder stage or network fetch happens here.
# Neither config nor state is baked into the image: both are bind mounts from
# compose.yaml, so this layer stays immutable and runs on a read-only rootfs.
#
# Base digest is the exact runtime pin already maintained in this repository at
# tests/network-lab/Dockerfile.vantyr (gcr.io/distroless/cc-debian12, tag
# provenance verified there on 2026-11-26). It is not invented here and is not
# replaced by a floating tag.
FROM gcr.io/distroless/cc-debian12@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f

# Path is relative to the build context. Supply the off-box built binary in
# that context, or override with --build-arg VANTYR_DNS_BINARY=<relative path>.
ARG VANTYR_DNS_BINARY=vantyr-dns
COPY --chmod=0555 ${VANTYR_DNS_BINARY} /vantyr-dns

# Numeric UID/GID: distroless has no shell/package manager to create a user.
# The writable state directory is supplied by compose and pre-owned 10001:10001.
USER 10001:10001

ENTRYPOINT ["/vantyr-dns"]
