# Vantyr DNS pilot — RUNTIME ONLY.
#
# The `vantyr-dns` binary is built OFF-BOX and copied in (see README.md).
# No Rust toolchain, Cargo cache, builder stage or network fetch happens here.
# Neither config nor state is baked into the image: both are bind mounts from
# compose.yaml, so this layer stays immutable and runs on a read-only rootfs.
#
# Base digest is the exact runtime pin already maintained in this repository at
# tests/network-lab/Dockerfile.vantyr (gcr.io/distroless/cc-debian12, tag
# provenance verified there on 2026-12-23). It is not invented here and is not
# replaced by a floating tag.
FROM gcr.io/distroless/cc-debian12@sha256:e5d81ddde149641e2a9ba55be4545bc125c67de07508b03ba4c22e6eb0ded5aa

# Path is relative to the build context. Supply the off-box built binary in
# that context, or override with --build-arg VANTYR_DNS_BINARY=<relative path>.
ARG VANTYR_DNS_BINARY=vantyr-dns
COPY --chmod=0555 ${VANTYR_DNS_BINARY} /vantyr-dns

# Numeric UID/GID: distroless has no shell/package manager to create a user.
# The writable state directory is supplied by compose and pre-owned 10001:10001.
USER 10001:10001

ENTRYPOINT ["/vantyr-dns"]
