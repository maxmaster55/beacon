#!/bin/sh
# Builds the release tarball install.sh and self-update download, for this
# machine's architecture:
#
#   dist/beacon-linux-<arch>.tar.gz         beacon/ with beacond, web/, the
#                                           unit, and the install, uninstall
#                                           and remote server scripts
#   dist/beacon-linux-<arch>.tar.gz.sha256  its sha256, as sha256sum prints it
#
# .github/workflows/release.yml runs this and attaches both to a GitHub
# release whose tag is the workspace version (v0.2.0 for 0.2.0);
# self-update ignores drafts and pre-releases.
#
# beacond is linked with musl, so one build runs on any distribution,
# however old its glibc. That needs, besides what build-web.sh needs:
#   rustup target add x86_64-unknown-linux-musl
#   sudo apt install musl-tools
# BEACON_TARGET=aarch64-unknown-linux-musl builds arm64 on another machine,
# given that target's compiler and linker.
set -eu
cd "$(dirname "$0")/.."

target=${BEACON_TARGET:-$(uname -m)-unknown-linux-musl}
case $target in
    x86_64-*) arch=amd64 ;;
    aarch64-*) arch=arm64 ;;
    *) echo "release: Beacon publishes amd64 and arm64 only" >&2; exit 1 ;;
esac

cargo build --release --locked --target "$target" -p beacond
beacond=${CARGO_TARGET_DIR:-target}/$target/release/beacond
sh scripts/build-web.sh

# beacond refuses a release holding links; find them here first.
links=$(find web -type l)
if [ -n "$links" ]; then
    echo "release: links are not allowed in a release: $links" >&2
    exit 1
fi

stage=dist/stage-$arch
rm -rf "$stage"
mkdir -p "$stage/beacon"
cp "$beacond" "$stage/beacon/"
cp -R web "$stage/beacon/"
cp scripts/beacon.service scripts/install.sh scripts/uninstall.sh scripts/beacon-server.sh LICENSE "$stage/beacon/"

# A browser keeps the script, the wasm and the stylesheet it has until their
# address changes, so the page asks for these by a hash of what is in them,
# as deploy-web.sh does.
stamp=$(cat web/beacon.css web/pkg/beacon_web.js web/pkg/beacon_web_bg.wasm | sha256sum | cut -c1-12)
sed "s/?v=dev/?v=$stamp/g" web/index.html > "$stage/beacon/web/index.html"
if ! grep -q "?v=$stamp" "$stage/beacon/web/index.html"; then
    echo "release: web/index.html has no ?v=dev to stamp" >&2
    exit 1
fi

name=beacon-linux-$arch.tar.gz
tar --owner=0 --group=0 -czf "dist/$name" -C "$stage" beacon
rm -rf "$stage"
(cd dist && sha256sum "$name" > "$name.sha256")
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
echo "release: dist/$name ($(du -h "dist/$name" | cut -f1)). Tag it v$version: self-update compares that tag with the version built in."
