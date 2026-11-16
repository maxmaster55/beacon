#!/bin/sh
# Copies the built frontend to a running Beacon.
#
#   sh scripts/build-web.sh
#   sh scripts/deploy-web.sh [user@host:/folder/beacond/serves]
#
# The destination is the folder `beacond --web` points at. Without an
# argument it is $BEACON_DEPLOY, or else the first line of `.deploy`, a
# file git ignores. Only the page is copied: `beacond` keeps running.
#
# A browser keeps the script, the wasm and the stylesheet it already has
# until their address changes. So the index.html that is uploaded asks for
# them as `?v=` plus a hash of their contents; the one in the repository
# says `?v=dev` and never needs editing.
set -eu
cd "$(dirname "$0")/.."

dest=${1:-${BEACON_DEPLOY:-}}
if [ -z "$dest" ] && [ -f .deploy ]; then
    dest=$(sed -n 1p .deploy)
fi
if [ -z "$dest" ]; then
    echo "deploy-web: no destination. Pass user@host:/folder, or put it in .deploy" >&2
    exit 1
fi
dest=${dest%/}

for file in web/pkg/beacon_web.js web/pkg/beacon_web_bg.wasm; do
    if [ ! -f "$file" ]; then
        echo "deploy-web: $file is missing; run sh scripts/build-web.sh" >&2
        exit 1
    fi
done
newer=$(find crates/web/src crates/proto/src crates/web/Cargo.toml -newer web/pkg/beacon_web_bg.wasm -type f | head -n 1)
if [ -n "$newer" ]; then
    echo "deploy-web: $newer changed after web/pkg was built; run sh scripts/build-web.sh" >&2
    exit 1
fi

version=$(cat web/beacon.css web/pkg/beacon_web.js web/pkg/beacon_web_bg.wasm | sha256sum | cut -c1-12)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sed "s/?v=dev/?v=$version/g" web/index.html > "$work/index.html"
if ! grep -q "?v=$version" "$work/index.html"; then
    echo "deploy-web: web/index.html has no ?v=dev to stamp" >&2
    exit 1
fi

# The files first and the page that asks for them last, so nobody is sent
# to a version that has not arrived yet.
scp -q web/pkg/beacon_web.js web/pkg/beacon_web_bg.wasm "$dest/pkg/"
scp -q web/beacon.css web/icon.svg web/manifest.webmanifest "$dest/"
scp -q "$work/index.html" "$dest/index.html"
echo "deploy-web: $dest now serves version $version"
