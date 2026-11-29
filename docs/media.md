# Native media pipeline

`src/media/mod.rs` uses the Windows Media Foundation Media Engine in frame-server mode. It does not embed a browser. Windows handles demuxing, codec selection, playback timing, buffering and audio output. RustTok supplies the same D3D11 device used by its interface through `IMFDXGIDeviceManager` and requests BGRA output for composition.

`TransferVideoFrame` scales and letterboxes the decoded image into the renderer's D3D11 surface. There is no application-side mapping of decoded frames, RGB pixel upload or CPU readback. This is **not a guarantee that every source is hardware decoded**: support depends on the media codec, installed Windows decoders, hardware and driver. GPU-to-GPU processing can still copy or convert surfaces. Verify the actual decoder with an ETW capture before publishing performance numbers.

## Lifetime and threading

1. Initialize COM on the application's UI thread.
2. Create `MediaFoundationGuard::startup()` on that thread.
3. Create the renderer with BGRA and video support. Do not use `D3D11_CREATE_DEVICE_SINGLETHREADED`.
4. Create a `MediaPlayer` using that device and the application window.
5. Keep control and rendering calls on the same thread. The player activates D3D11 immediate-context multithread protection because Media Foundation shares the device with the renderer.
6. Drop the player before destroying its window or releasing the renderer. Drop the Media Foundation guard before uninitializing COM.

The callback contains an atomic window handle, never a pointer or reference to application state. It posts `MEDIA_EVENT_MESSAGE` with the numeric Media Engine event in `WPARAM` and `param2` in `LPARAM`. It does not call the engine or rendering code from the callback. `NOTIFYSTABLESTATE`, if received, is handled synchronously with `SetEvent`, as required by the Media Engine contract.

The callback is disabled before `Shutdown`. Application shutdown must still destroy the player before the window; a callback already in flight can have read the previous handle. The `Rc` phantom markers prevent moving the player and guard to unrelated threads.

## Presentation

While video is playing and the window is visible, call `has_new_frame()` at the display cadence. The implementation calls the COM vtable directly to preserve the distinction between `S_OK` (new frame) and `S_FALSE` (no new frame). The generated `windows` crate convenience method turns both into `Ok`, which would otherwise encourage presenting unchanged video at the monitor refresh rate.

When a frame is available, transfer it into the video rectangle first, then draw the surrounding interface and overlays. The order matters because `TransferVideoFrame` may clear outside its destination rectangle. A paused frame can also be transferred after a resize or an interface update. Gate transfers on `is_ready()` and `has_video()`. Stop presentation polling when paused or minimized.

`load()` starts asynchronous loading. The application owns playback intent and calls `play()` when appropriate. A `CANPLAY` callback must not override a user-requested pause. Use `error_description()` for user-facing errors; it intentionally omits source URLs and credentials.

Local sources retain file URLs in the application model. At the Media Foundation boundary, the player converts these URLs to native UTF-16 file paths before calling `SetSource`. This avoids a Windows resolver failure observed with percent-encoded spaces and Polish characters in cached paths. HTTPS URLs, including signed query strings, are passed unchanged. Decoded NUL characters are rejected.

## Fullscreen, quality and cache controls

These controls were added after the recorded `1f8511c` run. Their new Windows
execution is pending the next CI run; the existing [verification report](validation.md)
does not establish their runtime behavior.

### Fullscreen and the native settings menu

[`fullscreen.rs`](../src/platform/fullscreen.rs) implements borderless fullscreen
on the current monitor. The button or F11 changes the existing HWND's styles and
size without replacing the media source or Media Engine. F11 or Esc restores the
saved `WINDOWPLACEMENT`, including an originally maximized window. Workspace
coordinates are restored through `SetWindowPlacement`, not interpreted as screen
coordinates. Monitor and DPI notifications refit the fullscreen window; this is
not an exclusive display-mode switch.

The **Ustawienia** button and Ctrl+, open a native Windows popup menu implemented
in [`playback_settings.rs`](../src/platform/playback_settings.rs). It exposes
published video qualities and **Wyczyść nieużywany cache**. Playback is paused
while the synchronous native menu is open, then resumes according to the current
playback intent. No additional rendering engine or polling timer is involved.

The new fullscreen smoke requires new presented frames and advancing playback
through fullscreen entry and exit, restoration of normal and maximized window
state, and an unchanged source-load count. Compilation and geometry-only tests
are not substitutes for that execution. Physical multi-monitor and DPI-change
coverage remains a separate test.

### Published H.264 qualities

