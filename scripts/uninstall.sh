#!/bin/sh
# Removes what scripts/install.sh installed, as root. The installer puts
# this script at /usr/local/bin/beacon-uninstall.
#
# If Beacon runs your network, handing out addresses, DNS and Wi-Fi stop at
# once. Its firewall and network ports stay until you restart the machine,
# so that this does not cut you off half way; after that the machine is as
# it was before Beacon.
#
# Beacon's settings and history (/var/lib/beacon, /etc/beacon) stay, and so
# do the packages, and sing-box if you had it installed.
#
# Options:
#   --purge   also delete /var/lib/beacon and /etc/beacon
set -eu

UNIT=/etc/systemd/system/beacon.service

say() { printf '%s\n' "$*"; }
die() { printf 'uninstall: %s\n' "$*" >&2; exit 1; }

purge=no
for arg in "$@"; do
    case $arg in
        --purge) purge=yes ;;
        -h | --help)
            sed -n '2,/^set -eu/p' "$0" | sed '$d; s/^# \{0,1\}//'
            exit 0
            ;;
        *) die "unknown option $arg; try --help" ;;
    esac
done
[ "$(id -u)" = 0 ] || die "run this as root."
# Refuse before anything changes, so a refused uninstall removes nothing.
if [ -f "$UNIT" ] && ! grep -q '^ExecStart=/usr/local/bin/beacond ' "$UNIT"; then
    die "$UNIT does not run /usr/local/bin/beacond, so it is not what install.sh installed."
fi

ran=no
[ ! -e /sys/class/net/br-lan ] || ran=yes
systemctl disable --now beacon.service 2>/dev/null || true
rm -f "$UNIT"
systemctl daemon-reload 2>/dev/null || true
rm -f /usr/local/bin/beacond /usr/local/bin/beacond.prev /usr/local/bin/.beacond.new
rm -rf /usr/local/share/beacon
# Left from an update that was downloaded but not installed.
rm -rf /var/lib/beacon/update
# Hands the ports back to NetworkManager, from the next start of the machine.
rm -f /etc/NetworkManager/conf.d/90-beacon-router.conf
say "Beacon is removed."
if [ "$purge" = yes ]; then
    # Whatever a link points at was put there by someone else.
    for folder in /var/lib/beacon /etc/beacon; do
        if [ -L "$folder" ]; then rm -f "$folder"; else rm -rf "$folder"; fi
    done
    say "Its settings and history are deleted too."
else
    say "Its settings and history in /var/lib/beacon and /etc/beacon are kept; beacon-uninstall --purge deletes them."
fi
if [ "$ran" = yes ]; then
    say "Restart the machine to take Beacon's firewall and network ports away."
fi
if [ "$purge" = yes ]; then
    rm -f /usr/local/bin/beacon-uninstall
fi
