# Performance measurement

RustTok uses native Windows graphics/media rather than a web rendering engine. That removes a large class of runtime overhead, but it does not by itself prove an absolute minimum for memory, latency, energy, or package size.

## Budgets that are actually enforced

| Resource | Current bound / behavior |
|---|---|
| Visible media pipelines | One active Media Engine |
| Background I/O | One worker, one replaceable pending job |
| Network transfer buffer | 64 KiB |
| Imported JSON/HTML | 8 MiB |
| Playlist | 10,000 items; visible rows only are drawn |
| Compressed media cache | 512 MiB default; 128 MiB maximum per prefetched item |
| Prefetch | Next remote item only; cancellable on selection/import |
| Swap chain | Two buffers; maximum frame latency 1 where supported |
| Idle/pause | Blocking Win32 message loop, playback timer disabled |
| Decoded-frame CPU readback | Explicit diagnostic screenshot only |

The cache budget covers compressed media and incomplete media downloads; small metadata sidecars and filesystem overhead are additional. Decoder surfaces, DWM, shared GPU memory, system audio, and the OS filesystem cache are not included in the application's private working set.

## Reproducible procedure on a desktop Windows PC

1. Record Windows version, GPU/driver, CPU, RAM, display refresh rate, app commit, architecture, power mode, and video codec/resolution/frame rate. Use the same local source for every comparison.
2. Build `cargo build --locked --profile profiling --target x86_64-pc-windows-msvc`. Keep symbols for profiling; compare final EXE size using the normal release profile.
3. Capture separate runs for an empty window, paused 1080p video, playing 1080p video, repeated next/previous navigation, minimized playback, and network interruption.
4. Use Windows Performance Recorder/Analyzer for CPU scheduling, allocation, file I/O and GPU activity. Verify actual hardware video decode with the GPU Video Decode engine and decoder/driver traces; the D3D device type alone is insufficient.
5. Use PresentMon for present pacing, missed frames and display latency. Treat time from input to first *new video* frame separately from time to an empty window's first present.
6. Record Private Bytes, Working Set and GPU dedicated/shared memory independently. Measure an interval rather than one Task Manager screenshot.
7. Compare cold launches after a reboot separately from warm launches. Report median and p95 over at least 20 launches, with the measurement setup attached.

The CLI smoke report records startup-to-first-present and rendered frame count, along with the graphics backend. It is a correctness observation, not a statistically valid cold-start benchmark. No physical-GPU benchmark is inferred from hosted Windows CI.

## Deliberate current tradeoffs

The Win32 playback timer polls for a new media frame at approximately 16 ms while playing; unchanged frames are not presented. Paused/minimized windows do not keep that timer alive. A future display-clock scheduler can improve high-refresh pacing after measurement; the current code does not claim 144 Hz video or animations.

The next item is prefetched as compressed bytes. It does not keep a second decoder and predecoded surface alive, trading a little transition latency for lower decoder/VRAM use. Media Foundation manages audio synchronization and resampling. There is no custom WASAPI mixer or codec implementation.

DirectWrite text layouts are cached and the renderer limits cache growth. UI state is retained; GPU frame buffers are redrawn when the media frame or interface actually changes. Optional profiling should determine whether dirty-rectangle composition or DirectComposition animations improve a real workload before adding another layer.

Primary references: [DXGI flip model](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model), [D3D11 video decoding in Media Foundation](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation), [PresentMon](https://github.com/GameTechDev/PresentMon).
