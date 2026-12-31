#!/usr/bin/env bash
# Checks dist/ against the repo and the xdcc image, then installs it: only on a throwaway systemd host.
set -euo pipefail

tmp=$(mktemp -d)
tar -xzf dist/*.tar.gz -C "$tmp"
test "$(ls -A "$tmp")" = xdcc-daemon
dir=$tmp/xdcc-daemon

"$dir/xdcc-daemon" --version
cmp "$dir/LICENSE" LICENSE
cmp "$dir/xdcc-daemon.service" packaging/xdcc-daemon.service
test -s "$dir/licenses/musl/COPYRIGHT"
test -s "$dir/licenses/rust/COPYRIGHT.html.gz"
test -s "$dir"/licenses/aws-lc-sys-*/LICENSE
container=$(docker create xdcc)
docker cp "$container:/usr/share/doc/xdcc-daemon/licenses" "$tmp/image-licenses"
docker rm "$container"
diff -r "$dir/licenses" "$tmp/image-licenses"

trap 'sudo journalctl -u xdcc-daemon --no-pager' ERR
sudo useradd --system --user-group --no-create-home --home-dir /var/lib/xdcc --shell /usr/sbin/nologin xdcc
sudo install "$dir/xdcc-daemon" /usr/local/bin/
sudo install -d -g xdcc -m 750 /etc/xdcc
sudo install -g xdcc -m 640 /dev/stdin /etc/xdcc/xdcc.toml <<'EOF'
[networks.alpha]
host = "127.0.0.1"
port = 1
tls = false
nickname = "finder"
[[networks.alpha.channels]]
name = "#one"
EOF
sudo install -m 600 /dev/null /etc/xdcc/xdcc.env
sudo install -m 644 "$dir/xdcc-daemon.service" /etc/systemd/system/
sudo systemd-analyze verify /etc/systemd/system/xdcc-daemon.service
sudo systemctl enable --now xdcc-daemon

property() { systemctl show -p "$1" --value xdcc-daemon; }
# The user changes shortly after the start.
runs() { [ "$(property ActiveState)" = active ] && [ "$(stat -c %U "/proc/$(property MainPID)")" = xdcc ]; }
restarted() { [ "$(property NRestarts)" = 1 ] && runs; }
wait_for() {
    local deadline=$((SECONDS + 60))
    until "$1"; do
        ((SECONDS < deadline)) || { echo "timed out: $1" >&2; return 1; }
        sleep 1
    done
}

wait_for runs
sudo systemctl kill -s KILL xdcc-daemon
wait_for restarted
sudo systemctl stop xdcc-daemon
test "$(property Result)" = success
