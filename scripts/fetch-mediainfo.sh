#!/usr/bin/env bash
# Downloads the official libmediainfo 22.12 (MediaArea, BSD-2-Clause) for one
# platform and leaves it in apps/desktop/src-tauri/resources/mediainfo/, where
# `tauri build --config src-tauri/tauri.mediainfo.conf.json` bundles it with
# the desktop app (the media renamer loads it at run time; users install
# nothing). 22.12 is the version tinyMediaManager 3.1.18 "Palantir" ships:
# the Windows and macOS libraries below are byte-identical to the ones in it.
#
# Usage: scripts/fetch-mediainfo.sh [auto|macos|windows-x64|linux-x64|linux-arm64]
# Every archive is checked against a pinned SHA-256 before it is unpacked.
set -euo pipefail

cd "$(dirname "$0")/.."
platform="${1:-auto}"
if [ "$platform" = auto ]; then
  case "$(uname -s)-$(uname -m)" in
    Darwin-*) platform=macos ;;
    Linux-x86_64) platform=linux-x64 ;;
    Linux-aarch64 | Linux-arm64) platform=linux-arm64 ;;
    MINGW*-* | MSYS*-* | CYGWIN*-*) platform=windows-x64 ;;
    *) echo "unknown platform $(uname -s)-$(uname -m)" >&2; exit 1 ;;
  esac
fi

base=https://mediaarea.net/download/binary/libmediainfo0/22.12
case "$platform" in
  macos)
    archive=MediaInfo_DLL_22.12_Mac_x86_64+arm64.tar.bz2
    sum=06f1d21cce3b15044481aa59df9eb64f0202908803f2d4f3e12fecc7a6b74e7a
    member=MediaInfoLib/libmediainfo.0.dylib
    lib_sum=4125a093dce4d1a5e6b98ee192799f282fb0fdd46db0d6a1b2e6c74d468c8953
    name=libmediainfo.0.dylib ;;
  windows-x64)
    archive=MediaInfo_DLL_22.12_Windows_x64_WithoutInstaller.zip
    sum=cb06a8b32e57262bc17323d00aa8999adaa071693a4677ff424a4ade85066122
    member=MediaInfo.dll
    lib_sum=74c42b5889c62ef10c118cf9bdf3bcde5715933d7e25aea7a72f63b5b0b53a83
    name=MediaInfo.dll ;;
  linux-x64)
    archive=MediaInfo_DLL_22.12_Lambda_x86_64.zip
    sum=6feb82b2dd7e7b43d0c584bbf6c1b0b9861f01bfcc6063c5537005136b374860
    member=lib/libmediainfo.so.0.0.0
    lib_sum=413feace6f0d4261ab2d5267604e975f40c4162bb163cf69ab9f3189378fd571
    name=libmediainfo.so.0 ;;
  linux-arm64)
    archive=MediaInfo_DLL_22.12_Lambda_arm64.zip
    sum=ecee88e92e0163258fe09333d33e52b31cbe788e78c978ce4ad74a1f1744eeb5
    member=lib/libmediainfo.so.0.0.0
    lib_sum=79293271329cce7e88467729e9db0a7becc87bf91503892cd1c1fa848f92c7ad
    name=libmediainfo.so.0 ;;
  *) echo "unknown platform: $platform" >&2; exit 1 ;;
esac

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

out=apps/desktop/src-tauri/resources/mediainfo
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "==> libmediainfo 22.12 ($platform)"
curl -fsSL --retry 3 -o "$work/$archive" "$base/$archive"
got=$(sha256 "$work/$archive")
if [ "$got" != "$sum" ]; then
  echo "checksum mismatch for $archive: $got" >&2
  exit 1
fi
case "$archive" in
  *.zip)
    if command -v unzip >/dev/null; then
      unzip -q -o "$work/$archive" "$member" -d "$work/x"
    else
      py=$(command -v python3 || command -v python)
      "$py" -m zipfile -e "$work/$archive" "$work/x"
    fi ;;
  *.tar.bz2) mkdir -p "$work/x" && tar -xjf "$work/$archive" -C "$work/x" "$member" ;;
esac
if [ -n "$lib_sum" ] && [ "$(sha256 "$work/x/$member")" != "$lib_sum" ]; then
  echo "unexpected library inside $archive" >&2
  exit 1
fi

rm -rf "$out"
mkdir -p "$out"
cp "$work/x/$member" "$out/$name"
echo "==> $out/$name"
