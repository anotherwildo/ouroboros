# The Ouroboros Jam session server. Build from the repository's top folder:
#   docker build -f jam/Dockerfile -t ouroboros-jam .
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends libopus-dev pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY jam ./jam
RUN cd jam && cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends libopus0 && rm -rf /var/lib/apt/lists/* \
    && useradd --system --no-create-home jam
COPY --from=build /src/jam/target/release/ouroboros-jam /usr/local/bin/ouroboros-jam
USER jam
EXPOSE 22150/udp
ENV OUROBOROS_JAM_PORT=22150
ENTRYPOINT ["/usr/local/bin/ouroboros-jam"]
