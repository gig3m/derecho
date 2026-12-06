# syntax=docker/dockerfile:1

FROM rust:1-alpine AS builder
RUN apk add --no-cache musl-dev gcc ca-certificates
WORKDIR /src

# Cache workspace dependencies separately from application source.
COPY Cargo.toml Cargo.lock ./
COPY crates/derecho-core/Cargo.toml crates/derecho-core/Cargo.toml
COPY crates/derecho/Cargo.toml crates/derecho/Cargo.toml
RUN mkdir -p crates/derecho-core/src crates/derecho/src/bin \
    && echo "pub fn _stub() {}" > crates/derecho-core/src/lib.rs \
    && echo "fn main() {}" > crates/derecho/src/main.rs \
    && echo "pub fn _stub() {}" > crates/derecho/src/lib.rs \
    && echo "fn main() {}" > crates/derecho/src/bin/derecho-sim.rs \
    && cargo build --release --bin derecho \
    && rm -rf crates

COPY crates ./crates
RUN touch crates/derecho-core/src/lib.rs crates/derecho/src/main.rs crates/derecho/src/lib.rs \
    && cargo build --release --bin derecho

FROM alpine:3
RUN apk add --no-cache ca-certificates
COPY --from=builder /src/target/release/derecho /usr/local/bin/derecho
EXPOSE 8090
ENTRYPOINT ["/usr/local/bin/derecho"]
CMD ["--config", "/etc/derecho/derecho.toml", "standalone"]
