# Sources and TikTok integration

RustTok plays files and HTTPS video sources through Windows Media Foundation.
Its TikTok link importer is an optional, best-effort public-page reader. It does
not provide a personalized For You feed or an authenticated TikTok session.

## Supported inputs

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
describes TikTok's browser-based player. RustTok deliberately has no embedded
browser runtime, so embed links are not treated as direct media URLs.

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

No authenticated request, browser session, CAPTCHA bypass, signing service or
third-party download API was used. Captured pages, media responses and expiring
signed URLs were not added to this repository. The deterministic parser tests
use synthetic JSON with the documented public-page field structure.

## Network and cache boundaries

WinHTTP handles TLS and the system proxy. Certificate validation is kept on.
Automatic cookies and authentication are disabled. Redirects are followed
manually and validated before each request, so HTTP downgrades and user-info
URLs are rejected. Explicit local/loopback/private IP addresses and local-domain
names are rejected for remote sources. DNS is resolved by Windows; this client
is not a server-side URL-fetching service or a DNS-rebinding firewall.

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
