# Sources and TikTok integration

RustTok 0.2 has two integration paths. The native player uses Windows Media
Foundation for files and available HTTPS media. The optional online feature
opens TikTok's official website in an on-demand WebView2 surface, with a
system-browser fallback. They do not share authentication or media transport.

The public-link importer remains a best-effort page reader. It does not itself
provide a personalized For You feed, a TikTok login session or account actions.
Those functions belong to the official website. See the
[scenario decision](scenarios.md) and [feature/acceptance matrix](features.md)
for the precise distinction between native implementation, web delegation and
tests still requiring a real account.

## Official website and account functions

The default Cargo build enables `online`. WebView2 is initialized only when the
user opens the TikTok surface, including an explicit `--online` launch. The
ordinary local-player launch does not create a browser environment. A build
with `--no-default-features` omits the WebView2 dependency and embedded host.

Native navigation provides official entry points for For You, Following,
Explore, LIVE, Messages, Studio/upload and login; search text is encoded as one
query parameter. Profiles, likes, comments, replies, favorites, reposts,
notifications and account settings use TikTok's own controls. The verified
entry URLs and their HTTP-only probe results are recorded in
[features.md](features.md#public-route-verification). No action endpoint is
derived from these page URLs, and no account-independent profile/favorites/
notifications path is invented.

The site presents its normal sign-in UI. RustTok does not ask for a TikTok
password in a native dialog, convert the web session into a Display API token,
or export browser cookies to WinHTTP/Media Foundation. WebView2 manages its own
persistent profile in `%LOCALAPPDATA%\RustTok\WebView2`, using Windows' local
app-data known folder. Browser data and permissions are separate from the
app's DPAPI-protected native settings;
see Microsoft's [user-data-folder documentation][ms-udf].

The external-browser fallback preserves the current HTTPS address when its
host is `tiktok.com` or a subdomain. If the panel is on another origin, such as
an external login provider, it starts the selected TikTok section in the
browser instead of replaying that provider URL. Browser login state is
independent: logging in there does not log the embedded surface in. If an
identity provider, site feature or account flow does not work in the embedded
view, the user can restart that workflow in the browser. Account, age, region
and desktop availability still apply. An opened page or a successful web-host
smoke is not a successful account-action test.

Web mode needs the [Microsoft WebView2 Evergreen Runtime][ms-runtime]. A missing
Runtime must leave the native player usable and show a recovery path. RustTok
does not bundle a fixed Chromium distribution or silently install a Runtime.
Evergreen is shared and updated by Microsoft, but still contributes runtime
processes, memory and disk use; see [performance.md](performance.md).

The native host permits ordinary HTTPS navigation, including identity-provider
redirects, and displays the current address. It rejects credentials in URLs,
control characters and executable/non-web schemes at its navigation and
external-launch boundaries. This web-navigation policy is different from the
native importer's stricter source-host/media checks below. The website's
subresources run under WebView2's normal web security model; RustTok does not
inject a bridge that turns page scripts into native account commands.

The host keeps one view: user-initiated requests for a new HTTPS window are
navigated in the current view; unsolicited new windows are blocked. Login
flows that depend on separate popup/opener behavior therefore need explicit
acceptance and may require the normal-browser fallback. Runtime permission
prompts, file selection and website dialogs keep their normal behavior; the
host does not automatically grant camera or microphone access.

Native shortcuts apply while native controls have focus. `F6` leaves the web
surface for the RustTok navigation; ordinary text entry and page shortcuts are
not intercepted. Returning to the local player closes the controller and keeps
the profile on disk. Minimizing only hides the web surface: it does not force
web-media pause or call the browser suspension API. Account logout remains an
explicit action in the official site.

The app's local bookmarks and playlists remain local. They are not TikTok
likes, favorites, collections or account watch history. Creating and editing
mobile effects, mobile-specific Duet/Stitch flows, or broadcasting LIVE is not
implemented by hosting the desktop website.

## Supported native-player inputs

- Local MP4, M4V, MOV, WMV, AVI, MKV and WebM files. Actual codec support depends
  on the Media Foundation codecs installed on the user's Windows machine.
- A direct public HTTPS video URL. The server must return a video content type
  or `application/octet-stream` / `binary/octet-stream`.
- A public TikTok video URL, including `vm.tiktok.com` and `vt.tiktok.com` share
  links. All page redirects must remain on the explicitly allowed TikTok hosts.
- A local or HTTPS JSON playlist using the version-1 schema shown below. Remote
  playlists cannot reference local files. Relative local paths are resolved
  against the playlist's directory.

```json
{
  "version": 1,
  "videos": [
    {
      "id": "my-video",
      "author": "Local collection",
      "caption": "A video I selected",
      "source": { "type": "local", "value": "videos/example.mp4" },
      "original_url": null,
      "duration": null
    }
  ]
}
```

For a remote source, replace `source` with
`{"type":"https","value":"https://your-server.example/video.mp4"}`.
Playlist IDs must be unique. Playlist documents are capped at 8 MiB and 10,000
items; individual captions at 32 KiB and author names at 1 KiB.

## How the public-page importer works

The importer requests the supplied public page with WinHTTP, then reads inert
JSON from `__UNIVERSAL_DATA_FOR_REHYDRATION__`, `SIGI_STATE`, or
`sigi-persisted-data`. It checks the returned video ID against the requested ID
and accepts only an HTTPS media address published by the page on a recognized
TikTok media domain. JavaScript is never evaluated. Signed URLs are not created
or modified.

Missing media data, nonzero TikTok status codes, unsupported post formats, HTTP
401/403, and CAPTCHA/login pages produce an explicit error. RustTok does not
solve CAPTCHAs, import browser cookies, access private posts, or bypass access
restrictions. A CDN may reject a URL even when its page metadata is public.
Signed URLs may expire; reimport the original page to resolve a new URL.

### What the official API provides

TikTok's [Display API overview](https://developers.tiktok.com/docs/en/display-api-overview)
and [getting-started guide](https://developers.tiktok.com/docs/en/display-api-get-started/)
describe profile information and the authorized creator's own video metadata.
The integration requires a registered app, product approval and user consent.
The documented video fields include share/embed links, rather than a general
native playback feed. It cannot supply RustTok with a personalized For You feed.
RustTok does not contain a client secret or a fabricated API endpoint.

The library includes `tiktok::display_api::list_videos` for callers that already
hold a user-authorized access token. It requests at most 20 metadata records from
the fixed official `https://open.tiktokapis.com/v2/video/list/` endpoint, validates
pagination and returned links, and exposes `DisplayPage` / `DisplayVideo` rather
than inventing playable URLs. Bearer tokens are sent only in an HTTP header;
authorized requests refuse every redirect. The adapter neither stores nor logs
tokens. The desktop UI does not yet offer OAuth login or token entry, and this
adapter has not been exercised with a real user's token. Its response parsing
and header-injection rejection are covered by deterministic tests.

The [official embed documentation](https://developers.tiktok.com/docs/en/embed-videos)
describes TikTok's browser-based player. In 0.2, the optional web surface can
display web content, but an embed link is still not a direct native media URL.
The importer does not reinterpret an HTML embed player as a video file.

## Read-only live probe, 2026-11-28 UTC

The sample public URL
`https://www.tiktok.com/@scout2015/video/6718335390845095173` was taken from
TikTok's official embed documentation.

1. A normal HTTPS request returned HTTP 200 and public page JSON with status
   code 0. The actual Rust parser accepted the captured page and read video ID
   `6718335390845095173`, author `scout2015`, and duration 10 seconds.
2. A repeat page request with RustTok's explicit user agent also returned public
   metadata with a published `playAddr`.
3. A range request to that published CDN URL returned HTTP 403 and an HTML error
   body, including when the page and media requests used matching user agents.
   Consequently, this probe verifies live page parsing, **not successful live
   TikTok playback**. The importer and cache report CDN denials instead of
   treating the HTML error page as a video.
4. The placeholder `@user_id` URL from the Display API documentation returned
   TikTok status code 10204 (item does not exist), consistent with the parser's
   unavailable-video path.
5. A bounded follow-up tried three additional media URLs already published in
   the page's H.264 bitrate list, using the matching user agent and public-page
   Referer. Two returned HTTP 403 HTML. The third redirected to TikTok's `/404`
   page. The page had no download address. No usable media fallback was
   verified.

No authenticated request, browser session, CAPTCHA bypass, signing service or
third-party download API was used. Captured pages, media responses and expiring
signed URLs were not added to this repository. The deterministic parser tests
use synthetic JSON with the documented public-page field structure.

## Native network and cache boundaries

WinHTTP handles TLS and the system proxy. Certificate validation is kept on.
Automatic cookies and authentication are disabled. Redirects are followed
manually and validated before each request, so HTTP downgrades and user-info
URLs are rejected. Explicit local/loopback/private IP addresses and local-domain
names are rejected for remote sources. DNS is resolved by Windows; this client
is not a server-side URL-fetching service or a DNS-rebinding firewall.

These WinHTTP boundaries apply to native imports and prefetch. They are not a
claim that the official website is cookie-free: web mode deliberately uses a
normal WebView2 session for login and website functionality. The native media
cache limit below also does not constrain WebView2's separate browser cache or
all of TikTok's network traffic.

Requests run on the app's worker, use a 64 KiB streaming buffer, bounded timeouts
and a two-minute transfer deadline. Cancellation is observed between native
calls; an already-blocked receive can take up to its five-second timeout to
return. No whole video is accumulated in RAM by the cache.

The default compressed-media budget is 512 MiB, with at most 128 MiB per cached
video. JSON sidecars are small and separate from that media budget. Downloads
reserve their maximum allowed space before starting, then publish a synced file
and source metadata only after completion. Partial files disappear after normal
errors or cancellation. Crash leftovers are counted against the budget and
removed after 24 hours. Protected playback files are never deliberately evicted.
If protection leaves insufficient space, prefetch is skipped with an error.

The cache uses a deterministic filename hash only as an identifier. The exact
source URL and file size are also checked before a cache hit, so a filename
collision does not return another video's bytes. Cached sources are considered
stale after 24 hours without use. The cache is designed for a single worker per
cache directory; the app must not run concurrent cache writers in that directory.

Published cache files retain a registered media suffix instead of a generic
`.media` suffix, because Media Foundation selects local byte-stream handlers by
extension or MIME type. A bounded header read recognizes common ISO BMFF, EBML,
AVI and ASF containers; otherwise a supported suffix from the original URL is
preserved. Unsupported opaque containers skip prefetch while direct playback
remains available. Sidecar suffixes are checked against a finite whitelist before
being joined to the cache path. See Microsoft's
[source resolver flags](https://learn.microsoft.com/en-us/windows/win32/medfound/source-resolver-flags).

Primary Windows API references:

- [WinHTTP option flags](https://learn.microsoft.com/en-us/windows/win32/winhttp/option-flags)
- [WinHTTP security considerations](https://learn.microsoft.com/en-us/windows/win32/winhttp/winhttp-security-considerations)
- [WinHttpSetTimeouts](https://learn.microsoft.com/en-us/windows/win32/api/winhttp/nf-winhttp-winhttpsettimeouts)

[ms-udf]: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/user-data-folder
[ms-runtime]: https://developer.microsoft.com/microsoft-edge/webview2/
