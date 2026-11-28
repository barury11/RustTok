# Scenarios for broad TikTok support

Decision date: **2026-11-29 (Europe/Warsaw)**, in the session dated
**2026-11-28 UTC**. This document records the engineering choice
and its acceptance criteria. It is not evidence that an authenticated account
workflow has passed. Actual build and runtime results belong in
[validation.md](validation.md); the per-feature contract is in
[features.md](features.md).

## Goal and unavoidable tradeoff

The requested product has three goals: broad TikTok functionality, a custom Rust
interface, and a small, responsive Windows application. The existing native
player meets the last two goals for local files and available media URLs. It
does not provide a TikTok account session or a personalized feed.

The practical extension is a native shell with an **optional, on-demand official
TikTok web surface**. The shell and local player remain custom Rust UI. Account
interactions inside that surface use TikTok's own interface. This gives up full
visual control over the account UI and incurs browser-engine resource use while
the web surface is open. WebView2 uses browser, renderer and helper processes;
its memory cannot honestly be counted as only the Rust executable's working
set. [Microsoft process model][ms-process]

"All key features" therefore means the consumer functions in the feature
matrix, to the extent TikTok makes them available on desktop for that account.
It does not mean a complete reimplementation of the mobile app, undocumented
service access, or a claim of successful account tests without an account.

## Evaluated scenarios

| Scenario | What it can deliver | Dependency or failure condition | Decision |
|---|---|---|---|
| **A. Fully native UI using official developer APIs** | Authorized profile/video metadata; separately approved publishing integration | Documented Display API covers profile and creator-video metadata, not a general consumer feed or social-action API. Posting needs product/scope approval and user authorization. | Keep the existing narrow Display API adapter. Reject as the sole path to the requested consumer feature set. |
| **B. Fully native UI using public page JSON and private service endpoints** | Best-effort public-post metadata; native playback when a published media URL is actually accessible | No stable public account-service contract. Public metadata can exist while the CDN denies the video. Private endpoint changes would require continuing compatibility work. | Preserve the bounded public importer as an optional convenience. Reject as the account/feed foundation. |
| **C. Native Rust shell plus lazy WebView2** | Official desktop feed, navigation, login and available account workflows inside the app; native local playback remains separate | Requires WebView2 Runtime; site/authentication compatibility and desktop feature availability must be checked. Uses more RAM while open. | **Selected primary path.** Build and test this first. |
| **D. Native launcher plus system browser or installed web app** | Official website in the user's normal browser, with that browser's login and permissions | Leaves RustTok's content surface; browser installation, settings and web-app support belong to the browser | **Plan B for C.** Also a deliberate low-overhead RustTok mode. Do not silently install a browser or a web app. |

Scenario A's boundary follows the documented Display API endpoints
`/v2/user/info/`, `/v2/video/list/` and `/v2/video/query/`. Login Kit establishes
authorization; it does not turn those endpoints into a full consumer API.
Direct Post is a distinct integration: it requires a registered app, approved
`video.publish` access and user consent; unaudited clients have visibility
restrictions. An embedded website session does not supply those API approvals.
[Display API][tt-display] · [Login Kit][tt-login] · [Direct Post][tt-post]