[`quality.rs`](../src/tiktok/quality.rs) models one post's published H.264
encodings separately from each encoding's interchangeable CDN mirrors.
[`client.rs`](../src/tiktok/client.rs) reads `bitrateInfo[].PlayAddr` and its
optional width, height, bitrate and other descriptors. Labels use actual returned
dimensions and bitrate rather than inferred resolution names. Signed URLs remain
unchanged. Invalid optional descriptors can remove an explicit menu choice while
leaving its already validated addresses available to Auto; ambiguous encoding
identities are not offered. Media addresses retain the existing limit of 64.

An explicit choice has a deterministic key containing the post ID and encoding
descriptors, with no URL signature or `PlayAddr.Uri`. The worker resolves that
key again after a metadata refresh and only tries mirrors in the selected group.
It cannot use the previously selected encoding's cache entry before this check.
A missing or ambiguous choice returns an error rather than silently becoming
Auto. Normal transport refusal and cancellation still stop the operation.

Changing quality records the current playback position, loads the chosen source
and restores its position through the ordinary bounded seek path while preserving
playback intent. A new transfer may be required. Auto retains the ordinary source
and cache selection policy; neither mode performs adaptive bitrate switching.
The live quality smoke can run only when the returned post has at least two
distinct selectable encodings. It requires the same post, a different published
source group, a new load, a restored seek, new frames, advancing playback and
matching decoder dimensions when provided. Fewer than two suitable encodings
leave the switch explicitly unverified; they must not set
`quality_switch_verified=true`.

### Safe asynchronous cache cleanup

[`worker_cache.rs`](../src/platform/worker_cache.rs) gives cleanup one separate
maintenance slot in the existing transfer worker. The request does not cancel
the current transfer. The worker emits `CacheClearReady` after its earlier
transfer results, so a newly prepared file is not protected by an obsolete
snapshot taken at the initial click. Prefetch is suppressed from the request.
At Ready, the UI either replies Busy without deletion, or blocks source changes,
invalidates its speculative cache map and acknowledges the current active file.
It keeps that guard until the matching final result, including after Esc cancels
an operation already in progress. Pause, seek, volume and presentation remain
available. Queued source events still have generation checks.

The acknowledgement wait uses a condition variable with a five-second bound;
cancel and shutdown wake it. Busy, timeout and cancellation do not schedule a
retry. [`DiskCache::clear_unused`](../src/cache/mod.rs) visits at most 4096
directory entries and removes only regular files in the cache's existing owned
media namespace and their owned sidecars. Active paths, symlinks, foreign names
and all `.part` spools are preserved. A progressive source continues to own its
spool until its last owner releases it, even after transfer completion.
Cleanup does not traverse other directories or operate on session files,
library entries or original imports.

The final report distinguishes completed cleanup, partial cleanup, Busy,
cancellation before deletion and failure. Removed byte counts describe deleted
media files, not guaranteed physical free-space recovery. Tests cover fresh
pins after a queued Prepared result, cancellation before ACK, timeout, shutdown,
partial work, foreign files and directory errors; the Windows locked-file test
and new UI integration still need the pending Windows run. These helper tests
alone are not an end-to-end click test of the settings action.

## Validation boundaries

### Progressive byte stream in 0.4

`src/media/byte_stream.rs` implements IMFByteStream over a bounded growing file
written by WinHTTP. Complete initial MP4 metadata is required before publication.
The capabilities advertise readable, seekable, remote, partially downloaded and
slow-seek behavior as appropriate. Pending bytes are not EOF. A private MF queue
performs BeginRead; Close and seek cancellation synchronize with publication into
the caller's buffer. This is sequential transfer, not HTTP Range fetching.

Transfer, source and queued jobs share an owner. The final owner closes file
handles before removing the spool. A dropped writer marks failure and wakes
readers. MediaPlayer retains the source until replacement/shutdown. Missing
length or late metadata uses complete-cache playback. A rejected stream has one
bounded complete-download fallback. Rate limits stop candidate retries.

The explicit `native_progressive_media_smoke` test consumes
`RUSTTOK_PROGRESSIVE_TEST_VIDEO`; `RUSTTOK_PROGRESSIVE_TEST_REPORT` records JSON.
CI generates a real 45-second synthetic MP4, feeds it in 64 KiB chunks, requires
a successful GPU frame transfer before EOF, and verifies seek, cancellation and
temporary-file removal. It makes no TikTok request.

### Native photos in 0.4

WIC decodes bounded JPEG/PNG off the UI thread; WebP depends on installed Windows
codecs. Dimensions and allocations are checked, EXIF orientation applied, and the
maximum edge is 2048 pixels. The worker returns owned PBGRA8 bytes, not COM
interfaces. The UI validates the frame and uploads it once to Direct2D. Photo
navigation is separate from post navigation.

