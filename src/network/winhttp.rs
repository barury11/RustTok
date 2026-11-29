//! Small RAII WinHTTP client. All methods are synchronous worker-thread calls.
//! Redirects are checked individually; system TLS verification stays enabled.

use crate::{
    network::check_cancelled,
    tiktok::{ImportError, is_tiktok_media_host, validate_media_url, validate_tiktok_url},
};
use std::{
    ffi::c_void,
    io::Write,
    ptr,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use url::Url;
use windows::{
    Win32::Networking::WinHttp::*,
    core::{PCWSTR, w},
};

const MAX_REDIRECTS: usize = 5;
const TRANSFER_DEADLINE: Duration = Duration::from_secs(120);

struct InternetHandle(*mut c_void);

impl InternetHandle {
    fn checked(raw: *mut c_void) -> Result<Self, ImportError> {
        if raw.is_null() {
            return Err(network_error(windows::core::Error::from_thread()));
        }
        Ok(Self(raw))
    }
}

impl Drop for InternetHandle {
    fn drop(&mut self) {
        // SAFETY: this owner closes exactly one successfully created WinHTTP handle.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

#[derive(Clone, Copy)]
pub enum RequestPolicy {
    TikTokPage,
    PublicHttps,
}

impl RequestPolicy {
    fn validate(self, url: &Url) -> Result<(), ImportError> {
        match self {
            Self::TikTokPage => {
                validate_tiktok_url(url.as_str())?;
            }
            Self::PublicHttps => {
                validate_media_url(url.as_str())?;
            }
        }
        Ok(())
    }
}

pub struct HttpClient {
    // WinHTTP owns a private, in-memory cookie jar for this session. The worker
    // keeps this owner alive across page and media requests; no browser cookies
    // are imported, persisted, or exposed to application code.
    session: InternetHandle,
}

struct Response {
    // Drop requests before their parent connection.
    request: InternetHandle,
    _connection: InternetHandle,
    canonical: Url,
    content_type: String,
    content_length: Option<u64>,
    encoded: bool,
}

struct AuthorizedPost<'a> {
    headers: &'a [u16],
    body: &'a [u8],
}

/// Decide independently for every redirect whether the native session may be
/// used. Once a redirect leaves the allowed context, it cannot regain cookies
/// or the TikTok referrer later in that same redirect chain.
struct RequestContext {
    enabled: bool,
    referrer: Option<Vec<u16>>,
}

impl RequestContext {
    fn new(
        policy: RequestPolicy,
        initial: &Url,
        referrer: Option<&Url>,
        authorized: bool,
    ) -> Result<Self, ImportError> {
        let referrer = referrer
            .map(|url| validate_tiktok_url(url.as_str()))
            .transpose()?;
        let enabled = !authorized
            && (matches!(policy, RequestPolicy::TikTokPage) || referrer.is_some())
            && allows_tiktok_context(policy, initial);
        Ok(Self {
            enabled,
            referrer: referrer.map(|url| wide(url.as_str())).or_else(|| {
                matches!(policy, RequestPolicy::TikTokPage).then(|| wide("https://www.tiktok.com/"))
            }),
        })
    }

    fn update_target(&mut self, policy: RequestPolicy, target: &Url) {
        self.enabled &= allows_tiktok_context(policy, target);
    }

    fn referrer(&self) -> PCWSTR {
        if self.enabled {
            self.referrer
                .as_ref()
                .map_or(PCWSTR::null(), |value| PCWSTR(value.as_ptr()))
        } else {
            PCWSTR::null()
        }
    }
}

fn allows_tiktok_context(policy: RequestPolicy, target: &Url) -> bool {
    // Cookies do not have port isolation. Require the normal HTTPS port even
    // though arbitrary direct media URLs can use other public HTTPS ports.
    if target.scheme() != "https" || target.port_or_known_default() != Some(443) {
        return false;
    }
    match policy {
        RequestPolicy::TikTokPage => validate_tiktok_url(target.as_str()).is_ok(),
        RequestPolicy::PublicHttps => target.host_str().is_some_and(is_tiktok_media_host),
    }
}

impl HttpClient {
    pub fn new() -> Result<Self, ImportError> {
        // SAFETY: strings are static NUL-terminated UTF-16; the returned handle
        // is immediately owned, and no async callback can outlive this owner.
        let session = InternetHandle::checked(unsafe {
            WinHttpOpen(
                w!("RustTok/0.3 (Windows native client)"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        })?;
        // A stalled request cannot occupy the application's worker indefinitely.
        // SAFETY: session is a live WinHTTP session; all timeout values are valid milliseconds.
        unsafe { WinHttpSetTimeouts(session.0, 5_000, 8_000, 8_000, 5_000) }
            .map_err(network_error)?;
        Ok(Self { session })
    }

    pub fn get_bytes(
        &self,
        url: &Url,
        policy: RequestPolicy,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<(Vec<u8>, Url), ImportError> {
        self.get_bytes_with_referrer(url, policy, None, limit, cancel)
    }

    pub fn get_bytes_with_referrer(
        &self,
        url: &Url,
        policy: RequestPolicy,
        referrer: Option<&Url>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<(Vec<u8>, Url), ImportError> {
        let started = Instant::now();
        let response = self.open(url, policy, referrer, cancel, started)?;
        let mut bytes = Vec::new();
        self.copy_response(&response, &mut bytes, limit as u64, cancel, started)?;
        Ok((bytes, response.canonical))
    }

    pub fn probe_media(&self, url: &Url, cancel: &AtomicBool) -> Result<(), ImportError> {
        self.probe_with_referrer(url, None, cancel)
    }

    pub fn probe_with_referrer(
        &self,
        url: &Url,
        referrer: Option<&Url>,
        cancel: &AtomicBool,
    ) -> Result<(), ImportError> {
        let response = self.open(
            url,
            RequestPolicy::PublicHttps,
            referrer,
            cancel,
            Instant::now(),
        )?;
        require_media_type(&response.content_type)
    }

    pub fn download<W: Write>(
        &self,
        url: &Url,
        destination: &mut W,
        limit: u64,
        cancel: &AtomicBool,
    ) -> Result<u64, ImportError> {
        self.download_with_referrer(url, None, destination, limit, cancel)
    }

    pub fn download_with_referrer<W: Write>(
        &self,
        url: &Url,
        referrer: Option<&Url>,
        destination: &mut W,
        limit: u64,
        cancel: &AtomicBool,
    ) -> Result<u64, ImportError> {
        let started = Instant::now();
        let response = self.open(url, RequestPolicy::PublicHttps, referrer, cancel, started)?;
        require_media_type(&response.content_type)?;
        self.copy_response(&response, destination, limit, cancel, started)
    }

    /// The bearer token is sent only to this fixed official API endpoint.
    /// Authorized requests never follow redirects, including same-host redirects.
    pub(crate) fn post_display_list(
        &self,
        token: &str,
        body: &[u8],
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ImportError> {
        crate::tiktok::display_api::validate_access_token(token)?;
        if body.len() > 16 * 1024 {
            return Err(ImportError::TooLarge);
        }
        let url = Url::parse("https://open.tiktokapis.com/v2/video/list/?fields=id,title,video_description,duration,share_url,cover_image_url,embed_link")
            .map_err(|_| ImportError::InvalidInput("Invalid built-in API URL.".into()))?;
        let headers: Vec<u16> =
            format!("Authorization: Bearer {token}\r\nContent-Type: application/json\r\n")
                .encode_utf16()
                .collect();
        let started = Instant::now();
        let response = self.open_request(
            &url,
            RequestPolicy::PublicHttps,
            None,
            cancel,
            started,
            Some(AuthorizedPost {
                headers: &headers,
                body,
            }),
        )?;
        let mut bytes = Vec::new();
        self.copy_response(&response, &mut bytes, 2 * 1024 * 1024, cancel, started)?;
        Ok(bytes)
    }

    fn open(
        &self,
        initial: &Url,
        policy: RequestPolicy,
        referrer: Option<&Url>,
        cancel: &AtomicBool,
        started: Instant,
    ) -> Result<Response, ImportError> {
        self.open_request(initial, policy, referrer, cancel, started, None)
    }

    fn open_request(
        &self,
        initial: &Url,
        policy: RequestPolicy,
        referrer: Option<&Url>,
        cancel: &AtomicBool,
        started: Instant,
        post: Option<AuthorizedPost<'_>>,
    ) -> Result<Response, ImportError> {
        let mut context = RequestContext::new(policy, initial, referrer, post.is_some())?;
        let mut current = initial.clone();
        for _ in 0..=MAX_REDIRECTS {
            check_deadline(cancel, started)?;
            policy.validate(&current)?;
            context.update_target(policy, &current);
            let host = wide(
                current
                    .host_str()
                    .ok_or_else(|| ImportError::InvalidInput("The URL has no hostname.".into()))?,
            );
            let path = wide(&current[url::Position::BeforePath..url::Position::AfterQuery]);
            // SAFETY: all borrowed strings stay live through synchronous calls;
            // connection and request each acquire their own RAII owner.
            let connection = InternetHandle::checked(unsafe {
                WinHttpConnect(
                    self.session.0,
                    PCWSTR(host.as_ptr()),
                    current.port_or_known_default().unwrap_or(443),
                    0,
                )
            })?;
            // SAFETY: the owned connection is live; path and optional referrer
            // are NUL-terminated and live throughout this synchronous call.
            let request = InternetHandle::checked(unsafe {
                WinHttpOpenRequest(
                    connection.0,
                    if post.is_some() {
                        w!("POST")
                    } else {
                        w!("GET")
                    },
                    PCWSTR(path.as_ptr()),
                    PCWSTR::null(),
                    context.referrer(),
                    ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            })?;
            set_u32_option(
                &request,
                WINHTTP_OPTION_REDIRECT_POLICY,
                WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
            )?;
            set_u32_option(
                &request,
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_AUTHENTICATION
                    | if context.enabled {
                        0
                    } else {
                        WINHTTP_DISABLE_COOKIES
                    },
            )?;
            set_u32_option(
                &request,
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
            )?;
            // WinHTTP decodes gzip/deflate into the bounded output buffer.
            set_u32_option(
                &request,
                WINHTTP_OPTION_DECOMPRESSION,
                WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
            )?;
            let headers = post.as_ref().map(|post| post.headers);
            let body = post.as_ref().map(|post| post.body);
            let length = body.map_or(0, |body| body.len() as u32);
            // SAFETY: request is live and synchronous. Optional header/body
            // storage remains alive throughout SendRequest and ReceiveResponse;
            // body length is bounded to 16 KiB by post_display_list.
            unsafe {
                WinHttpSendRequest(
                    request.0,
                    headers,
                    body.map(|bytes| bytes.as_ptr().cast()),
                    length,
                    length,
                    0,
                )
                .map_err(network_error)?;
                WinHttpReceiveResponse(request.0, ptr::null_mut()).map_err(network_error)?;
            }
            check_deadline(cancel, started)?;
            let status = status_code(&request)?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if post.is_some() {
                    return Err(ImportError::Network(
                        "The official API returned a redirect; the authorized request was stopped."
                            .into(),
                    ));
                }
                let location = header(&request, WINHTTP_QUERY_LOCATION).ok_or_else(|| {
                    ImportError::Network(
                        "The server sent a redirect without a usable Location header.".into(),
                    )
                })?;
                current = current.join(&location).map_err(|_| {
                    ImportError::Network("The server returned an invalid redirect.".into())
                })?;
                continue;
            }
            if status != 200 {
                return Err(ImportError::Unavailable(match status {
                    401 | 403 => {
                        "The server requires authorization or blocked this native request.".into()
                    }
                    404 | 410 => "This video is no longer available at that URL.".into(),
                    429 => "The server is rate limiting requests. Try again later.".into(),
                    _ => format!("The server returned HTTP {status}."),
                }));
            }
            let content_type = header(&request, WINHTTP_QUERY_CONTENT_TYPE).unwrap_or_default();
            let content_length = header(&request, WINHTTP_QUERY_CONTENT_LENGTH)
                .and_then(|value| value.trim().parse::<u64>().ok());
            let encoded = header(&request, WINHTTP_QUERY_CONTENT_ENCODING)
                .is_some_and(|value| !value.is_empty() && value != "identity");
            return Ok(Response {
                request,
                _connection: connection,
                canonical: current,
                content_type,
                content_length,
                encoded,
            });
        }
        Err(ImportError::Network(
            "The server sent too many redirects.".into(),
        ))
    }

    fn copy_response<W: Write>(
        &self,
        response: &Response,
        destination: &mut W,
        limit: u64,
        cancel: &AtomicBool,
        started: Instant,
    ) -> Result<u64, ImportError> {
        if response.content_length.is_some_and(|length| length > limit) {
            return Err(ImportError::TooLarge);
        }
        let mut buffer = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            check_deadline(cancel, started)?;
            let mut count = 0;
            // SAFETY: buffer is writable for exactly its declared length and
            // count points to a live u32. WinHTTP is in synchronous mode.
            unsafe {
                WinHttpReadData(
                    response.request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut count,
                )
            }
            .map_err(network_error)?;
            if count == 0 {
                break;
            }
            total = total
                .checked_add(u64::from(count))
                .ok_or(ImportError::TooLarge)?;
            if total > limit {
                return Err(ImportError::TooLarge);
            }
            destination.write_all(&buffer[..count as usize])?;
        }
        check_deadline(cancel, started)?;
        if !response.encoded
            && response
                .content_length
                .is_some_and(|length| length != total)
        {
            return Err(ImportError::Network(
                "The server closed the connection before the complete response arrived.".into(),
            ));
        }
        Ok(total)
    }
}

fn require_media_type(content_type: &str) -> Result<(), ImportError> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.starts_with("video/")
        || matches!(
            mime.as_str(),
            "application/octet-stream" | "binary/octet-stream"
        )
    {
        return Ok(());
    }
    Err(ImportError::Unavailable("This URL did not return a direct video file. Use a TikTok video link, a direct HTTPS video, or a local playlist.".into()))
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn network_error(error: windows::core::Error) -> ImportError {
    // Native error messages do not include URL query strings or credentials.
    ImportError::Network(format!("Windows network request failed: {error}"))
}

fn set_u32_option(handle: &InternetHandle, option: u32, value: u32) -> Result<(), ImportError> {
    // SAFETY: every caller selects a documented DWORD option; its four-byte
    // native-endian value lives through WinHttpSetOption's synchronous copy.
    unsafe {
        WinHttpSetOption(
            Some(handle.0.cast_const()),
            option,
            Some(&value.to_ne_bytes()),
        )
    }
    .map_err(network_error)
}

fn status_code(request: &InternetHandle) -> Result<u32, ImportError> {
    let mut status = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: the numeric query writes at most size bytes to the live u32;
    // WinHTTP permits null header-name and index pointers for this query.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            ptr::null_mut(),
        )
    }
    .map_err(network_error)?;
    Ok(status)
}

fn header(request: &InternetHandle, field: u32) -> Option<String> {
    let mut buffer = [0u16; 16 * 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: buffer is writable for bytes bytes and lives through the call.
    // An oversized/missing header fails without reading uninitialized storage.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            field,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr().cast()),
            &mut bytes,
            ptr::null_mut(),
        )
    }
    .ok()?;
    let length = buffer
        .iter()
        .position(|&ch| ch == 0)
        .unwrap_or((bytes as usize / 2).min(buffer.len()));
    String::from_utf16(&buffer[..length]).ok()
}

fn check_deadline(cancel: &AtomicBool, started: Instant) -> Result<(), ImportError> {
    check_cancelled(cancel)?;
    if started.elapsed() > TRANSFER_DEADLINE {
        return Err(ImportError::Network(
            "The transfer exceeded its two-minute time limit.".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).expect("valid test URL")
    }

    #[test]
    fn native_page_and_media_share_only_explicit_site_context() {
        let page = url("https://www.tiktok.com/@creator/video/12345");
        let media = url("https://v16-webapp-prime.tiktok.com/video.mp4");
        let page_context =
            RequestContext::new(RequestPolicy::TikTokPage, &page, None, false).expect("valid page");
        assert!(page_context.enabled);
        assert!(!page_context.referrer().is_null());

        let media_context =
            RequestContext::new(RequestPolicy::PublicHttps, &media, Some(&page), false)
                .expect("valid media context");
        assert!(media_context.enabled);
        assert!(!media_context.referrer().is_null());

        let pasted_media = RequestContext::new(RequestPolicy::PublicHttps, &media, None, false)
            .expect("valid direct media");
        assert!(!pasted_media.enabled);
        assert!(pasted_media.referrer().is_null());
    }

    #[test]
    fn foreign_redirect_irreversibly_drops_site_context() {
        let page = url("https://www.tiktok.com/@creator/video/12345");
        let media = url("https://v16-webapp-prime.tiktok.com/video.mp4");
        let alternate = url("https://v19-webapp-prime.tiktok.com/video.mp4");
        let foreign = url("https://example.com/video.mp4");
        let mut context =
            RequestContext::new(RequestPolicy::PublicHttps, &media, Some(&page), false)
                .expect("valid media context");
        context.update_target(RequestPolicy::PublicHttps, &alternate);
        assert!(context.enabled);
        assert!(!context.referrer().is_null());

        context.update_target(RequestPolicy::PublicHttps, &foreign);
        assert!(!context.enabled);
        assert!(context.referrer().is_null());
        context.update_target(RequestPolicy::PublicHttps, &media);
        assert!(!context.enabled);
        assert!(context.referrer().is_null());
    }

    #[test]
    fn untrusted_initial_origin_cannot_gain_site_context() {
        let page = url("https://www.tiktok.com/@creator/video/12345");
        let media = url("https://v16-webapp-prime.tiktok.com/video.mp4");
        for initial in [
            "https://example.com/video.mp4",
            "https://tiktok.com.example.com/video.mp4",
            "https://eviltiktokcdn.com/video.mp4",
            "https://v16-webapp-prime.tiktok.com:8443/video.mp4",
        ] {
            let mut context = RequestContext::new(
                RequestPolicy::PublicHttps,
                &url(initial),
                Some(&page),
                false,
            )
            .expect("valid public URL");
            assert!(!context.enabled);
            assert!(context.referrer().is_null());
            context.update_target(RequestPolicy::PublicHttps, &media);
            assert!(!context.enabled);
        }
    }

    #[test]
    fn authorized_requests_never_use_cookie_or_referrer_context() {
        let page = url("https://www.tiktok.com/@creator/video/12345");
        for target in [
            "https://open.tiktokapis.com/v2/video/list/",
            "https://v16-webapp-prime.tiktok.com/video.mp4",
        ] {
            let context =
                RequestContext::new(RequestPolicy::PublicHttps, &url(target), Some(&page), true)
                    .expect("valid authorized context");
            assert!(!context.enabled);
            assert!(context.referrer().is_null());
        }
    }

    #[test]
    fn referrer_must_be_a_valid_https_tiktok_page() {
        let media = url("https://v16-webapp-prime.tiktok.com/video.mp4");
        for referrer in [
            "http://www.tiktok.com/",
            "https://www.tiktok.com:8443/",
            "https://www.tiktok.com.example.com/",
            "https://user:password@www.tiktok.com/",
            "https://example.com/",
        ] {
            assert!(
                RequestContext::new(
                    RequestPolicy::PublicHttps,
                    &media,
                    Some(&url(referrer)),
                    false
                )
                .is_err()
            );
        }
    }
}
