#!/bin/bash
# make-format-samples.sh : build the tiny sample files the app plays at
# startup to find out, for real, what this machine's player can play.
#
# The app asks nothing of the player's own "can you play this?" answers,
# which are wrong often enough to matter (macOS claims .avi, .mpg and .ts
# and then fails them). It tries one of these instead: half a second of
# colour bars and a tone, a few KB each, built into the app.
#
# Needs a full ffmpeg (Homebrew's is fine). Run from the repo root after
# changing the list, then keep desktop-ui/src/formats.ts in step.
set -u
OUT="$(cd "$(dirname "$0")/.." && pwd)/src-tauri/format-samples"
mkdir -p "$OUT" && cd "$OUT" || exit 1
rm -f ./*.*
V="-f lavfi -i testsrc2=size=320x180:rate=15"
A="-f lavfi -i sine=frequency=440:sample_rate=48000"
T="-t 0.6"
ff() {
  name="${@: -1}"
  ffmpeg -hide_banner -loglevel error -y "$@" 2>&1 | tail -1
  if [ -s "$name" ]; then printf "ok    %-22s %6s bytes\n" "$name" "$(stat -f%z "$name" 2>/dev/null || stat -c%s "$name")"; else echo "FAIL  $name"; fi
}
H264="-c:v libx264 -preset veryslow -crf 30 -pix_fmt yuv420p -g 15"
AAC="-c:a aac -b:a 48k -ac 1"

# --- file types: the friendliest contents each type can hold ---------------
ff $V $A $T $H264 $AAC -movflags +faststart                c-mp4.mp4
ff $V $A $T $H264 $AAC -movflags +faststart                c-mov.mov
ff $V $A $T $H264 $AAC                                     c-mkv.mkv
ff $V $A $T -c:v libvpx -b:v 150k -c:a libopus -b:a 32k    c-webm.webm
ff $V $A $T $H264 -bf 0 -c:a libmp3lame -b:a 48k           c-avi.avi
ff $V $A $T -c:v wmv2 -b:v 200k -c:a wmav2 -b:a 48k        c-wmv.wmv
ff $V $A $T $H264 $AAC -f mpegts                           c-ts.ts
ff $V $A $T -c:v mpeg2video -b:v 300k -c:a mp2 -b:a 64k    c-mpg.mpg
ff -f lavfi -i testsrc2=size=720x576:rate=25 $A -t 0.4 -c:v mpeg2video -pix_fmt yuv422p -b:v 1500k -c:a pcm_s16le -ar 48000 -f mxf c-mxf.mxf
ff $V $A $T $H264 $AAC -ar 44100 -f flv                    c-flv.flv

# --- picture: each kind in the file type it is happiest in -----------------
ff $V $T $H264 -an -movflags +faststart                                        v-h264.mp4
ff $V $T -c:v libx265 -preset slow -crf 32 -pix_fmt yuv420p -tag:v hvc1 -x265-params log-level=error -an -movflags +faststart v-hevc.mp4
ff $V $T -c:v libx265 -preset slow -crf 32 -pix_fmt yuv420p10le -tag:v hvc1 -x265-params log-level=error -an -movflags +faststart v-hevc10.mp4
ff $V $T -c:v prores_ks -profile:v 0 -an                                       v-prores.mov
SVT_LOG=1 ff $V $T -c:v libsvtav1 -crf 45 -preset 6 -svtav1-params lp=1 -pix_fmt yuv420p -an -movflags +faststart v-av1.mp4
ff $V $T -c:v libvpx-vp9 -b:v 120k -an                                         v-vp9.webm
ff $V $T -c:v libvpx -b:v 150k -an                                             v-vp8.webm
ff $V $T -c:v mpeg4 -q:v 12 -an -movflags +faststart                           v-mpeg4.mp4
ff $V $T -c:v mpeg2video -b:v 300k -an -movflags +faststart                    v-mpeg2.mp4
ff $V $T -c:v dnxhd -profile:v dnxhr_lb -pix_fmt yuv422p -an                   v-dnxhr.mov
ff $V $T -c:v mjpeg -q:v 14 -pix_fmt yuvj422p -an                              v-mjpeg.mov
ff $V $T -c:v libx264 -preset veryslow -crf 30 -pix_fmt yuv422p10le -profile:v high422 -g 15 -an -movflags +faststart v-h264-422.mp4

# --- sound: each kind on its own -------------------------------------------
ff $A $T -c:a aac -b:a 48k                          a-aac.m4a
ff $A $T -c:a libmp3lame -b:a 48k                   a-mp3.mp3
ff $A $T -c:a pcm_s16le -ac 1 -ar 24000             a-pcm.wav
ff $A $T -c:a alac -ac 1 -ar 24000                  a-alac.m4a
ff $A $T -c:a flac -ac 1 -ar 24000                  a-flac.flac
ff $A $T -c:a ac3 -b:a 64k -f mp4                   a-ac3.mp4
ff $A $T -c:a eac3 -b:a 64k -f mp4                  a-eac3.mp4
ff $A $T -c:a libopus -b:a 32k                      a-opus.webm
ff $A $T -c:a vorbis -ac 2 -b:a 48k -strict -2      a-vorbis.webm
ff $A $T -c:a dca -b:a 256k -strict -2 -f mp4       a-dts.mp4
du -sh "$OUT"
