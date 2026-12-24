#!/usr/bin/env bash
# Build the only FFmpeg libraries the AppImage carries: the H.264 and AAC decoders, under the LGPL.
#
#   scripts/appimage/build-decoders.sh <empty-output-dir>
#
# The source is the exact Ubuntu 22.04 package that the bundled GStreamer FFmpeg plugin was built against.
# Ubuntu's own build is not used because it includes GPL encoders and needs about 150 more libraries.
set -euo pipefail

VERSION=4.4.2-0ubuntu0.22.04.1
SOURCE="https://launchpad.net/ubuntu/+archive/primary/+sourcefiles/ffmpeg/7:$VERSION"
CONFIGURE=(
  --prefix=/usr --libdir=/usr/lib --enable-shared --disable-static --disable-debug
  --disable-everything --disable-autodetect --disable-programs --disable-doc --disable-network
  --disable-avdevice --disable-swscale --disable-swresample
  --enable-decoder=h264,aac
)

[[ $# -eq 1 ]] || { echo "usage: $0 <empty-output-dir>" >&2; exit 2; }
mkdir -p "$1"
out=$(realpath "$1")
[[ -z $(ls -A "$out") ]] || { echo "$out is not empty." >&2; exit 2; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

for file in ffmpeg_4.4.2.orig.tar.xz "ffmpeg_$VERSION.debian.tar.xz"; do
  curl -fsSL --retry 5 --retry-all-errors -o "$file" "$SOURCE/$file"
done
sha256sum --check --strict <<EOF
af419a7f88adbc56c758ab19b4c708afbcae15ef09606b82b855291f6a6faa93  ffmpeg_4.4.2.orig.tar.xz
d5d0c5e4156572a9d42c4c2de9e01384cae4fbcfe79c20dc239e88b24a4b2bb8  ffmpeg_$VERSION.debian.tar.xz
EOF

mkdir source
cd source
tar -xf ../ffmpeg_4.4.2.orig.tar.xz --strip-components=1
tar -xf "../ffmpeg_$VERSION.debian.tar.xz"
while read -r name _; do
  [[ -z $name || $name == \#* ]] || patch -s -p1 < "debian/patches/$name"
done < debian/patches/series

./configure "${CONFIGURE[@]}" > ../configure.log || { tail -n 30 ../configure.log ffbuild/config.log; exit 1; }
grep -qx "License: LGPL version 2.1 or later" ../configure.log || { echo "This FFmpeg build is not LGPL 2.1." >&2; exit 1; }
[[ $(sed -n '/^Enabled decoders:/,/^$/p' ../configure.log | tail -n +2 | xargs) == "aac h264" ]] \
  || { echo "Unexpected FFmpeg decoders." >&2; exit 1; }
make -j"$(nproc)" > ../make.log 2>&1 || { tail -n 30 ../make.log; exit 1; }
make install DESTDIR="$work/installed" >/dev/null

mkdir "$out/lib"
for library in "$work"/installed/usr/lib/*.so.*.*.*; do
  soname=$(readelf -d "$library" | sed -n 's/.*(SONAME).*\[\(.*\)\]/\1/p')
  install -m 644 "$library" "$out/lib/$soname"
done
cp COPYING.LGPLv2.1 "$out/LICENSE"
cat > "$out/component.json" <<EOF
{
  "name": "FFmpeg, H.264 and AAC decoders only",
  "version": "$VERSION",
  "license": "LGPL-2.1-or-later",
  "source": "https://launchpad.net/ubuntu/+source/ffmpeg/7:$VERSION",
  "build": "scripts/appimage/build-decoders.sh, ./configure ${CONFIGURE[*]}"
}
EOF
