#!/usr/bin/env bash
# Linux developer build: pin and build LGPL shared FFmpeg libraries for ffmpeg-sys-next.
# No system packages, existing app data, or package-manager configuration are modified.
set -euo pipefail
repo=$(dirname -- "$(dirname -- "$(realpath -- "$0")")")
root=${RETAKEFORGE_LIBAV_CACHE:-"$repo/.workspace/media-libav"}
[[ $(uname -s) == Linux ]] || { echo 'This source-build helper is for Linux.' >&2; exit 2; }
[[ $# -gt 0 ]] || { echo 'Pass the build, test, or dev command to run with these libraries.' >&2; exit 2; }
jobs=${JOBS:-4}
[[ $jobs =~ ^[1-8]$ ]] || { echo 'Use 1 through 8 build jobs.' >&2; exit 2; }
mkdir -p -- "$root"
root=$(realpath -- "$root")
recipe=$(sha256sum "$0" | cut -d' ' -f1)
stage="$root/stage-$recipe"

# A second invocation must not use half-installed libraries.
exec 9>"$root/build.lock"
flock 9
if [[ ! -f "$stage/.ready" ]]; then
    fetch() (
        local url=$1 hash=$2 dest=$3 work
        [[ ! -e $dest ]] || exit 0
        work=$(mktemp -d "$root/download.XXXXXX")
        trap 'rm -rf -- "$work"' EXIT
        mkdir "$work/source"
        curl --proto '=https' -fLSs --max-time 120 -o "$work/archive.tar.xz" "$url"
        printf '%s  %s\n' "$hash" "$work/archive.tar.xz" | sha256sum -c -
        tar --extract --xz --file "$work/archive.tar.xz" --directory "$work/source" --strip-components=1 --no-same-owner
        mv -- "$work/source" "$dest"
    )
    if [[ $(uname -m) == x86_64 ]] && ! command -v nasm >/dev/null; then
        nasm="$root/nasm-2.16.03"
        fetch https://www.nasm.us/pub/nasm/releasebuilds/2.16.03/nasm-2.16.03.tar.xz \
            1412a1c760bbd05db026b6c0d1657affd6631cd0a63cddb6f73cc6d4aa616148 "$nasm"
        [[ -x "$nasm/nasm" ]] || (cd -- "$nasm"; ./configure; make -j"$jobs" nasm)
        export PATH="$nasm:$PATH"
    fi
    src="$root/src-$recipe"
    fetch https://ffmpeg.org/releases/ffmpeg-8.1.2.tar.xz \
        464beb5e7bf0c311e68b45ae2f04e9cc2af88851abb4082231742a74d97b524c "$src"
    (
        cd -- "$src"
        if [[ ! -f ffbuild/config.mak ]]; then
            # Core codecs only. Do not enable GPL, nonfree, or external codecs.
            ./configure --prefix=/usr --libdir=/usr/lib --enable-shared --disable-static \
                --disable-autodetect --disable-doc --disable-debug --disable-ffplay --disable-avdevice \
                --disable-network --disable-everything --enable-protocol=file,pipe \
                --enable-demuxer=flv,mov,ffmetadata,aac,rawvideo \
                --enable-muxer=mp4,rawvideo,pcm_f32le,framemd5,image2,image2pipe,null,flv,adts \
                --enable-parser=h264,aac --enable-bsf=h264_mp4toannexb,aac_adtstoasc,extract_extradata \
                --enable-decoder=h264,aac,rawvideo,wrapped_avframe --enable-encoder=pcm_f32le,rawvideo,mjpeg,wrapped_avframe \
                --enable-filter=aresample,aformat,format,scale,transpose,null,anull,trim,atrim
        fi
        make -j"$jobs"
        # A relative DESTDIR also works when the project path contains spaces.
        make install "DESTDIR=../$(basename -- "$stage")"
    )
    touch "$stage/.ready"
fi
flock -u 9
exec 9>&-

export FFMPEG_DIR="$stage/usr"
export RETAKEFORGE_LIBAV_RUNPATH="$FFMPEG_DIR/lib"
exec "$@"
