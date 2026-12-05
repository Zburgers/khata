FROM rust:1.98.1-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY web ./web
RUN cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends busybox \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 65532 -g 65532 /var/lib/khata
COPY --from=build /build/target/release/khata /usr/local/bin/khata
ENV WALLET_ADDR=0.0.0.0:3000 \
    WALLET_DB=/var/lib/khata/wallet.sqlite3
USER 65532:65532
EXPOSE 3000
HEALTHCHECK --interval=5s --timeout=2s --start-period=5s \
    CMD ["busybox", "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:3000/health"]
ENTRYPOINT ["/usr/local/bin/khata"]
