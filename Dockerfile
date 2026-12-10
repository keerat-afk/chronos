FROM rust:1.100-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --bins

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/chronos-engine /usr/local/bin/
COPY --from=builder /app/target/release/chronos-service /usr/local/bin/
COPY --from=builder /app/target/release/chronos-bench /usr/local/bin/
EXPOSE 8080 8081 8082 8083
