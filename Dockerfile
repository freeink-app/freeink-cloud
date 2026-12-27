FROM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked --package freeink-cloud \
    && mkdir -p /out/data /out/backup \
    && cp target/release/freeink-cloud /out/

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
LABEL org.opencontainers.image.source=https://github.com/freeink-app/freeink-cloud \
      org.opencontainers.image.licenses=AGPL-3.0-only
COPY --from=build /out/freeink-cloud /usr/local/bin/freeink-cloud
# New volumes take over the owner of these folders.
COPY --from=build --chown=nonroot:nonroot /out/data /data
COPY --from=build --chown=nonroot:nonroot /out/backup /backup
# SQLite needs room for large temporary files, and the rest of the container cannot be written.
ENV FREEINK_DATA=/data FREEINK_BIND=0.0.0.0:8080 SQLITE_TMPDIR=/data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s CMD ["freeink-cloud", "health"]
ENTRYPOINT ["freeink-cloud"]
CMD ["serve"]
