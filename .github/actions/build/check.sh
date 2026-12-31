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
container=$(docker create xdcc)
docker cp "$container:/usr/share/doc/xdcc-daemon/licenses" "$tmp/image-licenses"
docker rm "$container"
diff -r "$dir/licenses" "$tmp/image-licenses"

trap 'sudo journalctl -u xdcc-daemon --no-pager' ERR
sudo useradd --system --user-group --no-create-home --home-dir /var/lib/xdcc --shell /usr/sbin/nologin xdcc
sudo install "$dir/xdcc-daemon" /usr/local/bin/
sudo install -d -g xdcc -m 750 /etc/xdcc
token=made-up-token-16
echo "$token" | sudo install -g xdcc -m 640 /dev/stdin /etc/xdcc/web.token
sudo install -g xdcc -m 640 /dev/stdin /etc/xdcc/xdcc.toml <<'EOF'
[web]
token_file = "/etc/xdcc/web.token"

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

status() { curl -s --max-time 10 -o /dev/null -w '%{http_code}' "$@"; }
serves_the_page() {
    local url=http://127.0.0.1:8080
    curl -sS --max-time 10 --retry 30 --retry-delay 1 --retry-connrefused -o /dev/null $url/
    test "$(status $url/api/token)" = 401
    test "$(status -H "Authorization: Bearer $token" $url/api/token)" = 204
    curl -sSf --max-time 10 $url/ | grep -F '<title>Search packs - xdcc</title>'
    test "$(sudo journalctl -u xdcc-daemon --no-pager | grep -cF "$token" || true)" = 0
}

wait_for runs
serves_the_page
sudo systemctl kill -s KILL xdcc-daemon
wait_for restarted
sudo systemctl stop xdcc-daemon
test "$(property Result)" = success

# The Debian package, starting from the manual installation above.
deb=$PWD/dist/xdcc-daemon_$(dpkg --print-architecture).deb
version=$("$dir/xdcc-daemon" --version | cut -d' ' -f2)
bash packaging/deb/build.sh dist/*.tar.gz "$tmp/check.deb" "$version~check"

dpkg-deb -x "$deb" "$tmp/deb"
cmp "$dir/xdcc-daemon" "$tmp/deb/usr/bin/xdcc-daemon"
sed -e 's|/usr/bin/|/usr/local/bin/|' -e '\|^ConditionPathExists=/etc/xdcc/xdcc.toml$|d' \
    "$tmp/deb/usr/lib/systemd/system/xdcc-daemon.service" | diff - packaging/xdcc-daemon.service
diff -r "$dir/licenses" "$tmp/deb/usr/share/doc/xdcc-daemon/licenses"

install_package() { sudo apt-get install -y "$1"; }
purge_package() { sudo apt-get purge -y xdcc-daemon; }
program() { sudo readlink "/proc/$(property MainPID)/exe"; }
config=/etc/xdcc/xdcc.toml
db=/var/lib/xdcc/xdcc.db
unit=/etc/systemd/system/xdcc-daemon.service
enablement=/etc/systemd/system/multi-user.target.wants/xdcc-daemon.service
fingerprint() { sudo sha256sum "$@" && sudo stat -c '%U:%G %a' "$@"; }

# Refused while the manual unit is there.
sudo systemctl start xdcc-daemon
wait_for runs
pid=$(property MainPID)
config_before=$(fingerprint $config)
before=$(fingerprint $unit $config)
if install_package "$deb" >"$tmp/refusal" 2>&1; then exit 1; fi
grep 'manual installation' "$tmp/refusal"
test "$(property MainPID)" = "$pid"
test "$(fingerprint $unit $config)" = "$before"
test ! -e /usr/bin/xdcc-daemon

# The commands of the refusal message.
sudo systemctl disable --now xdcc-daemon
sudo rm $unit /usr/local/bin/xdcc-daemon
sudo systemctl daemon-reload
install_package "$tmp/check.deb"
wait_for runs
serves_the_page
test "$(program)" = /usr/bin/xdcc-daemon
test "$(fingerprint $config)" = "$config_before"

pid=$(property MainPID)
before=$(fingerprint $config)
inode=$(sudo stat -c %i $db)
install_package "$deb"
wait_for runs
serves_the_page
test "$(property MainPID)" != "$pid"
test "$(dpkg-query -W -f='${Version}' xdcc-daemon)" = "$(dpkg-deb -f "$deb" Version)"
test "$(fingerprint $config)" = "$before"
test "$(sudo stat -c %i $db)" = "$inode"

sudo apt-get remove -y xdcc-daemon
test "$(property ActiveState)" = inactive
test ! -e /usr/bin/xdcc-daemon
sudo test -e $config -a -e $db

# Purge leaves the data and enablement of a manual installation alone.
sudo rm -f $unit
sudo install "$dir/xdcc-daemon" /usr/local/bin/
sudo install -m 644 "$dir/xdcc-daemon.service" $unit
sudo systemctl daemon-reload
sudo systemctl reenable xdcc-daemon
purge_package
sudo test -e $config -a -e $db
systemctl is-enabled xdcc-daemon
sudo systemctl disable --now xdcc-daemon
sudo rm $unit /usr/local/bin/xdcc-daemon
sudo systemctl daemon-reload

# Purge takes everything but the user.
sudo cp $config "$tmp/config"
sudo cp /etc/xdcc/web.token "$tmp/token"
install_package "$deb"
# The disable above is remembered as the administrator's choice.
sudo systemctl enable --now xdcc-daemon
wait_for runs
test -L $enablement
purge_package
test ! -e /etc/xdcc
test ! -e /var/lib/xdcc
test ! -e $enablement -a ! -L $enablement
test ! -e $unit -a ! -L $unit
id xdcc

# Fresh install, without a configuration.
sudo userdel xdcc
install_package "$deb" 2>&1 | tee "$tmp/fresh"
grep -F $config "$tmp/fresh"
test "$(property ActiveState)" = inactive
test "$(property ConditionResult)" = no
test "$(property NRestarts)" = 0
systemctl is-enabled xdcc-daemon
test "$(stat -c '%U:%G %a' /etc/xdcc)" = "root:xdcc 750"
test "$(sudo stat -c '%U:%G %a' /etc/xdcc/xdcc.env)" = "root:root 600"
sudo install -g xdcc -m 640 "$tmp/config" $config
sudo install -g xdcc -m 640 "$tmp/token" /etc/xdcc/web.token
sudo systemctl start xdcc-daemon
wait_for runs
serves_the_page
purge_package

# Without systemd.
for image in \
    debian:12-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c \
    debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979; do
    docker run --rm --network none -v "$PWD/dist:/dist:ro" "$image" sh -ec '
        dpkg -i "/dist/xdcc-daemon_$(dpkg --print-architecture).deb"
        xdcc-daemon --version
        id xdcc
        dpkg -P xdcc-daemon
        test ! -e /etc/xdcc'
done
