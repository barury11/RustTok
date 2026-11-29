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

## Native timed captions

**Both local caption formats and one separate public caption read passed on
Windows x64.** The [current evidence](verification-0.4-native-captions.json)
binds those observations to source `186859b3a0708677c2d7a07c0f2dbb046cdbf86a`
and [run 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151).
Local files were selected with `--captions`, followed by actual UIA playback/seek
controls and foreground C input. The caption submenu and file dialog were not
exercised. The public probe verified transport and parsing, not public caption
selection or rendering in the UI. The older `475f3b1b` evidence predates captions.

[`captions.rs`](../src/captions.rs) implements a bounded plain-text subset of
WebVTT and SubRip. The native **Ustawienia → Napisy** submenu offers published
tracks and **Otwórz plik VTT/SRT…** for an explicitly selected local file. The
**C** shortcut disables captions, reenables a loaded timeline, or selects the
first published track when no timeline is loaded. Without a supported published
track, the UI points to the local-file option. The command line accepts
`--captions path` together with exactly one explicit video source. It does not
scan the disk for sidecars or accept an arbitrary subtitle URL. Caption selection
applies to video, not the photo carousel, and is not persisted across launches.

| Bound | Implemented limit |
|---|---|
| Local file or decompressed HTTP response | 512 KiB |
| Parsed timed fragments | 4096 |
| Text per fragment | 4 KiB, including checks before and after plain-text conversion |
| Simultaneous overlay text | 8 KiB, with a UTF-8-safe ellipsis on truncation |
| Published tracks per post | 32; language identifier up to 64 bytes |