Published photo soundtracks use a bounded 16 MiB WinHTTP download in the same
disk cache, including the post's scoped cookie/referrer context. Media Foundation
opens the complete local audio file; no additional playback engine is created.
Audio generation belongs to the post, so changing an image does not cancel or
reload its soundtrack. Leaving the post cancels the transfer and stops playback.
Audio-only UI updates use a 250 ms timer without video-frame polling, and pause
or minimization disables that timer. The player exposes separate HasAudio and
HasVideo states so image navigation and media controls remain independent.

The explicit `native_photo_audio_smoke` test uses `RUSTTOK_AUDIO_TEST_FILE` and
writes `RUSTTOK_AUDIO_TEST_REPORT`. CI generates an audio-only synthetic MP3 and
checks native track detection, playback-clock progress, pause, seek, resume and
stop. The public photo UI smoke also checks one audio load and clock continuity
across the normal next-photo action. These tests use muted playback and do not
claim that a human listened to a physical audio output.

The native rate control cycles through 0.5, 1.0, 1.5 and 2.0 using
`IMFMediaEngine::SetDefaultPlaybackRate` and `SetPlaybackRate`; setting both
prevents an observed current-rate reset while the engine prepares playback.
The selected value is reapplied after loading
the next source in the current application session. The same control applies
to a carousel's audio track. The public setter rejects non-finite values and
rates outside that interval, and reports a decoder refusal to the caller. The
explicit local video and audio regressions measure the advancing media clock
against a monotonic wall clock at 1.5x, then restore 1x. A successful setter/getter
alone does not satisfy that playback test.

### Runtime coverage

Building for Windows verifies the generated COM signatures and Windows dependency features. It does not establish that a particular GPU, codec or remote URL works. Run desktop playback checks for local H.264/AAC MP4, remote HTTPS media, pause/seek/end-of-media, resize, minimize/restore and repeated source switches. Measure CPU, GPU, working set and frame presentation with actual playback.

Windows N installations need the Media Feature Pack. Microsoft lists Windows Server 2012 as the minimum server for the [Media Engine factory](https://learn.microsoft.com/en-us/windows/win32/api/mfmediaengine/nf-mfmediaengine-imfmediaengineclassfactory-createinstance); Server CI still does not substitute for Windows 10/11 hardware and driver testing. The opt-in native smoke test in `src/media/smoke.rs` exercises actual pipeline creation, loading and a GPU frame transfer when supplied with a local test video. It also publishes that fixture through the real disk-cache transaction, checks the container-derived `.mp4` suffix, converts the canonical cache path containing spaces and Polish characters into a file URL, then loads and plays the cached copy using a fresh native engine. The cache transport in this test is local and makes no network request.

Audio playback needs a working Windows output endpoint. The CI-only `scripts/ci-audio.ps1` starts Windows Audio and, if the disposable runner has no output device, installs the pinned official [VB-CABLE](https://vb-audio.com/Cable/) base driver after SHA-256, publisher and Windows Authenticode checks. VB-CABLE is VB-Audio donationware; contributions are welcome under its [licensing model](https://vb-audio.com/Services/licensing.htm). The script changes no driver signature enforcement and installs no certificate. This dependency is not bundled with RustTok and is never installed on the user's computer. The native smoke separately requires a real Media Foundation audio clock, pause, seek, resume and stop; successful device installation alone is not playback evidence. CI cannot establish that a human heard sound through physical speakers.

## Primary references

- [Media Engine creation and modes](https://learn.microsoft.com/en-us/windows/win32/api/mfmediaengine/nf-mfmediaengine-imfmediaengineclassfactory-createinstance)
- [DXGI device-manager attribute and hardware acceleration](https://learn.microsoft.com/en-us/windows/win32/medfound/mf-media-engine-dxgi-manager)
- [DXGI device-manager creation requirements](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mfcreatedxgidevicemanager)
- [D3D11 immediate-context multithread protection](https://learn.microsoft.com/en-us/windows/win32/api/d3d11_4/nn-d3d11_4-id3d11multithread)
- [OnVideoStreamTick and its return values](https://learn.microsoft.com/en-us/windows/win32/api/mfmediaengine/nf-mfmediaengine-imfmediaengine-onvideostreamtick)
- [TransferVideoFrame behavior](https://learn.microsoft.com/en-us/windows/win32/api/mfmediaengine/nf-mfmediaengine-imfmediaengine-transfervideoframe)
- [Media Engine event contract](https://learn.microsoft.com/en-us/windows/win32/api/mfmediaengine/ne-mfmediaengine-mf_media_engine_event)
- [Load and SetSource behavior](https://learn.microsoft.com/en-us/windows/win32/api/mfmediaengine/nf-mfmediaengine-imfmediaengine-load)
- [Source resolver accepts native local file names](https://learn.microsoft.com/en-us/windows/win32/api/mfidl/nf-mfidl-imfsourceresolver-createobjectfromurl)
