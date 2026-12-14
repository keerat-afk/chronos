FROM rust:1.100-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,id=chronos-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=chronos-cargo-target,target=/app/target \
    cargo build --locked --release --bins --jobs 2 && \
    mkdir /out && cp target/release/chronos-engine target/release/chronos-service target/release/chronos-bench /out/

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /out/chronos-engine /usr/local/bin/
COPY --from=builder /out/chronos-service /usr/local/bin/
COPY --from=builder /out/chronos-bench /usr/local/bin/
ENV CHRONOS_BIND=0.0.0.0 CHRONOS_LAB=0
EXPOSE 8080 8081 8082 8083
