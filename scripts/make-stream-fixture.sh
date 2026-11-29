#!/usr/bin/env bash
set -euo pipefail

destination="${1:-.test-fixtures/progressive.mp4}"
mkdir -p "$(dirname "$destination")"
# Development-only synthetic video. FFmpeg is never a client dependency and
# this larger fixture is not included in executable packages.
ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i 'testsrc2=size=720x1280:rate=30:duration=45' \
  -f lavfi -i 'sine=frequency=440:sample_rate=48000:duration=45' \
  -c:v libx264 -profile:v baseline -pix_fmt yuv420p -preset veryfast \
  -b:v 1600k -maxrate 1800k -bufsize 3200k -g 60 \
  -c:a aac -b:a 64k -movflags +faststart -shortest "$destination"
sha256sum "$destination"

# An audio-only source exercises the same Windows media engine used by photo
# carousels. No third-party recording or TikTok media is stored in CI fixtures.
audio_destination="$(dirname "$destination")/photo-audio.mp3"
ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i 'sine=frequency=440:sample_rate=44100:duration=12' \
  -vn -c:a libmp3lame -b:a 96k "$audio_destination"
sha256sum "$audio_destination"