Scenario B was not rejected on speculation alone. The existing read-only probe
parsed a real public post but received HTTP 403 for its published playback URL.
The publicly supplied alternatives did not produce usable media either. See
[the probe record](integration.md#read-only-live-probe-2026-11-28-utc).
Recreating signatures, importing another browser's cookies, defeating
challenges, or adding a proxy service is not a repair implemented by this plan.

## Why C is the best feasible first implementation

TikTok itself documents a desktop web experience with For You, Explore and
LIVE, as well as saved-video collections. Its creator tools have a desktop
entry at TikTok Studio. These are existing official product surfaces that the
app can present without inventing service endpoints. This is stronger coverage
evidence than a generic OAuth integration or an importer that reads one public
video. [Desktop update][tt-desktop] · [TikTok Studio][tt-studio]

The decision is conditional: WebView2 provides the web platform, but Microsoft
does not certify every TikTok workflow inside it. A successful controller
creation or HTTP response is not proof that login, messaging or publication
works. If a key workflow fails in the embedded view and works in the system
browser, D is the supported route for that workflow until C is fixed and
retested.

## Implementation contract

1. **Keep startup native.** Create no WebView2 environment for local-player use.
   Create the web surface only after a TikTok navigation request, without
   blocking the Win32 message loop. Microsoft recommends initializing WebView2
   when real web content is needed and reusing a control for navigation.
   [Performance guidance][ms-performance]
2. **Use one web environment and one active content surface.** Native navigation
   selects verified official entry URLs. Back, forward, reload and a clear
   browser fallback should not depend on TikTok's DOM selectors. Do not create
   a hidden web control per feature.
3. **Keep sessions explicit.** Give RustTok its own writable WebView2 user data
   folder at `%LOCALAPPDATA%\RustTok\WebView2`. Cookies and web storage stay managed by WebView2;
   do not extract them into the native importer. WebView2 stores browser state
   in its user data folder. A separate system browser has a separate session;
   opening it is not a session-transfer mechanism. [User data folders][ms-udf]
4. **Keep the website responsible for account actions.** The user signs in,
   chooses recipients/content/privacy, and submits through the official UI.
   The host does not inject clicks, scrape DMs, replay account requests or claim
   native likes/comments when it only opens a page.
5. **Handle navigation deliberately.** Validate host-controlled entry URLs;
   encode search terms as query data. Distinguish official TikTok navigation
   from external destinations and non-web schemes. Never pass arbitrary
   script, file or shell text to a system-browser launcher. If an external
   identity provider cannot complete in the embedded session, offer a restart
   in the system browser, with its independent login. Keep the current TikTok
   URL; from another origin, restart the selected TikTok section rather than
   replay the external provider's session URL.
6. **Make failure recoverable.** Show initialization/navigation/process errors,
   keep the shell usable, and offer an explicit retry or browser fallback.
   Bound retries; do not continuously reload a challenge or login wall.
7. **Release resources intentionally.** Stop native playback when switching to
   web video. When the web surface is closed, close its controller. Repeated
   opening/closing and asynchronous callbacks after closing must be tested.
   Microsoft documents `Close` for controller shutdown. The current host only
   hides the view on minimize; it does not guarantee web-media pause. If
   suspension is added later, it is best effort and requires an invisible
   control. [Process lifecycle][ms-process] · [Suspend API][ms-suspend]
8. **Use Evergreen Runtime.** Detect and explain a missing Runtime. Link the
   official Microsoft installer or use the browser fallback; do not bundle a
   large fixed browser runtime to claim a small total install. Evergreen uses
   a shared, updating Runtime, but it still must be present.
   [Runtime distribution][ms-distribution]

These are acceptance requirements, not a list of silently assumed completed
work. Changes to the implementation must be reflected in the verification
record before a release is described as validated.

The implementation intentionally keeps one web view: user-initiated HTTPS
popups navigate that view, while unsolicited windows are blocked. Separate
popup/opener login flows remain an account-acceptance case. `F6` returns focus
to native navigation; the website otherwise owns text input and page shortcuts.
Neither decision establishes compatibility with every provider.

## Fallback triggers and stopping criteria

| Observed condition | Next action | What must not be claimed |
|---|---|---|
| Runtime missing or controller/environment creation fails | Keep native mode usable; show the error, an official Runtime route and system-browser option | That the web feature loaded |
| Page/navigation fails or a renderer/browser process exits | Surface the failure; allow explicit reload/reopen and browser fallback | That retries repaired the cause without a new successful test |
| Login provider rejects embedded authentication or a flow requires browser capabilities not available in the host | Restart the workflow at the selected TikTok section in the system browser if the current origin is external | That external login signed the WebView2 session in or reused the embedded provider session |
| A native route is obsolete, unavailable or redirected | Keep the final official page usable; return to the TikTok home page and use its own navigation; update the route after verification | That an HTTP 200 proves the intended feature exists |
| A function is absent from desktop for the account/region | State the availability limit; use the official mobile app or relevant TikTok tool | Full mobile parity |
| Public importer gets 401/403, HTML instead of media, or an expired address | Report the importer error; open the original official post in the web surface/browser | Native playback success, or automatic restriction bypass |
| Performance exceeds the measured budget for a target machine | Measure the full process group, stop unused surfaces, compare the same session/workload in a browser; prefer native-only/browser mode if needed | "Fastest" or a RAM figure measured only for RustTok.exe |

Repeatedly trying an inaccessible API is not Plan B. A fallback must change the
technical dependency that caused the failure. If both embedded and normal
official web access fail, retain the local player and report the unavailable
service rather than inventing a successful integration.

## Verification gates

### Gate 1: deterministic host behavior

Run formatting, Clippy with warnings denied, portable tests, and Windows x64/
ARM64 compilation. Exercise URL parsing/encoding with spaces, Unicode, `&`,
fragments, credentials, deceptive host suffixes and non-HTTPS input. Exercise
web-window lifetime, close-during-initialization, repeated open/close and error
state transitions. Preserve existing player/cache/parser tests.

### Gate 2: actual Windows runtime

Run the native player smoke and web host smoke on Windows x64. Check Runtime
present/missing behavior, a completed web navigation, resize/DPI/focus/keyboard
behavior, back/reload, and return to native playback. Use a real screenshot or
rendered result where useful; a linker success cannot substitute for this.
Measure local-only startup separately from first web navigation, and include
WebView2 child processes in active-web memory/CPU figures. ARM64 compile
success remains separate from ARM64 device execution.

### Gate 3: unauthenticated service access

Open the official routes and one public post without credentials. Record final
URL, visible result and any challenge/login/region restriction. An HTTP-only
probe can validate routing, but cannot validate JavaScript rendering or
playback. The dated routing results are in [features.md](features.md).

### Gate 4: account acceptance

Use a consenting test account in a real Windows session. Check login/logout,
session restart, FYP/Following, search, profile navigation, saved content,
notifications and messages, plus a controlled upload flow. Account-changing
tests (likes, follows, comments, messages and publication) require intentional
test content/recipients and a recorded result; merely opening their page is not
completion. Do not send someone a message or publish content just to make a
build green. See the specific acceptance cases in [features.md](features.md).

**Pending account acceptance is a release limitation.** It must stay visible
even if all automated gates pass. The useful delivered outcome is a tested
native host with a documented official-web path and fallback, not a fabricated
claim that every TikTok account function was exercised.

## Primary sources

Sources were checked on 2026-11-28. Product availability may change.

- [TikTok Display API overview][tt-display]
- [TikTok Login Kit overview][tt-login]
- [TikTok Content Posting API: Direct Post][tt-post]
- [TikTok: desktop web updates][tt-desktop]
- [TikTok: Studio desktop entry and tools][tt-studio]
- [Microsoft: WebView2 performance][ms-performance]
- [Microsoft: WebView2 process model][ms-process]
- [Microsoft: WebView2 user data folders][ms-udf]
- [Microsoft: Runtime distribution][ms-distribution]
- [Microsoft: suspension API][ms-suspend]

[tt-display]: https://developers.tiktok.com/docs/en/display-api-overview
[tt-login]: https://developers.tiktok.com/docs/en/login-kit-overview
[tt-post]: https://developers.tiktok.com/docs/en/content-posting-api-get-started
[tt-desktop]: https://newsroom.tiktok.com/new-features-bring-tiktok-magic-to-desktop?lang=en
[tt-studio]: https://newsroom.tiktok.com/helping-creators-bring-creativity-to-life-with-tiktok-studio?lang=en
[ms-performance]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/performance
[ms-process]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model
[ms-udf]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/user-data-folder
[ms-distribution]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution
[ms-suspend]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2_3
