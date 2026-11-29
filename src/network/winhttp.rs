//! Small RAII WinHTTP client. All methods are synchronous worker-thread calls.
//! Redirects are checked individually; system TLS verification stays enabled.

use crate::{
    network::{check_cancelled, cookies::CookieSession},
    tiktok::{ImportError, is_tiktok_media_host, validate_media_url, validate_tiktok_url},
};
use std::{
    ffi::c_void,
    io::Write,
    ptr,
    sync::atomic::AtomicBool,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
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
    TikTokAccount,
    /// Published subtitle URLs stay inside the media CDN allowlist, including
    /// every redirect. Arbitrary public HTTPS origins are not accepted here.
    TikTokCaptionCdn,
    PublicHttps,
}

impl RequestPolicy {
    fn validate(self, url: &Url) -> Result<(), ImportError> {
        match self {
            Self::TikTokPage => {
                validate_tiktok_url(url.as_str())?;
            }
            Self::TikTokAccount => validate_account_target(url)?,
            Self::TikTokCaptionCdn => {
                crate::tiktok::captions::validate_caption_url(url.as_str())?;
            }
            Self::PublicHttps => {
                validate_media_url(url.as_str())?;
            }
        }
        Ok(())
    }
}

pub struct HttpClient {
    session: InternetHandle,
    // Only responses received by RustTok populate this shared native jar.
    // Separate bounded media/control workers can retain the same session.
    cookies: CookieSession,
}

struct Response {
    // Drop requests before their parent connection.
    request: InternetHandle,
    _connection: InternetHandle,
    canonical: Url,
    content_type: String,
    content_length: Option<u64>,
    encoded: bool,
    status: u32,
    location: Option<String>,
    retry_after: Option<String>,
}

struct RequestExtra<'a> {
    headers: &'a [u16],
    body: &'a [u8],
    post: bool,
    use_session: bool,
    accept_status: bool,
}

pub struct AccountReply {
    pub bytes: Vec<u8>,
    pub status: u16,
    pub location: Option<Url>,
    pub retry_after: Option<String>,
    pub retry_after_seconds: Option<u64>,
}

impl std::fmt::Debug for AccountReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountReply")
            .field("status", &self.status)
            .field("body", &"[redacted]")
            .finish()
    }
}

