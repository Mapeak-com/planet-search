FROM rust:1-bookworm AS build

ARG VERSION=1.0-dev

WORKDIR /app

COPY . .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    PLANET_SEARCH_VERSION=$VERSION cargo build --release --locked \
    && cp target/release/planet-search /usr/local/bin/planet-search

FROM debian:bookworm-slim

ARG VERSION=1.0-dev

LABEL org.opencontainers.image.title="planet-search"
LABEL org.opencontainers.image.source="https://github.com/Mapeak-com/planet-search"
LABEL org.opencontainers.image.version="$VERSION"

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=build /usr/local/bin/planet-search /usr/local/bin/planet-search

VOLUME [ "/data" ]

ENTRYPOINT [ "planet-search" ]
