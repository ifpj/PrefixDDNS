ARG TARGETARCH
FROM gcr.io/distroless/static AS base
ENV TZ=Asia/Shanghai
VOLUME /data
WORKDIR /data
ENTRYPOINT ["/bin/prefixddns"]

FROM base AS runtime-amd64
COPY --chmod=755 target/x86_64-unknown-linux-musl/release/prefixddns /bin/prefixddns

FROM base AS runtime-arm64
COPY --chmod=755 target/aarch64-unknown-linux-musl/release/prefixddns /bin/prefixddns

FROM runtime-${TARGETARCH}