fn validate_account_target(url: &Url) -> Result<(), ImportError> {
    validate_media_url(url.as_str())?;
    if url.port_or_known_default() != Some(443)
        || !matches!(
            url.host_str(),
            Some(
                "www.tiktok.com"
                    | "web-sg.tiktok.com"
                    | "login-us.www.tiktok.com"
                    | "login-eu.www.tiktok.com"
            )
        )
        || !url.path().starts_with("/passport/")
    {
        return Err(ImportError::InvalidInput(
            "Niedozwolony adres usługi konta TikTok.".into(),
        ));
    }
    Ok(())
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
            && (matches!(
                policy,
                RequestPolicy::TikTokPage | RequestPolicy::TikTokAccount
            ) || referrer.is_some())
            && allows_tiktok_context(policy, initial);
        Ok(Self {
            enabled,
            referrer: referrer.map(|url| wide(url.as_str())).or_else(|| {
                matches!(
                    policy,
                    RequestPolicy::TikTokPage | RequestPolicy::TikTokAccount
                )
                .then(|| wide("https://www.tiktok.com/"))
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
        RequestPolicy::TikTokAccount => validate_account_target(target).is_ok(),
        RequestPolicy::TikTokCaptionCdn => {
            crate::tiktok::captions::validate_caption_url(target.as_str()).is_ok()
        }
        RequestPolicy::PublicHttps => target.host_str().is_some_and(is_tiktok_media_host),
    }
}

impl HttpClient {
    pub fn new() -> Result<Self, ImportError> {
        Self::with_session(CookieSession::default())
    }

    pub fn with_session(cookies: CookieSession) -> Result<Self, ImportError> {
        // SAFETY: strings are static NUL-terminated UTF-16; the returned handle
        // is immediately owned, and no async callback can outlive this owner.
        let session = InternetHandle::checked(unsafe {
            WinHttpOpen(
                w!("RustTok/0.4 (Windows native client)"),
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
        Ok(Self { session, cookies })
    }

    pub fn cookie_session(&self) -> CookieSession {
        self.cookies.clone()
    }

    /// Auth requests are tied to the current native session and never follow a
    /// redirect implicitly. The auth state machine validates a reported handoff.
    pub fn auth_request(
        &self,
        specification: &crate::tiktok::auth::AuthRequest,
        cancel: &AtomicBool,
    ) -> Result<AccountReply, ImportError> {
        use crate::tiktok::auth::{AuthMethod, AuthPurpose, CsrfRequirement};
        let url = specification.url.expose();
        if specification.purpose == AuthPurpose::Bootstrap {
            let (bytes, _) = self.get_bytes(
                url,
                RequestPolicy::TikTokPage,
                crate::tiktok::MAX_DOCUMENT_BYTES,
                cancel,
            )?;
            return Ok(AccountReply {
                bytes,
                status: 200,
                location: None,
                retry_after: None,
                retry_after_seconds: None,
            });
        }
        validate_account_target(url)?;
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(
                specification
                    .form
                    .iter()
                    .map(|(key, value)| (*key, value.expose())),
            )
            .finish();
        let post_body = (specification.method == AuthMethod::Post).then_some(body.as_bytes());
        if body.len() > 16 * 1024 {
            return Err(ImportError::TooLarge);
        }
        let mut headers = String::new();
        for (name, value) in &specification.fixed_headers {
            if !matches!(
                *name,
                "Origin"
                    | "Referer"
                    | "Accept"
                    | "Content-Type"
                    | "x-tt-passport-force-refresh-cookie"
            ) || value.bytes().any(|byte| !(32..127).contains(&byte))
            {
                return Err(ImportError::InvalidInput(
                    "Nieprawidłowy nagłówek autoryzacji.".into(),
                ));
            }
            // Referer is passed via WinHttpOpenRequest below, once only.
            if *name != "Referer" {
                headers.push_str(&format!("{name}: {value}\r\n"));
            }
        }
        if let Some(ticket) = &specification.migration_ticket {
            if ticket.expose().len() > 8192 || ticket.expose().bytes().any(|b| b <= 32 || b >= 127)
            {
                return Err(ImportError::Unavailable(
                    "Nieprawidłowy kontekst przeniesienia sesji.".into(),
                ));
            }
            headers.push_str("x-tt-passport-ttwid-ticket: ");
            headers.push_str(ticket.expose());
            headers.push_str("\r\n");
        }
        if specification.csrf == CsrfRequirement::OwnSessionCookie {
            // These are the passport SDK's published cookie names and order.
            // The frontend override, when actually present in this client's
            // bootstrap response, takes precedence. No cookie is guessed to
            // be equivalent to appContext.csrfToken.
            let mut csrf = specification
                .csrf_override
                .as_ref()
                .map(|value| value.expose().to_owned());
            if csrf.is_none() {
                for name in ["passport_csrf_token", "passport_csrf_token_default"] {
                    if let Some(value) = self.cookies.value(url, name)? {
                        csrf = Some(value);
                        break;
                    }
                }
            }
            if let Some(csrf) = csrf {
                if csrf.is_empty() || csrf.len() > 4096 || csrf.bytes().any(|b| b <= 32 || b >= 127)
                {
                    return Err(ImportError::Unavailable(
                        "Nieprawidłowy token CSRF serwera.".into(),
                    ));
                }
                headers.push_str("x-tt-passport-csrf-token: ");
                headers.push_str(&csrf);
                headers.push_str("\r\n");
            }
        }
        let headers: Vec<u16> = headers.encode_utf16().collect();
        let referrer = Url::parse("https://www.tiktok.com/login/qrcode").expect("static URL");
        let started = Instant::now();
        let response = self.open_request(
            url,
            RequestPolicy::TikTokAccount,
            Some(&referrer),
            cancel,
            started,
            Some(RequestExtra {
                headers: &headers,
                body: post_body.unwrap_or(&[]),
                post: post_body.is_some(),
                use_session: true,
                accept_status: true,
            }),
        )?;
        let mut bytes = Vec::new();
        // HTTP denial/rate-limit/redirect status is authoritative. Do not let
        // a huge or truncated error body hide 429 as a generic transport error
        // that the account worker might otherwise consider retryable.
        if response.status == 200 {
            self.copy_response(&response, &mut bytes, 256 * 1024, cancel, started)?;
        }
        let location = response
            .location
            .as_deref()
            .map(|value| response.canonical.join(value))
            .transpose()
            .map_err(|_| ImportError::Unavailable("Nieprawidłowe przekierowanie konta.".into()))?;
        let retry_after_seconds = response
            .retry_after
            .as_deref()
            .and_then(|value| value.trim().parse().ok());
        Ok(AccountReply {
            bytes,
            status: response.status as u16,
            location,
            retry_after: response.retry_after,
            retry_after_seconds,
        })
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

    /// Downloads a published photo soundtrack through RustTok's own scoped
    /// session. The complete, bounded file is later opened by Media Foundation;
    /// the media engine never receives a signed CDN URL or account cookies.
    pub fn download_audio<W: Write>(
        &self,
        url: &Url,
        referrer: Option<&Url>,
        limit: u64,
        cancel: &AtomicBool,
        destination: &mut W,
    ) -> Result<u64, ImportError> {
        let referrer = referrer.ok_or_else(|| {
            ImportError::InvalidInput("Brak adresu posta dla ścieżki dźwiękowej.".into())
        })?;
        validate_tiktok_url(referrer.as_str())?;
        validate_audio_target(url)?;
        let started = Instant::now();
        let response = self.open(
            url,
            RequestPolicy::PublicHttps,
            Some(referrer),
            cancel,
            started,
        )?;
        validate_audio_target(&response.canonical)?;
        require_audio_type(&response.content_type)?;
        // HTTP labels are not a decoder. Some audio-only MP4 containers use
        // the generic video/mp4 label; a missing label is also inconclusive.
        // Validate the bounded binary prefix of this same response, then let
        // Media Foundation require HasAudio && !HasVideo before playback.
        let mut guarded = super::audio::AudioGuard::new(destination);
        let copied = self.copy_response(
            &response,
            &mut guarded,
            limit.min(16 * 1024 * 1024),
            cancel,
            started,
        );
        let bytes = match copied {
            Ok(bytes) => bytes,
            Err(ImportError::Io(error)) => {
                return Err(audio_body_error(error, &response.content_type));
            }
            Err(error) => return Err(error),
        };
        guarded
            .finish()
            .map_err(|error| audio_body_error(error, &response.content_type))?;
        Ok(bytes)
    }

    /// Starts a bounded body consumer only after validating response headers.
    /// The caller can publish a progressive stream at this point while this
    /// worker continues to feed it. A failed copy drops the consumer so its
    /// cancellation/error guard can wake blocked readers.
    pub fn download_started<W: Write>(
        &self,
        url: &Url,
        referrer: Option<&Url>,
        limit: u64,
        cancel: &AtomicBool,
        begin: impl FnOnce(Option<u64>) -> Result<W, ImportError>,
    ) -> Result<(W, u64), ImportError> {
        let started = Instant::now();
        let response = self.open(url, RequestPolicy::PublicHttps, referrer, cancel, started)?;
        require_media_type(&response.content_type)?;
        if response.content_length.is_some_and(|size| size > limit) {
            return Err(ImportError::TooLarge);
        }
        let length = (!response.encoded)
            .then_some(response.content_length)
            .flatten();
        let mut writer = begin(length)?;
        let copied = self.copy_response(&response, &mut writer, limit, cancel, started)?;
        Ok((writer, copied))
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
            Some(RequestExtra {
                headers: &headers,
                body,
                post: true,
                use_session: false,
                accept_status: false,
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
        extra: Option<RequestExtra<'_>>,
    ) -> Result<Response, ImportError> {
        let mut context = RequestContext::new(
            policy,
            initial,
            referrer,
            extra.as_ref().is_some_and(|e| !e.use_session),
        )?;
        let session_epoch = self.cookies.epoch()?;
        let mut current = initial.clone();
        for _ in 0..=MAX_REDIRECTS {
            check_deadline(cancel, started)?;
            if self.cookies.epoch()? != session_epoch {
                return Err(ImportError::Cancelled);
            }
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
                    if extra.as_ref().is_some_and(|e| e.post) {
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
                WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_COOKIES,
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
            let mut request_headers = extra.as_ref().map_or_else(Vec::new, |e| e.headers.to_vec());
            if context.enabled
                && let Some(cookie) = self.cookies.request_header(&current)?
            {
                request_headers.extend(format!("Cookie: {cookie}\r\n").encode_utf16());
            }
            let headers = (!request_headers.is_empty()).then_some(request_headers.as_slice());
            let body = extra.as_ref().filter(|e| e.post).map(|e| e.body);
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
            if self.cookies.epoch()? != session_epoch {
                return Err(ImportError::Cancelled);
            }
            let status = status_code(&request)?;
            if context.enabled {
                for value in headers_all(&request, WINHTTP_QUERY_SET_COOKIE) {
                    self.cookies
                        .receive_in_epoch(&current, &value, session_epoch)?;
                }
            }
            let location = header(&request, WINHTTP_QUERY_LOCATION);
            let retry_after = header(&request, WINHTTP_QUERY_RETRY_AFTER);
            let accept_status = extra.as_ref().is_some_and(|e| e.accept_status);
            if matches!(status, 301 | 302 | 303 | 307 | 308) && !accept_status {
                if extra.is_some() {
                    return Err(ImportError::Network(
                        "The official API returned a redirect; the authorized request was stopped."
                            .into(),
                    ));
                }
                let location = location.ok_or_else(|| {
                    ImportError::Network(
                        "The server sent a redirect without a usable Location header.".into(),
                    )
                })?;
                current = current.join(&location).map_err(|_| {
                    ImportError::Network("The server returned an invalid redirect.".into())
                })?;
                continue;
            }
            if status != 200 && !accept_status {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_secs());
                return Err(http_status_error(status, retry_after.as_deref(), now));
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
                status,
                location,
                retry_after,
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

fn http_status_error(status: u32, retry_after: Option<&str>, now: u64) -> ImportError {
    match status {
        401 | 403 => ImportError::AccessDenied {
            status: status as u16,
        },
        429 => ImportError::RateLimited {
            retry_at_unix: retry_after
                .and_then(|value| crate::tiktok::auth::parse_retry_after(value, now)),
        },
        404 | 410 => {
            ImportError::Unavailable("This video is no longer available at that URL.".into())
        }
        _ => ImportError::Unavailable(format!("The server returned HTTP {status}.")),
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

fn validate_audio_target(url: &Url) -> Result<(), ImportError> {
    validate_media_url(url.as_str())?;
    if url.port_or_known_default() != Some(443) || !url.host_str().is_some_and(is_tiktok_media_host)
    {
        return Err(ImportError::InvalidInput(
            "Adres dźwięku nie należy do rozpoznanej sieci TikToka.".into(),
        ));
    }
    Ok(())
}

fn require_audio_type(content_type: &str) -> Result<(), ImportError> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if (mime.starts_with("audio/") && mime.len() > "audio/".len())
        || matches!(
            mime.as_str(),
            "application/octet-stream"
                | "binary/octet-stream"
                | "application/mp4"
                | "video/mp4"
                | ""
        )
    {
        return Ok(());
    }
    Err(ImportError::UnexpectedMedia(format!(
        "Serwer nie zwrócił bezpośredniego pliku dźwiękowego (Content-Type: {}).",
        diagnostic_mime(content_type),
    )))
}

fn diagnostic_mime(content_type: &str) -> String {
    // Never expose arbitrary response text, parameters or signed addresses in
    // a report. Only the short MIME type/subtype token is useful diagnostically.
    let mime = content_type.split(';').next().unwrap_or("").trim();
    if mime.is_empty() {
        return "brak".into();
    }
    if mime.len() > 96
        || mime.bytes().filter(|byte| *byte == b'/').count() != 1
        || !mime
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/!#$&^_.+-".contains(&byte))
    {
        return "nieprawidłowy nagłówek".into();
    }
    mime.to_ascii_lowercase()
}

fn audio_body_error(error: std::io::Error, content_type: &str) -> ImportError {
    if matches!(
        error.kind(),
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof
    ) {
        ImportError::UnexpectedMedia(format!(
            "Odpowiedź nie jest obsługiwanym plikiem dźwiękowym (Content-Type: {}): {error}",
            diagnostic_mime(content_type),
        ))
    } else {
        ImportError::Io(error)
    }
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

fn headers_all(request: &InternetHandle, field: u32) -> Vec<String> {
    let mut result = Vec::new();
    let mut index = 0;
    for _ in 0..64 {
        let mut buffer = [0u16; 8192];
        let mut bytes = std::mem::size_of_val(&buffer) as u32;
        // SAFETY: Index enumerates separate headers; the initialized UTF-16
        // output is bounded. Missing/oversized headers stop this enumeration.
        if unsafe {
            WinHttpQueryHeaders(
                request.0,
                field,
                PCWSTR::null(),
                Some(buffer.as_mut_ptr().cast()),
                &mut bytes,
                &mut index,
            )
        }
        .is_err()
        {
            break;
        }
        let count = (bytes as usize / 2).min(buffer.len());
        let end = buffer[..count]
            .iter()
            .position(|&x| x == 0)
            .unwrap_or(count);
        if let Ok(value) = String::from_utf16(&buffer[..end]) {
            result.push(value);
        }
    }
    result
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

    #[test]
    fn http_access_refusals_keep_status_without_inventing_expiry_or_a_global_block() {
        for status in [401, 403] {
            let error = http_status_error(status, Some("60"), 1000);
            assert!(
                matches!(error, ImportError::AccessDenied { status: observed } if u32::from(observed) == status)
            );
            assert!(error.to_string().contains(&status.to_string()));
        }
        assert!(matches!(
            http_status_error(429, Some("60"), 1000),
            ImportError::RateLimited {
                retry_at_unix: Some(1060)
            }
        ));
        for status in [404, 410, 500] {
            assert!(matches!(
                http_status_error(status, None, 1000),
                ImportError::Unavailable(_)
            ));
        }
    }

    #[test]
    fn photo_audio_headers_require_binary_validation_and_reject_pages() {
        for mime in [
            "audio/mpeg",
            "Audio/MP4; charset=binary",
            "application/octet-stream",
            "video/mp4",
            "application/mp4",
            "",
        ] {
            assert!(require_audio_type(mime).is_ok());
        }
        for mime in ["text/html", "application/json", "video/webm", "audio/"] {
            assert!(matches!(
                require_audio_type(mime),
                Err(ImportError::UnexpectedMedia(_))
            ));
        }
        let error = require_audio_type("text/html; private=do-not-print").unwrap_err();
        assert!(error.to_string().contains("text/html"));
        assert!(!error.to_string().contains("do-not-print"));
        assert_eq!(
            diagnostic_mime("https://example.com/?secret=value"),
            "nieprawidłowy nagłówek"
        );
        assert_eq!(
            diagnostic_mime("text/html\r\nCookie: secret"),
            "nieprawidłowy nagłówek"
        );
        assert!(
            validate_audio_target(&url(
                "https://v16.tiktokcdn.com/music.mp3?signature=unchanged"
            ))
            .is_ok()
        );
        for address in [
            "https://example.com/music.mp3",
            "https://tiktokcdn.com.example.com/music.mp3",
            "https://v16.tiktokcdn.com:8443/music.mp3",
            "http://v16.tiktokcdn.com/music.mp3",
            "https://user:pass@v16.tiktokcdn.com/music.mp3",
        ] {
            assert!(validate_audio_target(&url(address)).is_err());
        }
    }

    fn url(value: &str) -> Url {
        Url::parse(value).expect("valid test URL")
    }

    #[test]
    fn caption_redirect_policy_keeps_only_validated_https_cdn_context() {
        let page = url("https://www.tiktok.com/@creator/video/12345");
        let initial = url("https://v16.tiktokcdn.com/caption.vtt?signature=unchanged");
        let alternate = url("https://v19.tiktokcdn-eu.com/caption.vtt");
        let policy = RequestPolicy::TikTokCaptionCdn;
        let mut context = RequestContext::new(policy, &initial, Some(&page), false).unwrap();
        assert!(policy.validate(&initial).is_ok());
        assert!(policy.validate(&alternate).is_ok());
        context.update_target(policy, &alternate);
        assert!(context.enabled);
        assert!(!context.referrer().is_null());
        for target in [
            "https://example.com/caption.vtt",
            "https://tiktokcdn.com.example.com/caption.vtt",
            "https://v16.tiktokcdn.com:8443/caption.vtt",
            "http://v16.tiktokcdn.com/caption.vtt",
            "https://user:pass@v16.tiktokcdn.com/caption.vtt",
        ] {
            let target = url(target);
            assert!(policy.validate(&target).is_err());
            context.update_target(policy, &target);
            assert!(!context.enabled);
            assert!(context.referrer().is_null());
        }
        // The production request validates each redirected target before
        // opening a connection. Context cannot recover after a foreign one.
        context.update_target(policy, &initial);
        assert!(!context.enabled);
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
