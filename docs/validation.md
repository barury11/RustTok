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

## Desktop acceptance checklist

- Play/pause, seek, volume, looping, and navigation with local 16:9 and 9:16 files.
- Successful direct HTTPS playback and explicit failures for 403, expired URLs, unavailable codecs, and interrupted downloads.
- Mixed-DPI monitor movement, resize, minimize/restore, device/driver loss, keyboard-only navigation, IME in the import dialog, and Narrator navigation/actions.
- A long playlist, bookmarks across restart, source URL refresh, cancelled imports and cache eviction while the current file is open.
- Actual GPU decode and present pacing on representative Intel/AMD/NVIDIA machines.

These desktop checks should be recorded when executed. Their presence in this list is not a claim that they passed.
