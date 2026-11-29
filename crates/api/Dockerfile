# Build from the repo root:  docker build -f crates/api/Dockerfile -t IMAGE .
FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock* rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --release -p gpuq-api

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/gpuq-api /gpuq-api
EXPOSE 8080
USER 65532:65532
ENTRYPOINT ["/gpuq-api"]
