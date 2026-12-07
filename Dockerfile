# Production image for the reference server (examples/basic): static musl
# build, runs FROM scratch. The framework itself is a library — this image
# exists as the deployable-artifact reference for products built on it.
#
# Build context is this repo:
#   docker build -t omale-example .     # `just image`

FROM rust:1-alpine AS build
RUN apk add --no-cache build-base
COPY . /work/omale/
WORKDIR /work/omale
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/work/omale/target \
    cargo build --release -p omale-example-basic \
    && cp target/release/omale-example-basic /app

FROM scratch
COPY --from=build /app /app
ENV OMALE_ADDR=0.0.0.0:8080
EXPOSE 8080
USER 65534
ENTRYPOINT ["/app"]
