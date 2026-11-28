# TikTok feature coverage and acceptance

Assessment date: **2026-11-29 (Europe/Warsaw)**, in the session dated
**2026-11-28 UTC**. Architecture and fallback decisions:
[scenarios.md](scenarios.md). Build/runtime evidence:
[validation.md](validation.md).

The native Rust player and an official TikTok web surface are different
capabilities. The native player can control local/available media and its own
bookmarks. TikTok account actions belong to the official website session.
Opening a feature's page does **not** establish that the account action works.

Recorded implementation check: [Windows CI run 46201630899](https://github.com/barury11/RustTok/actions/runs/46201630899)
passed the native host, WebView2 lifecycle, embedded accessibility and browser
dispatch checks. The public `/foryou` probe observed a playing video at 8.109542 s
with `readyState = 4`, then TikTok's own login overlay. This establishes public
web playback in that environment; every authenticated acceptance item below
remains pending. See [the machine-readable evidence](verification-0.2.json).

## Feature matrix

**Native** means RustTok implements the function. **Web delegation** means the
official desktop website provides the UI and service behavior, subject to its
availability. **Account check pending** means no successful authenticated
end-to-end test has been recorded for this change. **Outside parity** means the
feature needs the official mobile app or another official tool if desktop web
does not offer it; RustTok does not synthesize it.

| Function | Intended implementation | Entry and acceptance boundary |
|---|---|---|
| For You / personalized feed | Web delegation | `/foryou`; public route observed. Personalized ranking, continued playback and session behavior need an account check. |
| Following feed | Web delegation | `/following`; route observed. Correct followed creators and pagination need an account check. |
| Friends feed | Web delegation where offered | Use TikTok's own navigation if present. No unverified `/friends` shortcut or promise of desktop availability. |
| Explore and search | Web delegation | `/explore` and `/search?q=...`; route observed. Encode input; verify video/user/hashtag/sound result types actually offered by the site. |
| Public and own profiles | Web delegation | Open an actual profile link from the site, or use its Profile control for the signed-in account. Account-specific tabs/privacy need an account check. |
| Follow / unfollow | Web delegation | Official profile controls; account check pending. RustTok has no private follow API. |
| Likes / unlike | Web delegation | Official post control; account check pending. A local bookmark is not a TikTok like. |
| Comments and replies | Web delegation | Official post panel; reading, posting, replies and deletion of one's own test comment require separate checks. |
| Favorites and collections | Web delegation | Official save and profile/collection UI; account check pending. RustTok's local bookmarks are a separate list. TikTok has announced desktop collections. [Desktop update][tt-desktop] |
| Repost | Web delegation if offered | Official post menu; account/desktop availability and undo need checking. No native repost endpoint is implemented. |
| Share / copy post link | Web delegation; native browser fallback for the open web page | Use the site's share menu and the actual canonical post link. Sharing to a person/platform remains an explicit user action. There is no separate native copy/share implementation for account content. |
| Notifications / activity inbox | Web delegation | TikTok's own navigation; no fabricated `/notifications` URL. In-page activity is separate from Windows push notifications, which are not claimed. |
| Direct messages | Web delegation | `/messages` redirects logged-out visitors to official login. Reading/sending, chat requests, groups and attachments require account/recipient eligibility and an end-to-end check. |
| Upload and publish | Web delegation through TikTok Studio | `/tiktokstudio/upload`; upload entry verified. File selection, processing, privacy selection, drafts and publishing each need an account check. No unattended publish API is added. |
| LIVE viewing and interaction | Web delegation | `/live`; desktop LIVE is documented. Playback, chat and account-limited controls need runtime/account checks. RustTok does not supply its own LIVE streaming encoder. |
| Login / logout / account switching | Web delegation | `/login` or official site controls. Session persistence, 2FA/challenges and each provider require real checks, including popup-dependent flows; use browser fallback for incompatible providers. |
| Profile/account/privacy/content settings | Web delegation for desktop controls | Official account menu. Check actual available settings; the shell does not recreate or silently alter them. |
| Report / block / mute / content preferences | Web delegation for offered controls | Use official post/profile/settings UI. No automated report or account mutation is performed by the host. |
| Video playback controls | Native for local/accessible media; web for site playback | Native play/pause/seek/volume/loop remain independent. Web playback uses the site's controls/codecs. Photo posts, captions and newer post formats should remain in the web surface when the native importer does not support them. |
| Watch history, saved searches and other account libraries | Web delegation if offered | Use current site navigation; do not equate a local playlist/history with TikTok's account history. |
| Camera effects, AR, mobile editing, Duet/Stitch creation and other mobile-specific tools | Outside parity when absent on desktop | Open the official mobile app or applicable official tool. Viewing a finished post is different from providing the creation workflow. |
| LIVE broadcasting, monetization, gifts/coins and Shop | Outside the initial native implementation; official UI/tool where available | These depend on the service's eligibility, region and capabilities. Access to a page does not implement broadcast production, payment or commerce flows. |

The matrix is a coverage contract, not a collection of success badges. TikTok's
desktop announcement supports For You, Explore, LIVE and collections. Its
earlier web announcement documents upload and basic engagement; current
availability must still be observed in the actual session. The Studio
announcement establishes a desktop creator-tools entry. These sources do not
guarantee every mobile feature in every embedded browser.
[Desktop update][tt-desktop] · [Web experience][tt-web] · [Studio][tt-studio]

## Implemented host boundaries

The default build creates one WebView2 controller only after an online request.
The profile is `%LOCALAPPDATA%\RustTok\WebView2`; returning to the local player
closes the controller but retains that profile. A build with
`--no-default-features` omits the embedded host and keeps the browser fallback.
The native navigation and error handling do not themselves authenticate an
account or implement its social actions.

`F6` returns focus from the website to native navigation. RustTok shortcuts
such as `Ctrl+T`, `Ctrl+L`, `Ctrl+F` and `Ctrl+O` apply to native controls;
ordinary typing and page shortcuts remain with the website. User-initiated
HTTPS popups navigate within the single view; unsolicited windows are blocked.
Provider flows needing a separate popup must be tested or continued in the
normal browser.

The browser fallback keeps the current TikTok URL. From a non-TikTok origin,
including an external login provider, it starts the selected TikTok section
instead. It does not transfer session state. Minimization only hides the
embedded view; it does not promise audio pause or Runtime suspension.

## Public route verification

The following were normal, unauthenticated HTTPS GETs on 2026-11-28 using
`User-Agent: RustTok/0.1`, with ordinary redirects and no credentials, cookie
import, signature service or challenge bypass. This table records **HTTP and
page routing**, not rendered-browser or authenticated acceptance.

| Entry URL | Observed result |
|---|---|
| `https://www.tiktok.com/` | HTTP 200; page data contained `webapp.foryou`. |
| `https://www.tiktok.com/foryou` | HTTP 200 at the requested URL; page data contained `webapp.foryou`. |
| `https://www.tiktok.com/following` | HTTP 200 at the requested URL, TikTok page shell. |
| `https://www.tiktok.com/explore` | HTTP 200 at the requested URL; page data contained `webapp.explore`. |
| `https://www.tiktok.com/search?q=rust` | HTTP 200 at the requested URL, TikTok page shell. Search results were not rendered in this probe. |
| `https://www.tiktok.com/messages` | Redirected to `https://www.tiktok.com/login?lang=en&redirect_url=https%3A%2F%2Fwww.tiktok.com%2Fmessages`; final HTTP 200, title `Log in \| TikTok`. |
| `https://www.tiktok.com/live` | HTTP 200 at the requested URL. No LIVE playback was exercised by this HTTP probe. |
| `https://www.tiktok.com/tiktokstudio/upload` | HTTP 200 at the requested URL, title `TikTok Studio`. No file was selected or uploaded. |
| `https://www.tiktok.com/login` | HTTP 200 at the requested URL, title `Log in \| TikTok`. No credentials were entered. |

These are website entry points, **not a versioned API contract**. A JavaScript
application can return HTTP 200 for an unavailable or account-gated screen.
Keep a working home-page/browser fallback and verify the visible destination
after route changes. Do not derive an action endpoint from these page URLs.

The Studio upload route has additional first-party confirmation: TikTok's
Seller Academy links to
[`https://www.tiktok.com/tiktokstudio/upload?from=creator_center`][tt-upload].
The tracking query is not required as part of RustTok's entry URL. For own
profile, favorites, settings and notifications, use the official site's
navigation rather than inventing account-independent URLs. Profile/post URLs
should come from actual displayed links or user input and undergo normal URL
validation.

## Required account acceptance cases

All cases below are **pending** until explicitly recorded with a tested Windows
build, Runtime/browser version, date and result. Do not infer completion from
compilation, a route probe, an unlogged-in screenshot or a successful local
video test. A consenting test account and a visible real session are required.

| Case | Pass condition |
|---|---|
| Sign-in and session restart | User completes a supported sign-in flow; correct profile appears; closing/reopening behaves as documented; logout clears access to account-only pages. Test 2FA or provider-specific login only when available. |
| Feed and discovery | FYP plays successive posts; Following shows expected creators; search accepts Unicode and special characters without changing the target URL host or query structure. |
| Profile and follow | Navigate from a post to its actual profile; intentionally follow/unfollow a controlled test account; reload and verify the state. |
| Likes and saves | Like/unlike and save/unsave selected test content; verify account state after reload. Confirm local bookmarks are not mislabeled as remote favorites. |
| Comments and replies | Read a thread; on suitable test content, intentionally submit a comment/reply and verify it; verify deletion of that test comment when authorized. |
| Repost and sharing | Check whether Repost is offered; intentionally test and undo only on suitable content. Copy a link and verify its target; do not send to contacts as a side effect of testing. |
| Inbox and DMs | Confirm notifications and existing permitted chats load. Sending is tested only with an intended test recipient and explicit content, never with arbitrary contacts. Account restrictions should remain visible. |
| Upload | Select a user-approved test file; verify processing and available privacy controls. Publication is a separate intentional action; reaching the upload page does not pass this case. |
| LIVE | Open an available stream, verify playback and controls. Chat/gifts/broadcast are separate checks, not implied by video playback. |
| Settings and safety controls | Open offered account/privacy controls and verify navigation. Do not modify settings, block people or submit reports merely to test navigation. |
| Browser fallback | The current TikTok URL opens in the normal browser. From an external provider, the selected TikTok section opens without replaying that provider's session URL. The user understands its session is separate. Returning to native playback remains possible. |
| Lifecycle and resource use | Close web mode during load and after playback; reopen; verify that return to local mode closes web playback and does not accumulate controls/processes. Test minimize/restore separately: hiding is not a pause guarantee. Measure the web process group separately from the native-only mode. |

Account restrictions or unavailable controls are results to document, not
reasons to silently replay requests or change the account. If a function works
only in the system browser, record **browser fallback** rather than **embedded
pass**. If it requires the mobile app, record **outside desktop availability**.

## Primary sources

- [TikTok: desktop web updates][tt-desktop]
- [TikTok: expanding the web experience][tt-web]
- [TikTok: Studio desktop access and tools][tt-studio]
- [TikTok Seller Academy: published Studio upload link][tt-upload]
- [TikTok support: comment insights with explicit browser instructions][tt-insights]
- [TikTok Display API overview][tt-display]
- [TikTok Content Posting API: Direct Post requirements][tt-post]

[tt-desktop]: https://newsroom.tiktok.com/new-features-bring-tiktok-magic-to-desktop?lang=en
[tt-web]: https://newsroom.tiktok.com/tiktok-tutorial-series-expanding-tiktoks-web-experience?lang=en-GB
[tt-studio]: https://newsroom.tiktok.com/helping-creators-bring-creativity-to-life-with-tiktok-studio?lang=en
[tt-upload]: https://seller-my.tiktok.com/university/course?content_id=3790596133701392&lang=en&learning_id=1519354362201873
[tt-insights]: https://support.tiktok.com/en/using-tiktok/growing-your-audience/comment-insights-on-tiktok
[tt-display]: https://developers.tiktok.com/docs/en/display-api-overview
[tt-post]: https://developers.tiktok.com/docs/en/content-posting-api-get-started
