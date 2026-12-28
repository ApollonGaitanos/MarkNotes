#!/usr/bin/env bash
# Sign only the package built from this clean checkout. Never upload the key.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
key=${MARKNOTES_SIGNING_KEY:-"$HOME/.local/share/marknotes-signing/release.pem"}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
file=MarkNotes-$version-x86_64.AppImage
test -z "$(git status --porcelain)"
openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | cmp packaging/release.pub -
cd dist
grep -Fxq "  \"commit\": \"$(git rev-parse HEAD)\"," "$file.json"
grep -Fxq "  \"file\": \"$file\"," "$file.json"
grep -Fxq "  \"sha256\": \"$(sha256sum <"$file" | cut -d' ' -f1)\"" "$file.json"
cp "$file.json" latest.json
openssl pkeyutl -sign -rawin -inkey "$key" -in latest.json -out latest.json.sig
openssl pkeyutl -verify -rawin -inkey "$key" -in latest.json -sigfile latest.json.sig
echo "Ready for v$version: $file, $file.json, latest.json and latest.json.sig"
