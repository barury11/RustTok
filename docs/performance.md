# Performance measurement

## Recorded 0.2 executable sizes

The verified binaries from [run 46201630899](https://github.com/barury11/RustTok/actions/runs/46201630899)
at source `6fa986fb4bc5624c20d05552c3dd17d4e63d8d8e` have these byte sizes:

| Build | Windows x64 | Windows ARM64 |
|---|---:|---:|
| Default, online capable | 1,067,520 | 986,624 |
| Native player only | 951,808 | 878,592 |

These numbers exclude the shared WebView2 Runtime, its processes and profiles.
They do not measure RAM or prove that online mode is faster than another client.
Hashes and runtime observations are in [verification-0.2.json](verification-0.2.json).

## Measurement boundaries

RustTok 0.2 has two different resource profiles. Native mode uses Windows
graphics/media and does not initialize a browser environment. Online mode
starts the shared WebView2 Runtime on demand and displays the official TikTok
website. Measure these modes separately; a small Rust executable does not
describe the memory or disk footprint of an active browser engine.

The default build enables `online`. `--no-default-features` builds without the
WebView2 dependency and embedded host. The default build with web mode unused
is also a distinct measurement case: compiled code is present, while the web
environment has not been created. None of these choices alone proves the
lowest possible memory, latency, energy use or total installation size.

## Historical 0.1 baseline

The previous native-only version was validated at commit
`f0e35a9b01ee400abadd223c7d9e4a3bc370f302` in
[Windows CI run 46198058830](https://github.com/barury11/RustTok/actions/runs/46198058830).
Its release executable sizes were:

| Version / architecture | EXE bytes |
|---|---:|
| 0.1, Windows x64 | 908,800 |
| 0.1, Windows ARM64 | 839,168 |

These are historical artifact sizes, not 0.2 sizes and not total system
dependencies. The one-run startup observations are recorded in
[validation.md](validation.md); they are smoke observations, not a distribution
of cold/warm startup benchmarks. There was no measured RAM baseline. Do not
reuse those figures to describe online mode or infer current performance.

**0.2 size and performance:** use the exact commit's CI artifacts for binary
size and smoke results. No comparative desktop benchmark, online memory figure
or hardware-decoding result is claimed until measured with a stated setup.

## Enforced native-player budgets

| Resource | Bound / behavior in native mode |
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

The media-cache budget covers compressed media and incomplete media downloads;
small metadata sidecars and filesystem overhead are additional. Decoder
surfaces, DWM, shared GPU memory, system audio and the OS filesystem cache are
not included in the application's private working set.

**These bounds do not govern TikTok's web traffic or WebView2 storage.** Its
cookies, resources and browser cache are in the separate user data folder.
Closing web mode releases its controller; it does not delete the persistent
profile or imply that every runtime process exits synchronously.
[Microsoft user data folders][ms-udf] · [Process model][ms-process]

Minimization currently sets the web view invisible. It does not call
`TrySuspend`, pause website media or tear down the controller. Do not report
minimized web mode as zero CPU/audio activity. Pause with the site's controls
or return to the local player to close the controller.

## Online-mode cost controls

- Initialize WebView2 only when web content is requested, including `--online`.
- Reuse one environment/controller for page navigation instead of a hidden
  browser per feature.
- Keep the custom navigation and local player native; no web splash screen.
- Pause local playback on the transition to online content and release the
  browser controller when returning to local mode.
- Use a shared Evergreen Runtime rather than bundle a fixed browser version.
- Offer the system-browser path when the user prefers it or the embedded
  environment fails. The browser's resource use remains part of the overall
  workload even though it is outside the RustTok process.

These choices follow Microsoft's recommendations to defer web creation,
minimize redundant instances and measure real scenarios. They are design
controls, not guaranteed RAM ceilings. WebView2 uses multiple processes, and
site isolation/content can affect their number.
[Performance guidance][ms-performance] · [Process model][ms-process]

## Reproducible Windows procedure

1. Record Windows version, GPU/driver, CPU, RAM, display refresh rate, app
   commit, architecture, power mode and codec/resolution/frame rate. For web
   runs, also record Runtime version, login state, page, network conditions
   and whether a system browser is already running.
2. Build with `cargo build --locked --profile profiling --target
   x86_64-pc-windows-msvc` for symbols. Compare EXE sizes using the release
   profile. Produce a separate `--no-default-features` build when comparing
   native-only binaries, and label each build.
3. Capture an empty native window, paused/playing local 1080p video, repeated
   next/previous navigation, minimized playback and network interruption.
   Use the same local source for every native comparison.
4. Capture first online initialization/navigation separately from a later
   navigation, paused/playing web video, minimized web mode, return to native
   mode, repeated open/close cycles and a network failure. Do not start the
   local decoder and a web video simultaneously in a resource comparison.
5. Use Windows Performance Recorder/Analyzer for CPU scheduling, allocation,
   file I/O and GPU activity. Verify actual hardware video decode with the GPU
   Video Decode engine and decoder/driver traces; the D3D device type alone is
   insufficient.
6. Use PresentMon for native present pacing, missed frames and display latency.
   Treat input-to-first *new video* frame separately from an empty window's
   first present and from web navigation completion. For web mode, measure
   first visible useful content and playback separately; an HTML load does
   not establish either result.
7. Record Private Bytes, Working Set and GPU dedicated/shared memory
   independently over an interval. Include browser, renderer, GPU and helper
   processes associated with RustTok's WebView2 environment. Avoid double
   counting shared memory when describing totals; report the measurement
   method. Include the separate browser in a fallback comparison.
8. Separate cold launches after reboot from warm launches. Report median and
   p95 over at least 20 launches with the setup attached. For site comparisons,
   use the same account/content/workload and explain unavoidable cache/network
   variation rather than presenting a different feed as an equivalent test.

The CLI smoke report records startup-to-first-present and rendered frame count
with the graphics backend. It is a correctness observation, not a statistically
valid cold-start benchmark. No physical-GPU benchmark is inferred from hosted
Windows CI. Account acceptance and browser compatibility are separate from
performance measurements.

## Deliberate native-player tradeoffs

The Win32 playback timer polls for a new media frame at approximately 16 ms
while playing; unchanged frames are not presented. Paused/minimized native
windows do not keep that timer alive. A future display-clock scheduler can
improve high-refresh pacing after measurement; the current code does not claim
144 Hz video or animations. TikTok's web renderer has its own scheduling.

The next item is prefetched as compressed bytes. It does not keep a second
decoder and predecoded surface alive, trading transition latency for lower
decoder/VRAM use. Media Foundation manages audio synchronization and
resampling. There is no custom WASAPI mixer or codec implementation.

DirectWrite text layouts are cached and cache growth is limited. UI state is
retained; GPU frame buffers are redrawn when the media frame or native
interface changes. Profiling should determine whether dirty-rectangle
composition or DirectComposition animations improve a real workload before
adding another layer.

## Primary references

- [DXGI flip model](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model)
- [D3D11 video decoding in Media Foundation](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation)
- [PresentMon](https://github.com/GameTechDev/PresentMon)
- [WebView2 performance][ms-performance]
- [WebView2 process model][ms-process]
- [WebView2 user data folders][ms-udf]

[ms-performance]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/performance
[ms-process]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model
[ms-udf]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/user-data-folder
