# Validation record

This document distinguishes compiled code, executed tests, runtime smoke results, and functionality that still depends on an external service.

## RustTok 0.2: recorded result

Source commit: **`6fa986fb4bc5624c20d05552c3dd17d4e63d8d8e`**.
[Run 46201630899](https://github.com/barury11/RustTok/actions/runs/46201630899)
completed successfully for portable tests, Windows x64 and the ARM64 build.
Date: 2026-11-29 Europe/Warsaw (2026-11-28 UTC on the runner).
The complete numeric record is [verification-0.2.json](verification-0.2.json).

| Check | Observed result |
|---|---|
| Portable regression tests | 37 passed; formatting and Clippy passed |
| Windows x64 unit tests | 48 passed; one native-media integration test was intentionally ignored in this invocation and then explicitly run and passed |
| x64 and ARM64 compilation | Default online build and `--no-default-features` build passed strict Clippy and release compilation |
| Native UI and H.264/AAC playback | Actual application launches, frame transfers, clock progress, captures and background composition checks passed |
| WebView2 lifecycle | Real Runtime 131.0.2903.86; fixed HTML rendered and executed its button interaction; hide/resize/close/return-to-local/recreate cycle passed; browser PNG captured |
| Embedded accessibility | An external Windows PowerShell UIA reader found visible native navigation (`FrameworkId = RustTok`) and the document's actual button (`FrameworkId = Chrome`) beneath the custom root |
| Recovery UI | Forced failure state exposed Retry, browser fallback and return-to-player controls |
| System browser fallback | Windows accepted the real HTTPS ShellExecute action; the test does not assert the external browser's page or account state |
| Public TikTok | Official `/foryou` loaded, a 720×960 video was playing at 8.109542 s with readyState 4, muted audio and no media error; a second video was preloaded; TikTok showed its own login overlay |
| Account operations | No authenticated end-to-end check; no comments, likes, messages, uploads or other account mutations performed |
| ARM64 execution | Not executed on ARM64 hardware; compiled, linted and PE architecture verified |

All four downloaded EXEs were checked against their packaged SHA-256 records,
byte sizes and PE architecture. The online x64 EXE is **1,067,520 bytes**, ARM64
**986,624 bytes**. The native-only variants are **951,808** and **878,592 bytes**.
These are executable sizes, not RAM measurements; WebView2 has separate runtime
and process costs. The first native UI present was 399.3633 ms in one CI launch,
and 45.2264 ms in a later playback invocation. These isolated observations are
not cold-start benchmarks. The online timing field measures the first native
chrome present, not completion of TikTok loading.

The compositor captures are real, separate native and WebView2 images. An
optional full desktop capture was unavailable because the complete window
extended outside the runner's desktop bounds. No composited or generated image
is presented as a complete desktop screenshot.

### Failure found and corrected during this change

The first online run correctly failed after the fixture did not load.
`NavigateToString` commits an `about:blank` source, while its navigation-start
event used an internal `data:text/html` URI. The production HTTPS guard rejected
that test-only navigation. The fix grants one bounded HTML navigation only in
the diagnostic host, armed by its fixed-page method; production and public-page
navigation still reject data URLs. The subsequent trace confirmed that exact
event sequence and both real fixture cycles passed.

Review also identified stale native-player actions and stale native focus after
the browser received focus. The application now rejects local playback actions
while online, and UIA checks current node membership plus the owning GUI thread's
actual focused HWND. Windows regression tests and the external UIA probe passed.

The public-site probe is independent of account acceptance and network
availability. CI's `continue-on-error` on that diagnostic means an overall green
build alone is not evidence of a working TikTok service; inspect its report.
In the recorded run above, the public probe itself passed and recorded actual
media progress. Authenticated coverage remains explicitly unverified in
[features.md](features.md).

## Local development environment

- Portable application/source/cache/layout regression tests run on Linux.
- Windows x64 and ARM64 code is typechecked using the MSVC target bindings.
- Formatting and Clippy warnings are treated as gates.
- No local Linux check can prove a Windows COM decoder, GPU driver, or screen reader works at runtime.

## Windows CI

`.github/workflows/ci.yml` builds both Windows architectures. The x64 job executes the Windows tests (including DPAPI and UI Automation COM ABI tests), runs the real application with a deterministic local H.264/AAC fixture, and captures the rendered UI and video frame. It also explicitly runs the normally ignored native media regression test.

See the exact commit's [Actions run](https://github.com/barury11/RustTok/actions/workflows/ci.yml) for the result. Failure is not silently treated as a successful smoke check. ARM64 binaries are built and linted on an x64 host; physical ARM64 execution remains a separate check.

## External TikTok probe

The public video linked by TikTok's own embed documentation returned a readable page and the actual Rust parser extracted its video metadata. Requests for the returned CDN file were denied with HTTP 403, including a retry with matched user-agent headers. This verifies page parsing only. See `integration.md` for the URL and method, without retaining expiring signed CDN URLs or response bodies.

A bounded follow-up tried three additional media URLs already published in that page's H.264 bitrate list, with the matching user agent and public-page Referer. Two returned HTTP 403 HTML; the third redirected to TikTok's `/404` page. The page had no download address. No usable video fallback was verified.

## Regressions discovered by native verification

The first Windows run passed 33 native unit tests and both application launch/playback checks, then correctly failed the explicit cached-media regression: a path containing spaces and Polish characters could not be opened through its percent-encoded file URL. The player now converts only local file URLs to native Windows UTF-16 paths at the Media Foundation boundary; signed HTTPS sources remain unchanged. The cache regression remains a required step.

Actual frame captures also exposed Media Foundation clearing UI pixels outside the video destination. Composition now transfers video first and repaints the surrounding interface in one Direct2D batch. The smoke script checks a stable background pixel in both the empty and playing frames, and requires at least eight successful video transfers. Runtime reports and captures in each run remain the authoritative result for these fixes.

## Desktop acceptance checklist

- Play/pause, seek, volume, looping, and navigation with local 16:9 and 9:16 files.
- Successful direct HTTPS playback and explicit failures for 403, expired URLs, unavailable codecs, and interrupted downloads.
- Mixed-DPI monitor movement, resize, minimize/restore, device/driver loss, keyboard-only navigation, IME in the import dialog, and Narrator navigation/actions.
- A long playlist, bookmarks across restart, source URL refresh, cancelled imports and cache eviction while the current file is open.
- Actual GPU decode and present pacing on representative Intel/AMD/NVIDIA machines.

These desktop checks should be recorded when executed. Their presence in this list is not a claim that they passed.
