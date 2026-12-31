#!/usr/bin/env bash
# Packages the release archive without rebuilding; run it on the target architecture.
set -euo pipefail
umask 022

if (($# < 2)); then
    echo "usage: $0 <archive.tar.gz> <output.deb> [version]" >&2
    exit 2
fi
archive=$(realpath "$1")
output=$(realpath -m "$2")
cd "$(dirname "$0")/../.."

release=${CARGO_TARGET_DIR:-target}/release
rm -rf target/deb
mkdir -p target/deb "$release"
tar -xzf "$archive" -C target/deb

unit=target/deb/xdcc-daemon.service
sed -e 's|/usr/local/bin/|/usr/bin/|' \
    -e 's|^\[Unit\]$|&\nConditionPathExists=/etc/xdcc/xdcc.toml|' \
    target/deb/xdcc-daemon/xdcc-daemon.service >$unit
if ! grep -q '^ExecStart=/usr/bin/xdcc-daemon ' $unit ||
    ! grep -qx 'ConditionPathExists=/etc/xdcc/xdcc.toml' $unit; then
    echo "could not adapt the unit of the archive" >&2
    exit 1
fi

cp target/deb/xdcc-daemon/xdcc-daemon "$release/"
cargo deb -p xdcc-daemon --no-build --no-strip --output "$output" ${3:+--deb-version "$3"}
