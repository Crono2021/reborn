#!/usr/bin/env bash
# Builds the macOS release assets locally (Apple Silicon and Intel), named
# like the rest of the GitHub release:
#
#   reborn-cli_<ver>_macos-arm64.tar.gz      reborn-desktop_<ver>_macos-arm64.dmg
#   reborn-cli_<ver>_macos-x64.tar.gz        reborn-desktop_<ver>_macos-x64.dmg
#   SHA256SUMS-macos.txt
#
# Output goes to dist/release-<ver>/. It publishes nothing: upload the files
# to the release by hand and merge SHA256SUMS-macos.txt into SHA256SUMS.txt
# (see docs/deployment.md). Linux and Windows are built by
# .github/workflows/build.yml.
#
# Usage: scripts/build-macos.sh [--skip-desktop]
set -euo pipefail

[ "$(uname -s)" = Darwin ] || { echo "error: run this on macOS" >&2; exit 1; }
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

skip_desktop=0
[ "${1:-}" = "--skip-desktop" ] && skip_desktop=1

ver=$(python3 -c 'import json;print(json.load(open("apps/desktop/src-tauri/tauri.conf.json"))["version"])')
out="dist/release-$ver"
mkdir -p "$out"
echo "==> reborn $ver for macOS → $out"

targets=(aarch64-apple-darwin x86_64-apple-darwin)
arch_of() { case "$1" in aarch64-*) echo arm64 ;; x86_64-*) echo x64 ;; esac; }

rustup target add "${targets[@]}" >/dev/null

# The coordinator and CLI embed their web interfaces at compile time.
pnpm install --frozen-lockfile >/dev/null
pnpm --filter @reborn/admin build >/dev/null
pnpm --filter @reborn/desktop build >/dev/null

# libmediainfo for the media renamer (universal, so one copy serves both).
if [ "$skip_desktop" = 0 ]; then bash scripts/fetch-mediainfo.sh macos; fi

for t in "${targets[@]}"; do
  a=$(arch_of "$t")
  echo "==> CLI + coordinator ($t)"
  cargo build --release --locked --target "$t" -p reborn-cli -p reborn-coordinator --features reborn-cli/web
  tar -C "target/$t/release" -czf "$out/reborn-cli_${ver}_macos-$a.tar.gz" reborn reborn-coordinator

  if [ "$skip_desktop" = 0 ]; then
    echo "==> Desktop app ($t)"
    pnpm --filter @reborn/desktop tauri build --target "$t" --bundles dmg --config src-tauri/tauri.mediainfo.conf.json
    dmg=$(ls -t apps/desktop/src-tauri/target/"$t"/release/bundle/dmg/*.dmg | head -1)
    cp "$dmg" "$out/reborn-desktop_${ver}_macos-$a.dmg"
  fi
done

(cd "$out" && shasum -a 256 reborn-*_macos-* > SHA256SUMS-macos.txt)
echo "==> Done:"
cat "$out/SHA256SUMS-macos.txt"
