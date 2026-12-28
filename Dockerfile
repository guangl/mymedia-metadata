FROM rust:slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY core/ core/
COPY providers/ providers/
COPY src/ src/
RUN cargo build --locked --release -p mymedia-metadata
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY LICENSE NOTICE THIRD_PARTY.md /usr/share/doc/mymedia-metadata/
COPY --from=build /src/target/release/mymedia-metadata /usr/local/bin/
LABEL org.opencontainers.image.source="https://github.com/guangl/mymedia-metadata" \
      org.opencontainers.image.licenses="Apache-2.0"
ENV MYMEDIA_BIND=0.0.0.0:8789
EXPOSE 8789
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/mymedia-metadata"]
