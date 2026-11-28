# Validation record

This document distinguishes compiled code, executed tests, runtime smoke results, and functionality that still depends on an external service.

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
