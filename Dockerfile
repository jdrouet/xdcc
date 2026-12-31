# Keep the version in step with rust-toolchain.toml.
FROM rust:1.95.0-slim-trixie@sha256:e14e87345b4d5964ddcc3491d27ee046a0f23820f340c3c1e24da6880141f7c0 AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p xdcc-daemon && mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
LABEL org.opencontainers.image.source=https://github.com/jdrouet/xdcc
COPY --from=build /src/target/release/xdcc-daemon /usr/local/bin/
# A new named volume takes the owner of this directory.
COPY --from=build --chown=65532:65532 /data /data
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/xdcc-daemon"]
CMD ["/etc/xdcc.toml"]
