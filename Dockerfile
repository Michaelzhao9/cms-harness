# CMS Harness: one binary and one SQLite file. Data lives in /data (mount a volume there).
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked && strip target/release/cms-harness \
    && cp "$CARGO_HOME"/registry/cache/*/unix-odbc-0.1.4.crate licenses/

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --home /data harness && mkdir /data && chown harness /data
COPY --from=build /src/target/release/cms-harness /usr/local/bin/cms-harness
# unixODBC is compiled in (LGPL): its notice, its licence and its source go with the binary.
COPY --from=build /src/LICENSE /src/THIRD-PARTY-NOTICES.md /usr/share/doc/cms-harness/
COPY --from=build /src/licenses /usr/share/doc/cms-harness/licenses
USER harness
# Renders and function runs each use a thread of their own; glibc would otherwise keep an arena of freed memory
# for every one of them.
ENV HC_HOST=0.0.0.0 HC_PORT=4200 HC_DATA=/data MALLOC_ARENA_MAX=2
VOLUME /data
EXPOSE 4200
CMD ["cms-harness"]
