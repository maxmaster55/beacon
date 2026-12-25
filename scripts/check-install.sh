#!/bin/sh
# Checks scripts/install.sh without installing anything: the unit it would
# write, and the machines and systems it takes, against stand-ins for uname
# and os-release. No cargo needed: sh scripts/check-install.sh
set -u
cd "$(dirname "$0")/.."
install=scripts/install.sh
failed=0
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check() {
    name=$1
    shift
    if "$@" >/dev/null 2>&1; then
        echo "ok    $name"
    else
        echo "FAIL  $name"
        failed=1
    fi
}
fails() { ! "$@"; }
unit() { BEACON_UNAME_M=${machine:-x86_64} sh "$install" --print-unit "$@"; }
system() {
    printf 'ID=%s\n' "$1" > "$work/os-release"
    shift
    BEACON_OS_RELEASE=$work/os-release BEACON_UNAME_M=x86_64 sh "$install" --check "$@"
}

for script in install uninstall release; do
    check "$script.sh is a script sh can read" sh -n "scripts/$script.sh"
done

unit > "$work/unit" 2> "$work/said"
check "the default unit is scripts/beacon.service" cmp "$work/unit" scripts/beacon.service
check "it prints the architecture" grep -qx "architecture: amd64" "$work/said"
unit --port 9000 > "$work/port" 2>/dev/null
check "--port changes the port" grep -q -- "--bind 0.0.0.0:9000 " "$work/port"
check "and nothing else" test "$(diff "$work/port" scripts/beacon.service | grep -c '^<')" = 1
for port in 0 65536 http 80x 1000000; do
    check "--port $port is refused" fails unit --port "$port"
done
for machine in armv7l riscv64 mips; do
    check "$machine is refused" fails unit
done
machine=aarch64
check "a 64-bit Arm machine is taken" unit

for id in debian ubuntu raspbian; do
    check "$id is taken" system "$id"
done
check "OpenWrt is refused" fails system openwrt --yes
check "another system needs --yes" fails system fedora
check "and continues with it" system fedora --yes

# A download cut off anywhere must run nothing: only the last line acts.
check "the last line starts it all" test "$(tail -n 1 $install)" = main

exit $failed
