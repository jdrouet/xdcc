# Keep the version in step with rust-toolchain.toml.
FROM rust:1.95.0-alpine3.23@sha256:606fd313a0f49743ee2a7bd49a0914bab7deedb12791f3a846a34a4711db7ed2 AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p xdcc-daemon && mkdir /data

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
LABEL org.opencontainers.image.source=https://github.com/jdrouet/xdcc
COPY --from=build /src/target/release/xdcc-daemon /usr/local/bin/
# A new named volume takes the owner of this directory.
COPY --from=build --chown=65532:65532 /data /data
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/xdcc-daemon"]
CMD ["/etc/xdcc.toml"]
