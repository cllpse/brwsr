#!/usr/bin/env bash
# Makes the test media bench/suite.py plays, in bench/out/media: 12-second
# 60 fps test patterns (VP9 1080p and 4K, AV1 4K) and a minute of stereo
# Opus audio. AV1 is encoded on the GPU (VA-API), which needs a GPU that
# encodes AV1; VP9 on the CPU.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p out/media
cd out/media
ff() { ffmpeg -hide_banner -loglevel error -y "$@"; }
vp9() {
  ff -f lavfi -i "testsrc2=size=$1:rate=60" -t 12 -c:v libvpx-vp9 -deadline realtime -cpu-used 8 \
    -row-mt 1 -threads 16 -b:v "$2" -an "$3"
}
vp9 1920x1080 8M vp9-1080p60.webm
vp9 3840x2160 30M vp9-2160p60.webm
ff -vaapi_device /dev/dri/renderD128 -f lavfi -i "testsrc2=size=3840x2160:rate=60" -t 12 \
  -vf 'format=nv12,hwupload' -c:v av1_vaapi -b:v 20M -an av1-2160p60.webm
ff -f lavfi -i "sine=frequency=220:duration=60" -f lavfi -i "anoisesrc=color=pink:amplitude=0.05:duration=60" \
  -filter_complex "[0][1]amix=inputs=2,tremolo=f=3:d=0.6,aformat=channel_layouts=stereo" \
  -c:a libopus -b:a 160k audio.webm
ls -la
