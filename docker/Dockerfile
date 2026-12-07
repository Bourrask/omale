# Alternative production image for the reference server: glibc build on
# debian-slim — no musl in the toolchain, a shell + libc in the runtime.
#
# Build context is the repo:
#   docker build -f docker/Dockerfile -t omale-example:debian .

FROM rust:1-bookworm AS build
COPY . /work/omale/
WORKDIR /work/omale
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/work/omale/target \
    cargo build --release -p omale-example-basic \
    && cp target/release/omale-example-basic /app

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /app /usr/local/bin/app
ENV OMALE_ADDR=0.0.0.0:8080
EXPOSE 8080
USER nobody
ENTRYPOINT ["app"]