Input must be UTF-8; a leading BOM and CRLF/CR line endings are accepted. The
parser validates timestamps and rejects a malformed file, invalid UTF-8 or a
limit violation. A document with no supported nonempty cues is an error. It
supports overlapping intervals, gaps and backward seeks, using half-open
`[start, end)` times. Tags are stripped and recognized entities are decoded once.
WebVTT STYLE, REGION, positioning and karaoke instructions have no rendering
authority. This is not complete browser WebVTT layout support. No HTML, CSS,
JavaScript, WebView, speech-recognition model or translation service is involved.
The format references are the [W3C WebVTT syntax](https://www.w3.org/TR/webvtt1/#syntax)
and the [Library of Congress description of SRT](https://www.loc.gov/preservation/digital/formats/fdd/fdd000569.shtml).

The [`CaptionState`](../src/app/captions.rs) timeline uses the actual Media
Foundation position, including changes caused by pause, seek and playback rate.
An interval index handles overlaps; the current text is reused until the next
cue boundary or a backward seek. During a pending media seek, the overlay is
hidden until the source is ready for its new position. DirectWrite lays out the
bounded plain text and Direct2D draws it over the existing video surface. One
layout is retained until text or available dimensions change. The renderer
limits the overlay's area and can trim long text further to that area. It uses
the existing playback/presentation cadence, with no additional timer or media
engine. The caption text also has a native UI Automation Text node. The ordinary
post description is not used as a substitute transcript.

[`worker_captions.rs`](../src/platform/worker_captions.rs) reads and parses files
on the existing control worker. Captions have their own latest-only slot,
request ID and cancellation flag; requesting comments or importing media does
not overwrite that slot. Published requests require the exact descriptor in the
selected post's metadata, matching post ID and permalink, and an HTTPS CDN URL.
Every redirect is checked by `TikTokCaptionCdn`; the request uses the same own
cookie session and scoped post Referer as the native client. There is one fetch
of the selected track, no metadata refresh, alternative track or automatic retry
after failure. A local file is read through `File::take` with one extra byte to
detect growth beyond the bound and never invokes HTTP. Neither path creates
another worker thread or writes the caption timeline to the disk cache.

UI completion requires both the current stable video key and pending request
ID. Selecting another post clears its predecessor's timeline; Off cancels a
pending request. Resetting media also cancels pending caption I/O. Already loaded
cues survive a quality change of the same post and use the restored media clock;
an unfinished caption fetch is not automatically restarted. Opening comments
does not discard the current caption state. Disabling a loaded track keeps its
timeline in memory so C can reenable it without another fetch.

### Executed caption checks

[`caption-smoke.ps1`](../scripts/caption-smoke.ps1) passed both
explicitly [synthetic fixtures](../tests/fixtures/captions/README.md) against a
real local 45-second MP4 in Windows. An external STA UIA process invokes native
controls and the seek RangeValue pattern, observes the caption Text node and
uses real foreground C input. Required observations cover pause, overlapping
text, a gap, backward seek, off/on, resumed MF clock, new presented frames,
unchanged source-load count and an original GPU capture. Each format kept one
source load and advanced from 16.0200003 to 17.0799986 seconds after resume:
1.0599983 seconds, with 32 new frames for VTT and 31 for SRT. Both final caption
PNGs received direct visual review. These are local fixtures selected through
the CLI, not a test of the caption submenu, file dialog or any TikTok transcript.

The separate [`caption_probe`](../examples/caption_probe.rs) selects at most
one published VTT/SRT track from one fixed public post, then reports the actual
transport/parser outcome without caption text or signed URLs. The current read
of post `7047596209028074758` returned 691 bytes of `eng-US` WebVTT and 12 cues;
the final cue ends at 21.309 seconds. This verifies that track's download and
parse, not its menu selection or overlay. No supported track, empty bytes,
refusal and unsupported content remain `passed=false`; an optional process exit
code of zero alone does not mean the feature passed.
Descriptor provenance and request binding are documented in
[integration](integration.md#opublikowane-napisy-vttsrt). Neither caption path
completes account login, private feeds, mutations, DM, publishing or LIVE.

## Fullscreen, quality and cache controls

Code `186859b3a0708677c2d7a07c0f2dbb046cdbf86a` passed
[Windows CI 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151).
The [current evidence](verification-0.4-native-captions.json) records actual
fullscreen round trips, a public quality switch, and a separate external
accessibility test of the quality and cache menu actions. That menu test used
UIA throughout; its standard MSAA fallback was not used. Windows cache
filesystem, queue-handshake and source-change-guard regressions also passed.
The [`475f3b1b` controls evidence](verification-0.4-native-controls.json), which
did not include menu interactions, and the earlier
[`1f8511c` evidence](verification-0.4.json) remain historical.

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
published video qualities, the new caption submenu described above, and
**Wyczyść nieużywany cache**. Playback is paused
while the synchronous native menu is open, then resumes according to the current
playback intent. No additional rendering engine or polling timer is involved.

The local resume smoke completed six fullscreen phases with 26 new presented
frames and six advancing clock samples, from 1.5687894 to 2.4123923 seconds.
Both normal and maximized round trips passed; source loads remained 2 → 2.
The normal outer rectangle was exactly restored to [0,0,1024,728] on a
1024×768 monitor, with DPI 96 before and after. Before its first show, the
application now fits the hidden window's outer rectangle to the monitor's work
area; later resizing and fullscreen retain their own policies. Physical
multi-monitor and DPI-change coverage remains a separate test.

The existing `--smoke-native` quality test invokes the normal source-selection
handler. The separate [`controls-smoke.ps1`](../scripts/controls-smoke.ps1) now
also exercises the popup: two UIA Settings invocations and three actual menu
actions expand the quality submenu, select an encoding and request cache
cleanup. It closes the app through WindowPattern.Close. The native source and
completion reports must agree with the external actions; finding a menu label
or obtaining a successful accessibility return alone cannot pass the test.
This covers quality and cache, not the caption submenu or file dialog.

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
`--smoke-native` opens the fixed public post
[@scout2015/6718335390845095173](https://www.tiktok.com/@scout2015/video/6718335390845095173)
through the ordinary `BrowseRequest::Video` path. It requires the expected post
ID both at the first frame and after switching, a different published source
group, a new load, a restored seek, new frames, advancing playback and matching
decoder dimensions when provided. The script fails if two distinct selectable
encodings are unavailable or the actual switch is unverified. It does not use
a changing first Discover result; the separate service probe checks Discover.

In the current `--smoke-native` run, the selected encoding was 576×1024 at
1,376,802 bit/s, with the same dimensions reported by Media Foundation. The
position before selection was 2.0235626 seconds; the resume target was
2.0236251, the first new Present was at 2.0430418, and the final switch clock was
2.542896. Sixteen new frames were presented; source loads changed from 1 to 2
without fallback, and both post IDs remained 6718335390845095173.

The separate external menu test selected the actual published label
`576×1024 · 2.24 Mb/s` for the same post. The final source belonged to that
variant and differed from the initial source; Media Foundation reported
576×1024, with loads 1 → 2. The resume target and first new Present were both
0.7633332 seconds; the final clock was 1.5087708, with 19 new frames. This is
the evidence for the popup interaction and its effect on playback, separate
from the ordinary-handler smoke above. Neither test guarantees that another
post exposes the same qualities.

In the `--smoke-native` report, the `first_frame_*` fields describe the initial
source; `quality_switch_*` describes the later switch, and `media_source_kind`
describes the final source. Both sources used `progressive_stream`, but the initial transfer
was already complete at the first frame: 1,307,586 of 1,307,586 bytes. Therefore
this public playback does not prove a frame before EOF; the separate controlled
progressive test supplies that evidence.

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
partial work, foreign files and directory errors. These regressions, the
Windows locked-file test and the source-change-guard tests passed in the current
run. The separate external UIA menu test also completed the normal cleanup
action: one explicitly created disposable media file, 39 bytes, was removed;
the foreign-name and `.part` guard files retained identical SHA-256 values.
The native report recorded no cleanup errors, cancellation or limit, released
the source-change guard, and playback continued. These filesystem observations
come from the live external test and native completion report; the live cache
itself is not included in the artifact. Cancellation during cleanup was not
exercised through UI, so its backend regressions remain a separate proof.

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

### Evidence scope of the current run

The current run passed 134 portable tests, 213 Windows x64 tests and three
separately executed native Media Foundation probes. All 108 required evidence
checks for the two local caption formats, settings/cache and reply-panel
scenarios passed. The [evidence record](verification-0.4-native-captions.json)
binds observations to the exact source commit, individual CI steps and archive
bytes. Downloaded ZIPs were independently checked against their Actions
digests; executable/build-info identity, PE architecture and notice hashes were
also checked. ARM64 passed build/static checks, without runtime execution.

Four current PNGs received direct visual review: local VTT, local SRT, settings
after quality/cache actions, and the restored comments panel. The popup is
closed in the settings screenshot, and the thread screenshot is after returning;
their interaction sequences are established by the separate accessibility and
application reports. Seven PNG/BMP pairs had identical decoded pixels, which
does not imply that every capture was manually viewed. Photo navigation and its
muted audio clock passed, without a physical listening test. Public caption
download/parse passed; public search remained HTTP 403 / `access_denied`, with
no verified results. These are separate from the required UI-scenario pass.
See [validation](validation.md) for the complete observations and limits.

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
