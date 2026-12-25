#!/bin/sh
# Installs Beacon on Debian, Ubuntu or Raspberry Pi OS, as root:
#
#   curl -fsSL https://raw.githubusercontent.com/maxmaster55/beacon/main/scripts/install.sh | sudo sh
#
# It installs the tools Beacon drives (nftables, dnsmasq, hostapd and the
# like) and Beacon's latest release, which runs as root under
# beacon.service with its page on port 8788. The network stays as it is
# until you choose ports on that page and press Apply. Run it again to
# update Beacon.
#
# Options:
#   --yes            continue on a distribution other than Debian, Ubuntu or
#                    Raspberry Pi OS
#   --port N         serve the page on this port instead of 8788
#   --with-sing-box  also install sing-box, which "Remote server" needs
#   --from FILE      install this release tarball instead of downloading one
#   --print-unit     print the unit this machine would get, and its
#                    architecture, and change nothing
#   --check          check the system and architecture, and change nothing
#
# For tests: BEACON_UNAME_M stands in for `uname -m`, and BEACON_OS_RELEASE
# for /etc/os-release.
set -eu

REPO=maxmaster55/beacon
DATA=/var/lib/beacon
SHARE=/usr/local/share/beacon
BIN=/usr/local/bin
UNIT=/etc/systemd/system/beacon.service
# dnsmasq-base is dnsmasq without a service of its own, which would take the
# DNS port as soon as it is installed.
PACKAGES="ca-certificates curl tar iproute2 iputils-ping traceroute nftables dnsmasq-base hostapd iw wireguard-tools ppp"

say() { printf '%s\n' "$*"; }
die() { printf 'install: %s\n' "$*" >&2; exit 1; }

yes=no
port=
sing_box=no
from=
mode=install
while [ $# -gt 0 ]; do
    case $1 in
        --yes) yes=yes ;;
        --port)
            [ $# -ge 2 ] || die "--port needs a number"
            port=$2
            shift
            ;;
        --with-sing-box) sing_box=yes ;;
        --from)
            [ $# -ge 2 ] || die "--from needs a tarball"
            from=$2
            shift
            ;;
        --print-unit) mode=print ;;
        --check) mode=check ;;
        -h | --help)
            sed -n '2,/^set -eu/p' "$0" | sed '$d; s/^# \{0,1\}//'
            exit 0
            ;;
        *) die "unknown option $1; try --help" ;;
    esac
    shift
done
case $port in
    '') ;;
    *[!0-9]* | ??????*) die "--port takes a number from 1 to 65535" ;;
    *) { [ "$port" -ge 1 ] && [ "$port" -le 65535 ]; } || die "--port takes a number from 1 to 65535" ;;
esac

# The release name for this machine.
arch() {
    machine=${BEACON_UNAME_M:-$(uname -m)}
    case $machine in
        x86_64 | amd64) echo amd64 ;;
        aarch64 | arm64) echo arm64 ;;
        *) die "this is a $machine machine; Beacon publishes releases for amd64 and arm64 only. Build it from source with cargo." ;;
    esac
}

# Debian, Ubuntu and Raspberry Pi OS have the packages above. OpenWrt has no
# systemd and is a router already. Anything else continues with --yes.
check_system() {
    [ "$(uname -s)" = Linux ] || die "Beacon runs on Linux."
    os=${BEACON_OS_RELEASE:-/etc/os-release}
    id=$( (. "$os" 2>/dev/null && echo "${ID:-unknown}") || echo unknown)
    case $id in
        debian | ubuntu | raspbian) ;;
        openwrt) die "OpenWrt is not a system Beacon installs on: Beacon needs systemd." ;;
        *)
            say "Beacon's installer knows Debian, Ubuntu and Raspberry Pi OS; this is $id."
            [ "$yes" = yes ] || die "run again with --yes to install anyway."
            ;;
    esac
}

# The checked-in unit, with the port asked for.
unit() {
    [ -f "$1" ] || die "$1 is missing; run this from the repository or the release folder."
    written=$(sed "s|--bind 0\.0\.0\.0:8788 |--bind 0.0.0.0:${port:-8788} |" "$1")
    printf '%s\n' "$written" | grep -qF -- "--bind 0.0.0.0:${port:-8788} " || die "the unit has no --bind line to change"
    printf '%s\n' "$written"
}

# The port in the installed unit.
unit_port() {
    sed -n 's|^ExecStart=.*--bind [^ ]*:\([0-9]*\).*|\1|p' "$UNIT" | head -n 1
}

# Replaces web with the release's copy, keeping it whole until the new one
# is in place.
put_web() {
    rm -rf "$SHARE/web.new" "$SHARE/web.old"
    cp -R "$release/web" "$SHARE/web.new"
    [ ! -e "$SHARE/web" ] || mv "$SHARE/web" "$SHARE/web.old"
    mv "$SHARE/web.new" "$SHARE/web"
    rm -rf "$SHARE/web.old"
}

here=$(cd "$(dirname "$0")" 2>/dev/null && pwd || echo .)

