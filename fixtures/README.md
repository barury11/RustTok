# Deterministic media fixture

`smoke.mp4` is a synthetic, two-second FFmpeg test pattern and sine tone, created for this repository. It contains no TikTok content or user media. Format: H.264 Baseline, YUV420P, 360 × 640, 30 fps, AAC audio at 48 kHz. Its purpose is to test the native decoder and rendering path without relying on a website, login, CDN, or network availability.

Recreate with FFmpeg (a development tool only; never bundled in RustTok):

```sh
ffmpeg -f lavfi -i "testsrc2=size=360x640:rate=30:duration=2" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2" -c:v libx264 -profile:v baseline -pix_fmt yuv420p -preset veryslow -crf 28 -c:a aac -b:a 64k -movflags +faststart -shortest smoke.mp4
```

Open `playlist.json` from RustTok to exercise playlist import and local playback.
