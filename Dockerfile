# The Cavaria dedicated server in a small image: the program, no shell, no root.
#
#   docker build -t cavaria-server --build-arg VERSION=v0.2.2 .          a release, for this machine
#   docker build -t cavaria-server --target source \
#     --build-context game=../Cavaria .                                  what is in these folders

# The program of a release, checked against its list of sums.
FROM --platform=$BUILDPLATFORM alpine:3.22 AS fetch
ARG VERSION
ARG TARGETARCH
RUN set -eu; \
    apk add --no-cache curl; \
    case "$TARGETARCH" in amd64) arch=x86_64 ;; arm64) arch=arm64 ;; *) echo "no build for $TARGETARCH"; exit 1 ;; esac; \
    file="cavaria-server-linux-$arch.tar.gz"; \
    from="https://github.com/svviitzerland/Cavaria-Server/releases/download/${VERSION:?a release, like v0.2.2}"; \
    mkdir -p /get /out/data; cd /get; \
    curl -fsSLO --retry 5 --retry-all-errors "$from/$file"; \
    curl -fsSLO --retry 5 --retry-all-errors "$from/SHA256SUMS"; \
    grep " $file\$" SHA256SUMS | sha256sum -c -; \
    tar -xzf "$file"; \
    install -m 0755 cavaria-server/cavaria-server /out/cavaria-server

FROM rust:1.97.1-bookworm AS build
COPY --from=game . /src/Cavaria
COPY . /src/Cavaria-Server
WORKDIR /src/Cavaria-Server
RUN cargo build --release && mkdir -p /out/data && cp target/release/cavaria-server /out/

FROM gcr.io/distroless/cc-debian12:nonroot AS base
ENV CAVARIA_DATA=/data
EXPOSE 7777
VOLUME /data
# It saves on a stop signal. An empty server sleeps, and being asked does not wake it.
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=30s --timeout=8s --start-period=15s CMD ["/usr/local/bin/cavaria-server", "--status"]
ENTRYPOINT ["/usr/local/bin/cavaria-server"]

FROM base AS source
COPY --from=build --chown=nonroot:nonroot /out/data /data
COPY --from=build /out/cavaria-server /usr/local/bin/cavaria-server

FROM base AS release
COPY --from=fetch --chown=nonroot:nonroot /out/data /data
COPY --from=fetch /out/cavaria-server /usr/local/bin/cavaria-server
