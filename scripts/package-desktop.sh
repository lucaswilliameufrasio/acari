#!/usr/bin/env bash
# Build desktop packages around an already built acari and acari-desktop:
# a .dmg on macOS, a .deb and an AppImage on Linux. Windows gets its MSI
# from cargo-dist (wix/main.wxs).
#
# Usage: scripts/package-desktop.sh <target-triple> <acari-binary> <version> <out-dir>
#
# Both binaries must be in the same directory. The CLI must run on this machine:
# `acari desktop package` lays out the package with matching launcher files.
# Linux downloads appimagetool 1.9.1 and the AppImage runtime and checks
# their pinned SHA-256; APPIMAGETOOL and APPIMAGE_RUNTIME override them.
# PACKAGES=deb or PACKAGES=appimage builds only one Linux format.
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: $0 <target-triple> <acari-binary> <version> <out-dir>" >&2
  exit 2
fi
target="$1"
binary="$2"
version="${3#v}"
out="$4"

desktop="$(dirname "$binary")/acari-desktop"
if [ ! -f "$desktop" ] || [ ! -x "$desktop" ]; then
  echo "missing executable $desktop; build or install acari with the desktop app" >&2
  exit 1
fi

case "$version" in
  ''|*[!0-9A-Za-z.+~-]*)
    echo "invalid version: $3" >&2
    exit 2
    ;;
esac
case "$version" in
  [0-9]*) ;;
  *)
    echo "version must start with a digit: $3" >&2
    exit 2
    ;;
esac
# Debian sorts "1.2.0-rc.1" after "1.2.0"; "1.2.0~rc.1" sorts before it.
deb_version="$(printf '%s' "$version" | sed 's/-/~/')"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

checksum() {
  local name
  name="$(basename "$1")"
  (
    cd "$(dirname "$1")"
    if command -v sha256sum >/dev/null 2>&1; then
      sha256sum "$name" > "$name.sha256"
    else
      shasum -a 256 "$name" > "$name.sha256"
    fi
  )
}

package_dmg() {
  local dmg="$out/acari-v$version-$target.dmg"
  "$binary" desktop package --out "$work/root" >/dev/null
  ln -s /Applications "$work/root/Applications"
  hdiutil create -quiet -volname "Acari $version" -srcfolder "$work/root" \
    -ov -format UDZO "$dmg"
  checksum "$dmg"
  echo "$dmg"
}

deb_arch() {
  case "$target" in
    x86_64-*) echo amd64 ;;
    aarch64-*) echo arm64 ;;
    *) echo "no Debian architecture for $target" >&2; return 1 ;;
  esac
}

package_deb() {
  local arch root deb
  arch="$(deb_arch)"
  root="$work/deb"
  deb="$out/acari_${deb_version}_${arch}.deb"
  "$binary" desktop package --out "$root" >/dev/null
  mkdir -p "$root/usr/share/doc/acari" "$work/control"
  cp LICENSE "$root/usr/share/doc/acari/copyright"
  cat > "$work/control/control" <<EOF
Package: acari
Version: $deb_version
Section: utils
Priority: optional
Architecture: $arch
Maintainer: Lucas Eufrasio <lucaswilliameufrasio@users.noreply.github.com>
Depends: libc6 (>= 2.35), libgcc-s1, libxcb1, libxkbcommon0, libxkbcommon-x11-0
Recommends: libegl1, libwayland-client0 | libx11-6
Homepage: https://github.com/lucaswilliameufrasio/acari
Description: find out what fills your disk and clean it safely
 Acari explains where disk space went and cleans regenerable caches and
 build folders, with dry runs by default. Includes the terminal interface,
 the desktop app (menu entry "Acarí") and an MCP server for coding agents.
EOF
  (cd "$root" && find usr -type f -print0 | sort -z | xargs -0 md5sum) > "$work/control/md5sums"
  printf '2.0\n' > "$work/debian-binary"
  tar --owner=0 --group=0 --numeric-owner -C "$work/control" -czf "$work/control.tar.gz" ./control ./md5sums
  tar --owner=0 --group=0 --numeric-owner -C "$root" -czf "$work/data.tar.gz" ./usr
  rm -f "$deb"
  (cd "$work" && ar rc "$deb" debian-binary control.tar.gz data.tar.gz)
  checksum "$deb"
  echo "$deb"
}

# Download a pinned file and check it; the runtime only has a moving
# "continuous" tag upstream, so a changed checksum fails here, loudly.
fetch_pinned() {
  local url="$1" sha="$2" dest="$3"
  curl -fsSL -o "$dest" "$url"
  if command -v sha256sum >/dev/null 2>&1; then
    echo "$sha  $dest" | sha256sum -c - >/dev/null
  else
    echo "$sha  $dest" | shasum -a 256 -c - >/dev/null
  fi || {
    echo "checksum mismatch for $url; review the new file and update the pin in $0" >&2
    return 1
  }
}

appimage_arch() {
  case "$target" in
    x86_64-*) echo x86_64 ;;
    aarch64-*) echo aarch64 ;;
  esac
}

appimagetool_path() {
  if [ -n "${APPIMAGETOOL:-}" ]; then
    echo "$APPIMAGETOOL"
    return
  fi
  local sha
  case "$(appimage_arch)" in
    x86_64) sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 ;;
    aarch64) sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158 ;;
  esac
  fetch_pinned "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$(appimage_arch).AppImage" \
    "$sha" "$work/appimagetool" || return 1
  chmod +x "$work/appimagetool"
  echo "$work/appimagetool"
}

runtime_path() {
  if [ -n "${APPIMAGE_RUNTIME:-}" ]; then
    echo "$APPIMAGE_RUNTIME"
    return
  fi
  local sha
  case "$(appimage_arch)" in
    x86_64) sha=617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46 ;;
    aarch64) sha=9a72a744d221576c9347ec074243acc5c3c7568896b12714e0e82e9f0bf47900 ;;
  esac
  fetch_pinned "https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-$(appimage_arch)" \
    "$sha" "$work/runtime" || return 1
  echo "$work/runtime"
}

package_appimage() {
  local appdir tool runtime image
  appdir="$work/Acari.AppDir"
  image="$out/acari-v$version-$target.AppImage"
  "$binary" desktop package --out "$appdir" >/dev/null
  cp "$appdir/usr/share/applications/acari.desktop" "$appdir/acari.desktop"
  cp "$appdir/usr/share/icons/hicolor/256x256/apps/acari.png" "$appdir/acari.png"
  cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
# Without arguments the AppImage opens the desktop app; with arguments it is
# the acari command line.
here="$(dirname "$(readlink -f "$0")")"
if [ "$#" -eq 0 ]; then
  exec "$here/usr/bin/acari" --desktop
fi
exec "$here/usr/bin/acari" "$@"
EOF
  chmod +x "$appdir/AppRun"
  tool="$(appimagetool_path)"
  runtime="$(runtime_path)"
  # Extract-and-run avoids needing FUSE on build machines and containers.
  ARCH="$(appimage_arch)" APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream \
    --runtime-file "$runtime" "$appdir" "$image" >/dev/null
  checksum "$image"
  echo "$image"
}

case "$target" in
  *-apple-darwin) package_dmg ;;
  *-unknown-linux-gnu)
    case "${PACKAGES:-deb appimage}" in *deb*) package_deb ;; esac
    case "${PACKAGES:-deb appimage}" in *appimage*) package_appimage ;; esac
    ;;
  *)
    echo "no desktop package for $target (Windows uses the MSI)" >&2
    exit 2
    ;;
esac
