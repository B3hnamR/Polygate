#!/usr/bin/env bash
# Build the native headless archive without installing it or starting a service.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Linux ]] || { echo "Build on Linux" >&2; exit 1; }
case "$(uname -m)" in
  x86_64) arch=amd64; exclude=arm64 ;;
  aarch64) arch=arm64; exclude=amd64 ;;
  *) echo "Unsupported CPU" >&2; exit 1 ;;
esac
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/native/target}"
helper_args=("linux-$arch")
if [[ "${POLYGATE_OFFLINE_HELPERS:-0}" == 1 ]]; then helper_args+=(--offline); fi
python3 scripts/fetch-wireproxy.py "${helper_args[@]}"
npm ci --ignore-scripts
npm run build:ui
cargo build --manifest-path native/Cargo.toml --release --no-default-features --locked --bin polygate-v2
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
pkg="$work/polygate-v2"
mkdir -p "$pkg" release
git archive HEAD -- resources LICENSE THIRD_PARTY_NOTICES.md vendor/licenses vendor/bridge/LICENSE vendor/protocols/LICENSE |
  tar --exclude="*-linux-$exclude" --exclude="*-windows-*.exe" -xf - -C "$pkg"
install -m 755 "$CARGO_TARGET_DIR/release/polygate-v2" "$pkg/polygate-v2"
install -m 644 scripts/polygate-v2.service "$pkg/"
install -m 755 "resources/surfshark/wireproxy-linux-$arch" "$pkg/resources/surfshark/"
for area in surfshark warp psiphon; do
  dir="$pkg/resources/$area"
  if [[ $area == psiphon && $arch == arm64 ]]; then
    echo "No Psiphon arm64 binary in this checkout" >&2
    continue
  fi
  (cd "$dir" && grep -E "linux-$arch$" sha256.txt | sha256sum --check - && chmod 755 ./*-linux-"$arch")
done
name="polygate-v2-linux-$arch.tar.gz"
tar --owner=0 --group=0 --numeric-owner -czf "release/$name" -C "$work" polygate-v2
(cd release && sha256sum "$name" > "$name.sha256")
