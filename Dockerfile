# syntax=docker/dockerfile:1
# Image du Hub Subnet (issue #24 / F3) : build release du binaire unique
# (strip + LTO, voir [profile.release] de Cargo.toml), puis runtime minimal.
# Le binaire livré ne contient pas les fixtures de test (subsonic_stub vit
# hors de la lib de production, issue #59).
FROM rust:1-bookworm AS build
WORKDIR /build
# Cargo.lock commité (builds reproductibles) : build --locked.
# test-utils/ est un membre du workspace (crate de test, issue #59) : copié
# pour satisfaire cargo, mais non compilé (default-members = le Hub seul).
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY test-utils ./test-utils
RUN cargo build --release --locked --bin subnet

FROM debian:bookworm-slim
# ca-certificates : appels https vers les membres ; curl/jq : setup de la démo.
# User non-root dédié (sonar docker:S6471) : /data lui appartient pour que le
# volume nommé `hub-data` (compose) soit initialisé avec les bons droits au
# premier montage. Le service `setup` de la démo repasse en root côté compose
# (user: "0:0") car il écrit dans le bind mount hôte ./config.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl jq \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 subnet \
    && useradd --uid 1000 --gid 1000 --create-home --shell /usr/sbin/nologin subnet \
    && mkdir -p /data \
    && chown subnet:subnet /data
COPY --from=build /build/target/release/subnet /usr/local/bin/subnet
USER subnet
EXPOSE 4567
ENTRYPOINT ["subnet"]
