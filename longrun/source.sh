#!/usr/bin/env bash
# A test camera for hours: moving pattern, 720p, 30 fps, 1-second keyframes, no B-frames.
send() {
  date +%s.%N | cut -c1-14 > /rf/sent_at
  timeout "$1" ffmpeg -nostdin -v error -threads 2 \
    -re -f lavfi -i "testsrc2=s=1280x720:r=30" \
    -re -f lavfi -i "color=c=0xC65C80:s=640x360:r=30" \
    -re -f lavfi -i "sine=f=440:r=48000" \
    -filter_complex "[1]format=yuv444p,hue=H=2*PI*t/140[c];[0][c]overlay=320:180,scale=out_color_matrix=bt709:out_range=tv,format=yuv420p[v]" \
    -map "[v]" -map 2:a -c:v libx264 -preset ultrafast -tune zerolatency -profile:v high -bf 0 \
    -g 30 -keyint_min 30 -sc_threshold 0 -b:v 4M -maxrate 4M -bufsize 4M \
    -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
    -c:a aac -ar 48000 -ac 2 -b:a 128k -f flv rtmp://127.0.0.1:1935/live/retake
}
send 10000
