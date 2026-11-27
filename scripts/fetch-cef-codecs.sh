#!/usr/bin/env bash
# Puts a Chromium framework with the proprietary codecs (H.264, AAC, HEVC)
# beside the CEF SDK cef-dll-sys fetched, and prints its path.
#
#   scripts/fetch-cef-codecs.sh <cef-version> <aarch64|x86_64>
#
# The CEF builds on Spotify's CDN leave these codecs out, so sites that only
# serve H.264/AAC video (X/Twitter, many news sites) cannot play it. This takes
# the minimal distribution of the same CEF version built with
# proprietary_codecs=true ffmpeg_branding=Chrome by
# github.com/qinuoyun/bottreas-cef (public GitHub Actions build, CEF's own
# automate-git.py, no extra patches). Only the framework is used: the headers
# and API hashes match the CDN build, so the app is compiled against the CDN
# SDK as before.
#
# Each archive is pinned by SHA-256 below. A CEF version without a pin, or a
# failed download, exits 1 and the bundle keeps the CDN framework.
set -euo pipefail
version="${1:?CEF version}" arch="${2:?aarch64 or x86_64}"
case "$arch" in
  aarch64) platform=macosarm64 ;;
  x86_64) platform=macosx64 ;;
  *) echo "Unknown architecture: $arch" >&2; exit 1 ;;
esac

# <version> <platform> <full CEF version> <archive SHA-256>
pins='
156.0.31 macosarm64 156.0.31+ge603d97+chromium-156.0.8078.100 58cf52ee871dbc621df5e6e3c2b1ead2c7b9a8af3fed19e72e46fac18b32af82
156.0.31 macosx64 156.0.31+ge603d97+chromium-156.0.8078.100 e7125c5fea3f58f24588a8c2e42901cf37d38d670193b8f7f2f4e309beca8c21
'
pin="$(printf '%s\n' "$pins" | awk -v v="$version" -v p="$platform" '$1 == v && $2 == p { print $3, $4; exit }')"
if [ -z "$pin" ]; then
  echo "No codec build pinned for CEF $version ($platform); see scripts/fetch-cef-codecs.sh." >&2
  exit 1
fi
full="${pin% *}" sha="${pin#* }"

root="${CEF_PATH:-crates/monocode-gpui/target/cef-sdk}/$version/cef_macos_${arch}_codecs"
framework="$root/Chromium Embedded Framework.framework"
stamp="$root/.sha256"
if [ -f "$framework/Chromium Embedded Framework" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$sha" ]; then
  printf '%s\n' "$framework"
  exit 0
fi

name="cef_binary_${full}_${platform}_minimal"
url="https://github.com/qinuoyun/bottreas-cef/releases/download/cef-$version-codecs/$name.tar.bz2"
mkdir -p "$(dirname "$root")"
work="$(mktemp -d "$(dirname "$root")/.codecs.XXXXXX")"
trap 'rm -rf "$work"' EXIT
echo "Downloading CEF $version with codecs ($platform, ~140 MB)..." >&2
curl -fL --retry 3 --silent --show-error -o "$work/archive.tar.bz2" "$url"
echo "$sha  $work/archive.tar.bz2" | shasum -a 256 -c - >/dev/null || {
  echo "The codec build's SHA-256 does not match the pin: $url" >&2
  exit 1
}
tar -xjf "$work/archive.tar.bz2" -C "$work" "$name/Release/Chromium Embedded Framework.framework"
rm -rf "$root"
mkdir -p "$root"
mv "$work/$name/Release/Chromium Embedded Framework.framework" "$framework"
printf '%s' "$sha" > "$stamp"
printf '%s\n' "$framework"
