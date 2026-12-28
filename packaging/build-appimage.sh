#!/usr/bin/env bash
# Builds dist/MarkNotes-<version>-x86_64.AppImage from the current commit.
# Needs cargo, git, curl and desktop-file-validate. Installs nothing: the tools
# below are kept in target/appimage/. The app itself is never started.
set -euo pipefail

# Official AppImage releases, pinned. The network is used only when a file with
# this checksum is not there yet.
TOOL_URL=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
TOOL_SHA=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

NAME=markdown-notes
# What the program may link to directly. Everything here belongs to the system.
ALLOWED="ld-linux-x86-64.so.2 libc.so.6 libgcc_s.so.1 libm.so.6"

die() { echo "build-appimage: $*" >&2; exit 1; }

cd "$(dirname "$(readlink -f "$0")")/.."
root=$PWD
[ "$(uname -m)" = x86_64 ] || die "only x86_64 is supported"
[ -z "$(git status --porcelain)" ] || die "commit your changes first, so that the package matches a commit"
commit=$(git rev-parse HEAD)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
export SOURCE_DATE_EPOCH
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export LC_ALL=C TZ=UTC
umask 022

work=$root/target/appimage
tools=$work/tools
app=$work/AppDir
mkdir -p "$tools"

fetch() { # url sha file
    if ! echo "$2  $3" | sha256sum --check --status 2>/dev/null; then
        curl --fail --silent --show-error --location --proto '=https' -o "$3.part" "$1"
        echo "$2  $3.part" | sha256sum --check --status || die "wrong checksum for $1"
        mv "$3.part" "$3"
    fi
    chmod +x "$3"
}
fetch "$TOOL_URL" "$TOOL_SHA" "$tools/appimagetool"
fetch "$RUNTIME_URL" "$RUNTIME_SHA" "$tools/runtime"
# Unpacked, so that FUSE is not needed.
rm -rf "$tools/squashfs-root"
(cd "$tools" && ./appimagetool --appimage-extract >/dev/null)

export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
MARKDOWN_NOTES_COMMIT=$commit cargo build --release --locked
binary=$root/target/release/$NAME

needed=$(readelf -d "$binary" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p')
for lib in $needed; do
    case " $ALLOWED " in *" $lib "*) ;; *) die "unexpected library: $lib" ;; esac
done
# Weak symbols are optional and do not raise the requirement.
glibc=$(objdump -T "$binary" | grep -v ' w ' | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)

rm -rf "$app"
install -Dm755 "$binary" "$app/usr/bin/$NAME"
install -Dm644 "packaging/$NAME.desktop" "$app/usr/share/applications/$NAME.desktop"
install -Dm644 "packaging/$NAME.svg" "$app/usr/share/icons/hicolor/scalable/apps/$NAME.svg"
install -Dm644 assets/fonts/OFL.txt "$app/usr/share/licenses/$NAME/OFL.txt"
install -d "$app/usr/share/doc/$NAME"
cat >"$app/usr/share/doc/$NAME/BUILD.txt" <<INFO
version: $version
commit: $commit
rustc: $(rustc --version)
needs: ${glibc/_/ } or newer
INFO
ln -s "usr/bin/$NAME" "$app/AppRun"
ln -s "usr/share/applications/$NAME.desktop" "$app/$NAME.desktop"
ln -s "usr/share/icons/hicolor/scalable/apps/$NAME.svg" "$app/$NAME.svg"
ln -s "$NAME.svg" "$app/.DirIcon"
desktop-file-validate "$app/$NAME.desktop"
find "$app" -exec touch --no-dereference --date="@$SOURCE_DATE_EPOCH" {} +

mkdir -p dist
file=MarkNotes-$version-x86_64.AppImage
out=$work/$file
rm -f "$out"
ARCH=x86_64 "$tools/squashfs-root/AppRun" --no-appstream \
    --runtime-file "$tools/runtime" --mksquashfs-opt -no-xattrs "$app" "$out"

# Look inside the finished file. These options are answered by the AppImage
# runtime and do not start the app.
rm -rf "$work/check"
mkdir "$work/check"
(cd "$work/check" && "$out" --appimage-version && "$out" --appimage-extract >/dev/null)
got=$work/check/squashfs-root
diff -r --no-dereference "$app" "$got" || die "the package differs from what was put in it"
cmp "$binary" "$got/AppRun"
[ -x "$got/AppRun" ] || die "AppRun is not executable"

mv "$out" "dist/$file"
chmod 755 "dist/$file"
# What the app checks before it installs this package as an update.
cat >"dist/$file.json" <<INFO
{
  "app": "$NAME",
  "version": "$version",
  "commit": "$commit",
  "file": "$file",
  "size": $(stat -c %s "dist/$file"),
  "sha256": "$(sha256sum <"dist/$file" | cut -d' ' -f1)"
}
INFO
(cd dist && sha256sum -- *.AppImage >SHA256SUMS)
echo "commit      $commit"
echo "program     $(sha256sum <"$binary" | cut -d' ' -f1)"
echo "needs       $glibc"
echo "package     $root/dist/$file"
cat dist/SHA256SUMS
