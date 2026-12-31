# Keep the version in step with rust-toolchain.toml.
FROM rust:1.95.0-alpine3.23@sha256:606fd313a0f49743ee2a7bd49a0914bab7deedb12791f3a846a34a4711db7ed2 AS build
WORKDIR /src
COPY . .
RUN cargo rustc --release --locked -p xdcc-daemon --bin xdcc-daemon -- -C link-arg=-Wl,-Map=/tmp/map && mkdir /data
# The licenses of everything linked in. Fails on anything it does not know about.
RUN <<'EOF'
set -eu
out=/out/xdcc-daemon
doc=$(rustc --print sysroot)/share/doc/rust
lib=$(rustc --print target-libdir)
install -D -t $out target/release/xdcc-daemon
cp LICENSE packaging/xdcc-daemon.service $out/

cargo tree --locked -p xdcc-daemon -e normal,build --prefix none -f '{p}' >/tmp/tree
awk '$1 != "xdcc-daemon" { print $1 "-" substr($2, 2) }' /tmp/tree | sort -u >/tmp/crates
test -s /tmp/crates
for crate in $(cat /tmp/crates); do
    cd "$CARGO_HOME"/registry/src/*/"$crate"
    find . -type f \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'copyright*' \
        -o -iname 'notice*' -o -iname 'unlicense*' \) >/tmp/files
    test -s /tmp/files || { echo "no license file: $crate" >&2; exit 1; }
    while read -r file; do install -D -m 644 "$file" "$out/licenses/$crate/$file"; done </tmp/files
done
cd /src

mkdir $out/licenses/rust $out/licenses/musl
gzip -9nc "$doc/COPYRIGHT.html" >$out/licenses/rust/COPYRIGHT.html.gz
for name in MIT Apache-2.0 BSD-2-Clause Unicode-3.0 LLVM-exception NCSA; do
    cp "$doc/licenses/$name.txt" $out/licenses/rust/
done
grep -qa '1\.2\.5' "$lib"/self-contained/libc.a || { echo "musl is not 1.2.5" >&2; exit 1; }
cp packaging/musl-COPYRIGHT $out/licenses/musl/COPYRIGHT

# grep fails on a map without LOAD lines.
grep '^LOAD ' /tmp/map >/tmp/loads
while read -r _ file; do
    case $file in
        "linker stubs" | /src/target/* | /tmp/rustc*) ;;
        "$lib"/lib*.rlib)
            name=${file##*/lib}
            name=${name%-*}
            case $name in
                alloc | compiler_builtins | core | panic_unwind | rustc_std_workspace_* | std | std_detect | unwind) ;;
                *) grep -q "crates\.io/crates/$(echo "$name" | sed 's/[_-]/[_-]/g')/" "$doc/COPYRIGHT.html" ||
                    { echo "not in the Rust COPYRIGHT: $name" >&2; exit 1; } ;;
            esac ;;
        "$lib"/self-contained/crt1.o | "$lib"/self-contained/rcrt1.o | "$lib"/self-contained/crti.o | \
        "$lib"/self-contained/crtn.o | "$lib"/self-contained/crtbegin.o | "$lib"/self-contained/crtbeginS.o | \
        "$lib"/self-contained/crtend.o | "$lib"/self-contained/crtendS.o | "$lib"/self-contained/libc.a | \
        "$lib"/self-contained/libunwind.a) ;;
        *) echo "unexpected in the link: $file" >&2; exit 1 ;;
    esac
done </tmp/loads

tar -C /out -czf "/out/xdcc-daemon-$(uname -m).tar.gz" xdcc-daemon
EOF

# `--target archive --output <dir>` writes the tarball there.
FROM scratch AS archive
COPY --from=build /out/xdcc-daemon-*.tar.gz /

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
LABEL org.opencontainers.image.source=https://github.com/jdrouet/xdcc
COPY --from=build /out/xdcc-daemon/xdcc-daemon /usr/local/bin/
COPY --from=build /out/xdcc-daemon/LICENSE /usr/share/doc/xdcc-daemon/
COPY --from=build /out/xdcc-daemon/licenses /usr/share/doc/xdcc-daemon/licenses
# A new named volume takes the owner of this directory.
COPY --from=build --chown=65532:65532 /data /data
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/xdcc-daemon"]
CMD ["/etc/xdcc.toml"]