# Everything runs from main, so a download cut short runs nothing.
main() {
if [ "$mode" = print ]; then
    architecture=$(arch)
    say "architecture: $architecture" >&2
    unit "$here/beacon.service"
    exit 0
fi
if [ "$mode" = check ]; then
    check_system
    architecture=$(arch)
    say "architecture: $architecture"
    exit 0
fi

[ "$(id -u)" = 0 ] || die "run this as root (sudo sh install.sh)."
check_system
architecture=$(arch)
[ -d /run/systemd/system ] || die "Beacon runs as a systemd service and shapes the network with systemd-networkd; this machine did not start with systemd."

# Anything already there is looked at before anything changes.
if [ -f "$UNIT" ]; then
    grep -q "^ExecStart=$BIN/beacond " "$UNIT" ||
        die "$UNIT is there already and does not run $BIN/beacond, so it is not this installer's. Stop that Beacon and move the file away, then run this again. A new install keeps its data in $DATA."
    [ -z "$port" ] || [ "$port" = "$(unit_port)" ] ||
        die "Beacon is installed already, on port $(unit_port). Change --bind in $UNIT instead of using --port."
elif command -v ss >/dev/null 2>&1 && [ -n "$(ss -Hltn "sport = :${port:-8788}" 2>/dev/null)" ]; then
    die "something already listens on port ${port:-8788}. If that is a Beacon you started yourself, stop it first; otherwise choose another port with --port."
fi

say "Installing what Beacon drives: $PACKAGES"
if command -v apt-get >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive apt-get update -q </dev/null
    # shellcheck disable=SC2086
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends $PACKAGES </dev/null
else
    say "There is no apt-get here: install these, or what they are called here, yourself."
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -z "$from" ]; then
    name=beacon-linux-$architecture.tar.gz
    url=https://github.com/$REPO/releases/latest/download/$name
    say "Downloading $url"
    curl -fsSL -o "$work/$name" "$url" || die "the download failed. There may be no release for $architecture: https://github.com/$REPO/releases"
    curl -fsSL -o "$work/$name.sha256" "$url.sha256" || die "the release's checksum could not be downloaded."
    (cd "$work" && sha256sum -c "$name.sha256") || die "the download does not match its checksum."
    from=$work/$name
fi
tar --no-same-owner -xzf "$from" -C "$work"
release=$work/beacon
{ [ -f "$release/beacond" ] && [ -f "$release/web/index.html" ]; } || die "$from is not a Beacon release."

mkdir -p "$SHARE"
# Tried before it replaces one that works.
install -m 0755 "$release/beacond" "$BIN/.beacond.new"
if ! version=$("$BIN/.beacond.new" --version); then
    rm -f "$BIN/.beacond.new"
    die "this release does not run on this machine; nothing was replaced."
fi
put_web
mv "$BIN/.beacond.new" "$BIN/beacond"
install -m 0755 "$release/uninstall.sh" "$BIN/beacon-uninstall"
# Settings hold passwords and keys.
install -d -m 0700 "$DATA" /etc/beacon
if [ "$sing_box" = yes ]; then
    sh "$release/beacon-server.sh" --install-only
fi

# A unit from an earlier run keeps its port and flags: running the installer
# again updates Beacon and changes nothing else.
if [ -f "$UNIT" ]; then
    say "Keeping $UNIT as it is; delete it first to have it written again."
else
    unit "$release/beacon.service" > "$UNIT.new"
    mv "$UNIT.new" "$UNIT"
fi
systemctl daemon-reload
systemctl enable beacon.service
systemctl restart beacon.service

# Beacon puts a network it already runs back first, which takes a while.
port=$(unit_port)
bind=$(sed -n 's|^ExecStart=.*--bind \([^ ]*\):[0-9]*.*|\1|p' "$UNIT" | head -n 1)
[ "$bind" != 0.0.0.0 ] || bind=127.0.0.1
tries=0
until curl -fs --noproxy '*' -o /dev/null "http://$bind:$port/api/session"; do
    tries=$((tries + 1))
    [ "$tries" -lt 60 ] || die "Beacon was installed but its page does not answer. What it says: journalctl -u beacon"
    sleep 1
done

address=$(hostname -I 2>/dev/null | awk '{print $1}')
say ""
say "Beacon ${version#beacond } is running: http://${address:-this-machine}:$port"
# Only a Beacon without a password prints a code.
run=$(systemctl show -p InvocationID --value beacon.service 2>/dev/null || true)
code=$(journalctl -o cat "_SYSTEMD_INVOCATION_ID=$run" 2>/dev/null | sed -n 's/.*setup code: \([0-9]\{6\}\).*/\1/p' | tail -n 1)
if [ -n "$code" ]; then
    say "Open it to choose a password. From another machine it asks for this setup code: $code"
fi
for other in dnsmasq hostapd; do
    if systemctl is-active --quiet "$other.service" 2>/dev/null; then
        say "Note: $other.service is running here. Beacon runs its own $other, so stop that one before you apply: systemctl disable --now $other"
    fi
done
say "Your network is as it was: Beacon changes it when you choose ports and press"
say "Apply. Before the first time, read \"Before Beacon touches a real network\" at"
say "https://github.com/$REPO#before-beacon-touches-a-real-network"
say "Uninstall with beacon-uninstall."
}

main
