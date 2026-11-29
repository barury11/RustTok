//! Consumer QR authentication protocol, without I/O or account actions.
//!
//! Sources: the public `/login` page and its `biz-login-init.ec290e0c.js` /
//! `async/117.6c8ff52f.js` bundles, read on 2026-11-29. These differ from Login
//! Kit OAuth: no developer client secret or OAuth access token belongs here.
//!
//! Evidence: `get_qrcode` returned an actual success envelope with a token,
//! `qrcode_index_url`, `expire_time` and a migration ticket. Polling returned
//! error 7, "Maximum number of attempts reached. Try again later." No QR was
//! scanned, no account was authenticated, and no protected operation was run.
//! Known poll status names below come from the public SDK, not a successful
//! account test. A reported confirmation never becomes an authenticated session
//! in this module; the transport must independently verify its own cookie jar.

use serde_json::Value;
use std::{collections::BTreeSet, fmt};
use url::Url;

pub const MAX_AUTH_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_AUTH_URL_BYTES: usize = 16 * 1024;
pub const MIN_POLL_INTERVAL_MILLIS: u64 = 2_000;
const MAX_QR_LIFETIME_SECONDS: u64 = 15 * 60;
const MAX_SECRET_BYTES: usize = 8 * 1024;
const MAX_QR_PAYLOAD_BYTES: usize = 128 * 1024;
const NEXT_URL: &str = "https://www.tiktok.com";
const QR_PATH: &str = "/passport/web/get_qrcode/";
const POLL_PATH: &str = "/passport/web/check_qrconnect/";
const ACCOUNT_PATH: &str = "/passport/web/account/info/";
const LOGOUT_PATH: &str = "/passport/web/logout/";
const BROADCAST_PATH: &str = "/passport/web/auth_broadcast/";

/// Caller supplies UTC for server expiry and one monotonic origin for the flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthTime {
    pub unix_seconds: u64,
    pub monotonic_millis: u64,
}

/// Intentionally has no Display or serde implementation. Debug never emits it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Result<Self, AuthError> {
        Self::bounded(value, MAX_SECRET_BYTES)
    }

    fn bounded(value: String, maximum: usize) -> Result<Self, AuthError> {
        if value.is_empty() || value.len() > maximum || value.chars().any(char::is_control) {
            return Err(AuthError::new(AuthErrorKind::InvalidResponse));
        }
        Ok(Self(value))
    }

    /// Only pass to the owned transport/QR renderer; do not log or serialize it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SensitiveUrl(Url);

impl SensitiveUrl {
    pub fn expose(&self) -> &Url {
        &self.0
    }
}

impl fmt::Debug for SensitiveUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SensitiveUrl")
            .field("host", &self.0.host_str())
            .field("path", &self.0.path())
            .field("query", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthErrorKind {
    InvalidInput,
    InvalidResponse,
    TooLarge,
    Expired,
    TooEarly,
    Busy,
    RateLimited,
    VerificationRequired,
    SessionExpired,
    Denied,
    ServerUnavailable,
    StateMismatch,
    UnknownState,
    DomainRedirect,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthError {
    pub kind: AuthErrorKind,
    pub server_code: Option<i64>,
    /// A server Retry-After is informational; it never resumes a stopped flow.
    pub retry_at_unix: Option<u64>,
    pub redirect_host: Option<AuthHost>,
}

impl AuthError {
    fn new(kind: AuthErrorKind) -> Self {
        Self {
            kind,
            server_code: None,
            retry_at_unix: None,
            redirect_host: None,
        }
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            AuthErrorKind::InvalidInput => "Nieprawidłowe dane konfiguracji logowania.",
            AuthErrorKind::InvalidResponse => "TikTok zwrócił nieobsługiwany format autoryzacji.",
            AuthErrorKind::TooLarge => "Odpowiedź autoryzacji przekracza limit rozmiaru.",
            AuthErrorKind::Expired => "Kod QR wygasł. Utwórz nowy kod na własne żądanie.",
            AuthErrorKind::TooEarly => "Odczekaj do kolejnego dozwolonego sprawdzenia kodu QR.",
            AuthErrorKind::Busy => "Sprawdzenie kodu QR już trwa.",
            AuthErrorKind::RateLimited => {
                "TikTok ograniczył liczbę prób. Automatyczne próby zostały zatrzymane."
            }
            AuthErrorKind::VerificationRequired => {
                "TikTok wymaga dodatkowej weryfikacji. Próby zostały zatrzymane."
            }
            AuthErrorKind::SessionExpired => "Sesja TikToka wygasła. Zaloguj się ponownie.",
            AuthErrorKind::Denied => "TikTok odmówił autoryzacji w bieżącej sesji.",
            AuthErrorKind::ServerUnavailable => "Usługa autoryzacji jest chwilowo niedostępna.",
            AuthErrorKind::StateMismatch => "Odpowiedź nie jest związana z tym kodem QR.",
            AuthErrorKind::UnknownState => {
                "Niezweryfikowany stan autoryzacji. Sesja nie została uznana za zalogowaną."
            }
            AuthErrorKind::DomainRedirect => {
                "Serwer wskazał zmianę domeny autoryzacji wymagającą osobnej obsługi."
            }
            AuthErrorKind::Stopped => "Ten przepływ autoryzacji został zakończony lub zatrzymany.",
        })
    }
}
impl std::error::Error for AuthError {}

/// Exact hosts observed in LoginContextModule.ttpConfig; no suffix allowlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuthHost {
    Www,
    Global,
    UnitedStates,
    Europe,
}

impl AuthHost {
    pub fn hostname(self) -> &'static str {
        match self {
            Self::Www => "www.tiktok.com",
            Self::Global => "web-sg.tiktok.com",
            Self::UnitedStates => "login-us.www.tiktok.com",
            Self::Europe => "login-eu.www.tiktok.com",
        }
    }

    pub fn from_origin(value: &str) -> Result<Self, AuthError> {
        let url = checked_https(value)?;
        if url.path() != "/" || url.query().is_some() {
            return Err(invalid());
        }
        host_of(&url)
    }
}

#[derive(Clone, Debug)]
pub struct LoginBootstrap {
    pub poll_hosts: Vec<AuthHost>,
    /// Literal appType from this login page; the observed desktop page uses m.
    pub app_type: String,
    /// Optional explicit frontend header value from this same login response.
    pub csrf_token: Option<Secret>,
    /// Only a value present in this page's own AppContext; never manufactured.
    pub guest_device_id: Option<Secret>,
}

pub fn parse_login_page(source: &[u8]) -> Result<LoginBootstrap, AuthError> {
    if source.len() > super::MAX_DOCUMENT_BYTES {
        return Err(AuthError::new(AuthErrorKind::TooLarge));
    }
    let html = std::str::from_utf8(source).map_err(|_| invalid())?;
    let json = super::script_payload(html, "SIGI_STATE").ok_or_else(invalid)?;
    let data: Value = serde_json::from_str(json).map_err(|_| invalid())?;
    let config = data
        .pointer("/LoginContextModule/ttpConfig")
        .ok_or_else(invalid)?;
    let open = config
        .get("open")
        .and_then(Value::as_bool)
        .ok_or_else(invalid)?;
    let mut poll_hosts = Vec::new();
    if open {
        let servers = config
            .get("syncSeverList")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        if servers.is_empty() || servers.len() > 3 {
            return Err(invalid());
        }
        for server in servers {
            let host = AuthHost::from_origin(text(server, "domain", MAX_AUTH_URL_BYTES)?)?;
            if poll_hosts.contains(&host) {
                return Err(invalid());
            }
            poll_hosts.push(host);
        }
    } else {
        poll_hosts.push(AuthHost::Www);
    }
    let guest_device_id = data
        .pointer("/AppContext/appContext/wid")
        .filter(|value| !value.is_null())
        .map(|value| {
            let value = value.as_str().ok_or_else(invalid)?;
            if value.is_empty() {
                return Ok(None);
            }
            if value.len() > 128 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }
            Secret::new(value.into()).map(Some)
        })
        .transpose()?
        .flatten();
    let app_type = match data.pointer("/AppContext/appContext/appType") {
        None | Some(Value::Null) => "",
        Some(value) => value.as_str().ok_or_else(invalid)?,
    };
    validate_app_type(app_type)?;
    let csrf_token = data
        .pointer("/AppContext/appContext")
        .map(|app| optional_secret(app, "csrfToken", 4096))
        .transpose()?
        .flatten();
    validate_csrf_override(csrf_token.as_ref())?;
    Ok(LoginBootstrap {
        poll_hosts,
        app_type: app_type.into(),
        csrf_token,
        guest_device_id,
    })
}

#[derive(Clone, Debug)]
pub struct AuthContext {
    pub locale: String,
    pub guest_device_id: Option<Secret>,
    pub csrf_token: Option<Secret>,
}
impl Default for AuthContext {
    fn default() -> Self {
        Self {
            locale: "en".into(),
            guest_device_id: None,
            csrf_token: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMethod {
    Get,
    Post,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthPurpose {
    Bootstrap,
    QrInit,
    QrPoll,
    AuthBroadcast,
    VerifySession,
    RefreshSession,
    Logout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsrfRequirement {
    None,
    /// x-tt-passport-csrf-token from the transport's own server-issued cookies.
    /// The SDK uses passport_csrf_token, then passport_csrf_token_default.
    /// Its frontend override is AppContext.csrfToken; equivalence with another
    /// cookie name must not be assumed.
    OwnSessionCookie,
}

#[derive(Clone, Debug)]
pub struct AuthRequest {
    pub method: AuthMethod,
    pub purpose: AuthPurpose,
    pub url: SensitiveUrl,
    pub fixed_headers: Vec<(&'static str, &'static str)>,
    pub csrf: CsrfRequirement,
    /// Exact AppContext.csrfToken from this client's bootstrap, if present.
    /// The transport may use this only when OwnSessionCookie is required.
    pub csrf_override: Option<Secret>,
    /// Set x-tt-passport-ttwid-ticket only on the allowlisted auth destination.
    pub migration_ticket: Option<Secret>,
    /// Only auth_broadcast uses a form. The SDK's logoutAccount uses POST with
    /// an empty body and query parameters.
    pub form: Vec<(&'static str, Secret)>,
}

pub fn bootstrap_request() -> AuthRequest {
    AuthRequest {
        method: AuthMethod::Get,
        purpose: AuthPurpose::Bootstrap,
        url: SensitiveUrl(Url::parse("https://www.tiktok.com/login").expect("constant URL")),
        fixed_headers: vec![("Referer", "https://www.tiktok.com/")],
        csrf: CsrfRequirement::None,
        csrf_override: None,
        migration_ticket: None,
        form: Vec::new(),
    }
}

pub fn qr_init_request(context: &AuthContext) -> Result<AuthRequest, AuthError> {
    let mut request = request(AuthPurpose::QrInit, AuthHost::Www, QR_PATH, context)?;
    request
        .url
        .0
        .query_pairs_mut()
        .append_pair("next", NEXT_URL)
        .append_pair("browser_name", "RustTok");
    Ok(request)
}

/// Observed SDK refreshSession: same account/info request with this one header.
/// This is cookie-session refresh, not an OAuth refresh-token operation.
pub fn session_request(context: &AuthContext, refresh: bool) -> Result<AuthRequest, AuthError> {
    let purpose = if refresh {
        AuthPurpose::RefreshSession
    } else {
        AuthPurpose::VerifySession
    };
    let mut request = request(purpose, AuthHost::Www, ACCOUNT_PATH, context)?;
    if refresh {
        request
            .fixed_headers
            .push(("x-tt-passport-force-refresh-cookie", "1"));
    }
    Ok(request)
}

/// Built from current web client's logoutAccount(), not an executed account test.
/// Only dispatch after the user requests logout; local cookie deletion is separate.
pub fn logout_request(host: AuthHost, context: &AuthContext) -> Result<AuthRequest, AuthError> {
    let mut request = request(AuthPurpose::Logout, host, LOGOUT_PATH, context)?;
    request.method = AuthMethod::Post;
    Ok(request)
}

/// The shape is supported by the public SDK/client source. It has not been
/// confirmed by an authenticated RustTok account test. This marker describes
/// protocol evidence, not the authenticity of an arbitrary caller's bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentitySchemaEvidence {
    KnownSdkSchema,
}

/// Public identity fields only: no email, phone, ticket, token or cookies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountIdentity {
    pub id: String,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub sec_uid: Option<String>,
    pub schema: IdentitySchemaEvidence,
}

/// Call only on a fresh account/info response obtained with this transport's
/// own cookie jar. The source-backed minimum is success plus user_id_str;
/// the presence of a session cookie is never sufficient.
pub fn parse_account_info(
    source: &[u8],
    status: u16,
    retry_after: Option<&str>,
    now: AuthTime,
) -> Result<AccountIdentity, AuthError> {
    let data = success_data(source, status, retry_after, now)?;
    let id = text(&data, "user_id_str", 20)?;
    if !id.bytes().all(|byte| byte.is_ascii_digit())
        || id.starts_with('0')
        || id.parse::<u64>().is_err()
    {
        return Err(invalid());
    }
    if let Some(numeric) = data.get("user_id").filter(|value| !value.is_null()) {
        let numeric = match numeric {
            Value::String(value) => value.parse::<u64>().map_err(|_| invalid())?,
            _ => numeric.as_u64().ok_or_else(invalid)?,
        };
        if numeric.to_string() != id {
            return Err(AuthError::new(AuthErrorKind::StateMismatch));
        }
    }
    let username = optional_text(&data, "username", 128)?;
    if username.as_ref().is_some_and(|value| {
        !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_'))
    }) {
        return Err(invalid());
    }
    Ok(AccountIdentity {
        id: id.into(),
        username,
        display_name: optional_text(&data, "screen_name", 1024)?,
        sec_uid: optional_text(&data, "sec_user_id", 1024)?,
        schema: IdentitySchemaEvidence::KnownSdkSchema,
    })
}

/// An acknowledged logout is not proof that a disk snapshot or another login
/// was removed. The caller must erase its local session independently.
pub fn parse_logout_response(
    source: &[u8],
    status: u16,
    retry_after: Option<&str>,
    now: AuthTime,
) -> Result<(), AuthError> {
    success_data(source, status, retry_after, now).map(|_| ())
}

/// Standard passport success envelope only. A broadcast acknowledgment must
/// still be followed by refreshSession/account-info identity verification.
pub fn parse_auth_broadcast_response(
    source: &[u8],
    status: u16,
    retry_after: Option<&str>,
    now: AuthTime,
) -> Result<(), AuthError> {
    success_data(source, status, retry_after, now).map(|_| ())
}

fn request(
    purpose: AuthPurpose,
    host: AuthHost,
    path: &str,
    context: &AuthContext,
) -> Result<AuthRequest, AuthError> {
    if context.locale.len() < 2
        || context.locale.len() > 32
        || !context
            .locale
            .bytes()
            .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
    {
        return Err(AuthError::new(AuthErrorKind::InvalidInput));
    }
    if context.guest_device_id.as_ref().is_some_and(|device| {
        device.expose().len() > 128 || !device.expose().bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Err(AuthError::new(AuthErrorKind::InvalidInput));
    }
    validate_csrf_override(context.csrf_token.as_ref())?;
    let language = context.locale.split('-').next().ok_or_else(invalid)?;
    let mut url =
        Url::parse(&format!("https://{}{path}", host.hostname())).map_err(|_| invalid())?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs
            .append_pair("aid", "1459")
            .append_pair("account_sdk_source", "web")
            .append_pair("sdk_version", "\"1.0.19\"")
            .append_pair("unified_sdk", "1")
            .append_pair("multi_login", "1")
            .append_pair("locale", &context.locale)
            .append_pair("app_language", language)
            .append_pair("language", language);
        if let Some(device) = &context.guest_device_id {
            pairs.append_pair("did", device.expose());
        }
    }
    Ok(AuthRequest {
        method: AuthMethod::Get,
        purpose,
        url: SensitiveUrl(url),
        fixed_headers: vec![
            ("Origin", "https://www.tiktok.com"),
            ("Referer", "https://www.tiktok.com/login/qrcode"),
            ("Accept", "application/json, text/javascript"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        csrf: CsrfRequirement::OwnSessionCookie,
        csrf_override: context.csrf_token.clone(),
        migration_ticket: None,
        form: Vec::new(),
    })
}

/// Preserve endpoint and security-sensitive query parameters across ordinary
/// HTTP redirects. Domain changes outside the exact SDK hosts are rejected.
pub fn validate_redirect(
    request: &AuthRequest,
    target: &str,
    status: u16,
) -> Result<SensitiveUrl, AuthError> {
    if !matches!(status, 301 | 302 | 303 | 307 | 308)
        || (request.method == AuthMethod::Post && !matches!(status, 307 | 308))
    {
        return Err(invalid());
    }
    let target = checked_https(target)?;
    host_of(&target)?;
    if target.path() != request.url.0.path() {
        return Err(invalid());
    }
    for key in ["aid", "token", "next", "client_secret"] {
        if one_query(&request.url.0, key)? != one_query(&target, key)? {
            return Err(invalid());
        }
    }
    Ok(SensitiveUrl(target))
}

#[derive(Clone, Debug)]
pub struct QrInit {
    pub token: Secret,
    pub scan_url: SensitiveUrl,
    pub expires_at_unix: u64,
    pub migration_ticket: Option<Secret>,
    /// Opaque server payload. Its image encoding was not preserved in research.
    /// After adding the client nonce it is NOT the QR to render; use scan_url
    /// returned by QrFlow, encoded locally into a QR matrix.
    pub server_qr_payload: Option<Secret>,
}

pub fn parse_qr_init(
    source: &[u8],
    status: u16,
    retry_after: Option<&str>,
    now: AuthTime,
) -> Result<QrInit, AuthError> {
    let data = success_data(source, status, retry_after, now)?;
    let token = Secret::new(text(&data, "token", MAX_SECRET_BYTES)?.into())?;
    let scan_url = parse_scan_url(text(&data, "qrcode_index_url", MAX_AUTH_URL_BYTES)?, &token)?;
    let expires_at_unix = data
        .get("expire_time")
        .and_then(Value::as_u64)
        .ok_or_else(invalid)?;
    if expires_at_unix <= now.unix_seconds {
        return Err(AuthError::new(AuthErrorKind::Expired));
    }
    let migration_ticket = optional_secret(&data, "ttwid_migration_ticket", MAX_SECRET_BYTES)?;
    let server_qr_payload = optional_secret(&data, "qrcode", MAX_QR_PAYLOAD_BYTES)?;
    Ok(QrInit {
        token,
        scan_url,
        expires_at_unix,
        migration_ticket,
        server_qr_payload,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QrPhase {
    AwaitingScan,
    Scanned,
    /// A known SDK status; NOT proof that this native cookie jar is logged in.
    ConfirmationReported,
    Expired,
    Refused,
    Unknown,
}

impl QrPhase {
    /// A terminal response must end this regional polling batch immediately.
    /// In particular, a user's refusal cannot be followed by another request
    /// whose older confirmation might otherwise replace the refusal.
    pub fn ends_poll_batch(self) -> bool {
        !matches!(self, Self::AwaitingScan | Self::Scanned)
    }
}

#[derive(Clone, Debug)]
pub struct QrObservation {
    pub phase: QrPhase,
    // Private so a reported phase alone cannot be moved between live flows.
    confirmation_binding: Option<Secret>,
}

pub fn parse_qr_poll(
    source: &[u8],
    status: u16,
    retry_after: Option<&str>,
    now: AuthTime,
    expected_nonce: &Secret,
) -> Result<QrObservation, AuthError> {
    let data = success_data(source, status, retry_after, now)?;
    let phase = match text(&data, "status", 64)? {
        "init" | "new" => QrPhase::AwaitingScan,
        "scanned" => QrPhase::Scanned,
        "confirmed" => QrPhase::ConfirmationReported,
        "expired" => QrPhase::Expired,
        "refuse" => QrPhase::Refused,
        _ => QrPhase::Unknown,
    };
    let returned = optional_secret(&data, "client_secret", 128)?;
    if returned
        .as_ref()
        .is_some_and(|secret| !equal_secret(secret.expose(), expected_nonce.expose()))
    {
        return Err(AuthError::new(AuthErrorKind::StateMismatch));
    }
    if phase == QrPhase::ConfirmationReported && returned.is_none() {
        return Err(AuthError::new(AuthErrorKind::UnknownState));
    }
    Ok(QrObservation {
        phase,
        confirmation_binding: (phase == QrPhase::ConfirmationReported)
            .then_some(returned)
            .flatten(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QrState {
    AwaitingScan,
    Scanned,
    RequiresSessionVerification,
    Expired,
    Refused,
    Unknown,
    Stopped(AuthErrorKind),
}

#[derive(Debug)]
pub struct QrFlow {
    init: QrInit,
    nonce: Secret,
    display_url: SensitiveUrl,
    state: QrState,
    expires_monotonic: u64,
    next_poll_monotonic: u64,
    last_monotonic: u64,
    in_flight: bool,
    transport_failures: u8,
    retry_at_unix: Option<u64>,
}

impl QrFlow {
    /// Nonce must come from the application's CSPRNG, not a device identifier.
    /// It is required because the actual web SDK binds next_url.client_secret
    /// to the polling response. No shortening-service request is necessary.
    pub fn begin(init: QrInit, nonce: Secret, now: AuthTime) -> Result<Self, AuthError> {
        Self::begin_for_app(init, nonce, "", now)
    }

    /// The actual desktop SDK reads appType from the login AppContext. Use
    /// that server-provided value; the empty default applies only if absent.
    pub fn begin_for_app(
        init: QrInit,
        nonce: Secret,
        app_type: &str,
        now: AuthTime,
    ) -> Result<Self, AuthError> {
        validate_app_type(app_type)?;
        if nonce.expose().len() < 32
            || nonce.expose().len() > 128
            || !nonce.expose().bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
            })
        {
            return Err(AuthError::new(AuthErrorKind::InvalidInput));
        }
        let lifetime = init
            .expires_at_unix
            .checked_sub(now.unix_seconds)
            .filter(|lifetime| *lifetime != 0)
            .ok_or_else(|| AuthError::new(AuthErrorKind::Expired))?
            .min(MAX_QR_LIFETIME_SECONDS);
        let expires_monotonic = now
            .monotonic_millis
            .checked_add(lifetime * 1000)
            .ok_or_else(invalid)?;
        let mut display_url = init.scan_url.clone();
        let next = one_query(&display_url.0, "next_url")?.ok_or_else(invalid)?;
        let mut next = checked_return_url(&next)?;
        next.query_pairs_mut()
            .append_pair("client_secret", nonce.expose());
        let pairs: Vec<_> = display_url
            .0
            .query_pairs()
            .filter(|(key, _)| key != "next_url" && key != "app_type")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        display_url.0.set_query(None);
        {
            let mut query = display_url.0.query_pairs_mut();
            for (key, value) in pairs {
                query.append_pair(&key, &value);
            }
            query
                .append_pair("app_type", app_type)
                .append_pair("next_url", next.as_str());
        }
        if display_url.0.as_str().len() > MAX_AUTH_URL_BYTES {
            return Err(AuthError::new(AuthErrorKind::TooLarge));
        }
        Ok(Self {
            init,
            nonce,
            display_url,
            state: QrState::AwaitingScan,
            expires_monotonic,
            next_poll_monotonic: now
                .monotonic_millis
                .saturating_add(MIN_POLL_INTERVAL_MILLIS),
            last_monotonic: now.monotonic_millis,
            in_flight: false,
            transport_failures: 0,
            retry_at_unix: None,
        })
    }

    pub fn scan_url(&self) -> &SensitiveUrl {
        &self.display_url
    }
    pub fn state(&self) -> &QrState {
        &self.state
    }
    pub fn expires_at_unix(&self) -> u64 {
        self.init.expires_at_unix
    }
    pub fn next_poll_monotonic(&self) -> u64 {
        self.next_poll_monotonic
    }
    pub fn retry_at_unix(&self) -> Option<u64> {
        self.retry_at_unix
    }

    pub fn tick(&mut self, now: AuthTime) -> Result<(), AuthError> {
        if now.monotonic_millis < self.last_monotonic {
            self.state = QrState::Stopped(AuthErrorKind::InvalidInput);
            return Err(AuthError::new(AuthErrorKind::InvalidInput));
        }
        self.last_monotonic = now.monotonic_millis;
        if matches!(self.state, QrState::AwaitingScan | QrState::Scanned)
            && (now.unix_seconds >= self.init.expires_at_unix
                || now.monotonic_millis >= self.expires_monotonic)
        {
            self.state = QrState::Expired;
            self.in_flight = false;
        }
        Ok(())
    }

    /// One bounded SDK-configured batch. Do not issue more requests after any
    /// member reports a limit/denial; do not rotate hosts to evade that result.
    pub fn poll_requests(
        &mut self,
        hosts: &[AuthHost],
        context: &AuthContext,
        now: AuthTime,
    ) -> Result<Vec<AuthRequest>, AuthError> {
        self.tick(now)?;
        if !matches!(self.state, QrState::AwaitingScan | QrState::Scanned) {
            return Err(AuthError::new(AuthErrorKind::Stopped));
        }
        if self.in_flight {
            return Err(AuthError::new(AuthErrorKind::Busy));
        }
        if now.monotonic_millis < self.next_poll_monotonic {
            return Err(AuthError::new(AuthErrorKind::TooEarly));
        }
        if hosts.is_empty()
            || hosts.len() > 3
            || hosts.iter().collect::<BTreeSet<_>>().len() != hosts.len()
        {
            return Err(AuthError::new(AuthErrorKind::InvalidInput));
        }
        let mut requests = Vec::new();
        for host in hosts {
            let mut request = request(AuthPurpose::QrPoll, *host, POLL_PATH, context)?;
            request
                .url
                .0
                .query_pairs_mut()
                .append_pair("next", NEXT_URL)
                .append_pair("token", self.init.token.expose());
            request.migration_ticket = self.init.migration_ticket.clone();
            if request.url.0.as_str().len() > MAX_AUTH_URL_BYTES {
                return Err(AuthError::new(AuthErrorKind::TooLarge));
            }
            requests.push(request);
        }
        self.in_flight = true;
        self.next_poll_monotonic = now
            .monotonic_millis
            .saturating_add(MIN_POLL_INTERVAL_MILLIS);
        Ok(requests)
    }

    pub fn parse_poll(
        &self,
        source: &[u8],
        status: u16,
        retry_after: Option<&str>,
        now: AuthTime,
    ) -> Result<QrObservation, AuthError> {
        parse_qr_poll(source, status, retry_after, now, &self.nonce)
    }

    pub fn complete_poll(
        &mut self,
        observations: &[Result<QrObservation, AuthError>],
        now: AuthTime,
    ) -> Result<(), AuthError> {
        self.tick(now)?;
        if !self.in_flight || !matches!(self.state, QrState::AwaitingScan | QrState::Scanned) {
            return Err(AuthError::new(AuthErrorKind::Stopped));
        }
        self.in_flight = false;
        if observations.is_empty() || observations.len() > 3 {
            return self.stop(AuthError::new(AuthErrorKind::InvalidResponse));
        }
        // A server limit or explicit verification demand is terminal even if
        // another member of the batch returns a less restrictive state.
        if let Some(error) = observations
            .iter()
            .filter_map(|value| value.as_ref().err())
            .find(|error| error.kind != AuthErrorKind::ServerUnavailable)
        {
            return self.stop(error.clone());
        }
        let contains = |phase| {
            observations
                .iter()
                .any(|value| value.as_ref().is_ok_and(|value| value.phase == phase))
        };
        // These states are terminal even alongside an earlier transient
        // failure or a stale confirmation from another region. Do not let
        // the generic backoff branch turn a refusal into another poll.
        let terminal = if contains(QrPhase::Refused) {
            Some(QrState::Refused)
        } else if contains(QrPhase::Unknown) {
            Some(QrState::Unknown)
        } else if contains(QrPhase::Expired) {
            Some(QrState::Expired)
        } else {
            None
        };
        if let Some(state) = terminal {
            self.state = state;
            self.retry_at_unix = None;
            return Ok(());
        }
        if observations.iter().any(Result::is_err) {
            let retry_at = observations
                .iter()
                .filter_map(|value| value.as_ref().err()?.retry_at_unix)
                .max();
            self.transport_failure(now)?;
            if let Some(retry_at) = retry_at {
                let delay = retry_at
                    .saturating_sub(now.unix_seconds)
                    .saturating_mul(1000);
                self.next_poll_monotonic = self
                    .next_poll_monotonic
                    .max(now.monotonic_millis.saturating_add(delay));
                self.retry_at_unix = Some(retry_at);
            }
            return Ok(());
        }
        if observations.iter().any(|value| {
            value.as_ref().is_ok_and(|value| {
                value.phase == QrPhase::ConfirmationReported
                    && !value
                        .confirmation_binding
                        .as_ref()
                        .is_some_and(|binding| equal_secret(binding.expose(), self.nonce.expose()))
            })
        }) {
            return self.stop(AuthError::new(AuthErrorKind::StateMismatch));
        }
        self.transport_failures = 0;
        self.retry_at_unix = None;
        self.state = if contains(QrPhase::ConfirmationReported) {
            QrState::RequiresSessionVerification
        } else if contains(QrPhase::Scanned) || self.state == QrState::Scanned {
            QrState::Scanned
        } else {
            QrState::AwaitingScan
        };
        self.next_poll_monotonic = now
            .monotonic_millis
            .saturating_add(MIN_POLL_INTERVAL_MILLIS);
        Ok(())
    }

    /// Current QR callback supplies no username/sec_uid to handleLoginResult.
    /// Consequently UserRegionService.authBroadcastParams remains the empty
    /// constructor value, and singleRequestHandler sends aid + is_retry only.
    /// No credential hash or guessed identity is generated for this QR flow.
    ///
    /// Dispatch in the same jar only after nonce-bound confirmation. Do not
    /// dispatch another member after a limit/denial. No broadcast is needed
    /// when the login bootstrap disables TTP (its sole poll host is Www).
    pub fn auth_broadcast_requests(
        &self,
        hosts: &[AuthHost],
        context: &AuthContext,
    ) -> Result<Vec<AuthRequest>, AuthError> {
        if self.state != QrState::RequiresSessionVerification {
            return Err(AuthError::new(AuthErrorKind::Stopped));
        }
        if hosts == [AuthHost::Www] {
            return Ok(Vec::new());
        }
        if hosts.is_empty()
            || hosts.len() > 3
            || hosts.contains(&AuthHost::Www)
            || hosts.iter().collect::<BTreeSet<_>>().len() != hosts.len()
        {
            return Err(AuthError::new(AuthErrorKind::InvalidInput));
        }
        hosts
            .iter()
            .map(|host| {
                let mut request =
                    request(AuthPurpose::AuthBroadcast, *host, BROADCAST_PATH, context)?;
                request.method = AuthMethod::Post;
                request.url.0.set_query(None);
                request.form = vec![
                    ("aid", Secret::new("1459".into())?),
                    ("is_retry", Secret::new("0".into())?),
                ];
                Ok(request)
            })
            .collect()
    }

    /// Transport timeout/5xx backoff only. Never use for a code-7/429 response.
    pub fn transport_failure(&mut self, now: AuthTime) -> Result<(), AuthError> {
        self.tick(now)?;
        self.in_flight = false;
        if !matches!(self.state, QrState::AwaitingScan | QrState::Scanned) {
            return Err(AuthError::new(AuthErrorKind::Stopped));
        }
        self.transport_failures = self.transport_failures.saturating_add(1);
        if self.transport_failures >= 4 {
            return self.stop(AuthError::new(AuthErrorKind::ServerUnavailable));
        }
        let delay = MIN_POLL_INTERVAL_MILLIS * (1u64 << self.transport_failures);
        self.next_poll_monotonic = now.monotonic_millis.saturating_add(delay);
        Ok(())
    }

    pub fn stop(&mut self, error: AuthError) -> Result<(), AuthError> {
        self.state = QrState::Stopped(error.kind);
        self.retry_at_unix = error.retry_at_unix;
        self.in_flight = false;
        Err(error)
    }

    pub fn cancel(&mut self) {
        self.state = QrState::Stopped(AuthErrorKind::Stopped);
        self.in_flight = false;
    }
}

fn success_data(
    source: &[u8],
    status: u16,
    retry_after: Option<&str>,
    now: AuthTime,
) -> Result<Value, AuthError> {
    if source.len() > MAX_AUTH_RESPONSE_BYTES {
        return Err(AuthError::new(AuthErrorKind::TooLarge));
    }
    let retry_at = retry_after.and_then(|value| parse_retry_after(value, now.unix_seconds));
    if status == 429 {
        let mut error = AuthError::new(AuthErrorKind::RateLimited);
        error.retry_at_unix = retry_at;
        return Err(error);
    }
    if (500..600).contains(&status) {
        let mut error = AuthError::new(AuthErrorKind::ServerUnavailable);
        error.retry_at_unix = retry_at;
        return Err(error);
    }
    if !(200..300).contains(&status) {
        return Err(AuthError::new(AuthErrorKind::Denied));
    }
    let envelope: Value = serde_json::from_slice(source).map_err(|_| invalid())?;
    let data = envelope
        .get("data")
        .filter(|data| data.is_object())
        .ok_or_else(invalid)?;
    let code = match data.get("error_code") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_i64().ok_or_else(invalid)?),
    };
    let verification = [
        "captcha",
        "verify_center_decision_conf",
        "verify_center_secondary_decision_conf",
    ]
    .iter()
    .any(|key| data.get(*key).is_some_and(nonempty));
    if verification
        || code.is_some_and(|code| code != 0)
        || envelope.get("message").and_then(Value::as_str) != Some("success")
    {
        let kind = match code {
            Some(7) => AuthErrorKind::RateLimited,
            Some(13) => AuthErrorKind::SessionExpired,
            Some(2135 | 2046) => AuthErrorKind::VerificationRequired,
            Some(4017) => AuthErrorKind::DomainRedirect,
            _ if verification => AuthErrorKind::VerificationRequired,
            _ => AuthErrorKind::Denied,
        };
        let redirect_host = if kind == AuthErrorKind::DomainRedirect {
            let domain = text(data, "domain", 256)?;
            let origin = if domain.starts_with("https://") {
                domain.to_owned()
            } else {
                format!("https://{domain}")
            };
            Some(AuthHost::from_origin(&origin)?)
        } else {
            None
        };
        return Err(AuthError {
            kind,
            server_code: code,
            retry_at_unix: retry_at,
            redirect_host,
        });
    }
    Ok(data.clone())
}

fn parse_scan_url(value: &str, token: &Secret) -> Result<SensitiveUrl, AuthError> {
    let decoded;
    let value = if value.starts_with("https://") {
        value
    } else {
        decoded = decode_component(value)?;
        &decoded
    };
    let url = checked_https(value)?;
    if url.host_str() != Some("www.tiktok.com") || url.path() != "/passport/web/scan_index/" {
        return Err(invalid());
    }
    if one_query(&url, "token")?.as_deref() != Some(token.expose()) {
        return Err(AuthError::new(AuthErrorKind::StateMismatch));
    }
    checked_return_url(&one_query(&url, "next_url")?.ok_or_else(invalid)?)?;
    let mut keys = BTreeSet::new();
    if url
        .query_pairs()
        .any(|(key, _)| !keys.insert(key.into_owned()))
    {
        return Err(invalid());
    }
    Ok(SensitiveUrl(url))
}

fn checked_return_url(value: &str) -> Result<Url, AuthError> {
    let url = checked_https(value)?;
    // Preserve the callback path supplied by TikTok itself, as its SDK does.
    // The preserved probe did not retain this path. Never guess a callback,
    // allow another origin, or accept a pre-existing nonce/query from a flow.
    if url.host_str() != Some("www.tiktok.com") || url.query().is_some() {
        return Err(invalid());
    }
    Ok(url)
}

fn validate_app_type(value: &str) -> Result<(), AuthError> {
    if value.len() > 32
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_csrf_override(value: Option<&Secret>) -> Result<(), AuthError> {
    if value.is_some_and(|value| {
        value.expose().len() > 4096 || !value.expose().bytes().all(|byte| byte.is_ascii_graphic())
    }) {
        return Err(invalid());
    }
    Ok(())
}

fn checked_https(value: &str) -> Result<Url, AuthError> {
    if value.is_empty()
        || value.len() > MAX_AUTH_URL_BYTES
        || value.chars().any(char::is_control)
        || value.trim() != value
    {
        return Err(invalid());
    }
    let url = Url::parse(value).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

fn host_of(url: &Url) -> Result<AuthHost, AuthError> {
    match url.host_str() {
        Some("www.tiktok.com") => Ok(AuthHost::Www),
        Some("web-sg.tiktok.com") => Ok(AuthHost::Global),
        Some("login-us.www.tiktok.com") => Ok(AuthHost::UnitedStates),
        Some("login-eu.www.tiktok.com") => Ok(AuthHost::Europe),
        _ => Err(invalid()),
    }
}

fn one_query(url: &Url, name: &str) -> Result<Option<String>, AuthError> {
    let mut matching = url.query_pairs().filter(|(key, _)| key == name);
    let value = matching.next().map(|(_, value)| value.into_owned());
    if matching.next().is_some() {
        return Err(invalid());
    }
    Ok(value)
}

fn optional_secret(data: &Value, key: &str, limit: usize) -> Result<Option<Secret>, AuthError> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.is_empty() => Ok(None),
        Some(Value::String(value)) => Secret::bounded(value.clone(), limit).map(Some),
        _ => Err(invalid()),
    }
}

fn optional_text(data: &Value, key: &str, maximum: usize) -> Result<Option<String>, AuthError> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.is_empty() => Ok(None),
        Some(_) => text(data, key, maximum).map(|value| Some(value.into())),
    }
}

fn text<'a>(data: &'a Value, key: &str, maximum: usize) -> Result<&'a str, AuthError> {
    data.get(key)
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
        })
        .ok_or_else(invalid)
}

fn nonempty(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(value) => !value.is_empty(),
        Value::Bool(value) => *value,
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
        Value::Number(value) => value.as_i64() != Some(0),
    }
}

fn equal_secret(left: &str, right: &str) -> bool {
    // Length is public protocol structure. All equal-length bytes are compared.
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

fn decode_component(value: &str) -> Result<String, AuthError> {
    if value.len() > MAX_AUTH_URL_BYTES {
        return Err(AuthError::new(AuthErrorKind::TooLarge));
    }
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let digit = |byte: u8| {
                (byte as char)
                    .to_digit(16)
                    .map(|value| value as u8)
                    .ok_or_else(invalid)
            };
            if index + 2 >= bytes.len() {
                return Err(invalid());
            }
            output.push((digit(bytes[index + 1])? << 4) | digit(bytes[index + 2])?);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).map_err(|_| invalid())
}

/// Retry-After delta-seconds or IMF-fixdate. A malformed value does not invent
/// a cooldown, and a valid one never grants permission to resume a denied flow.
pub fn parse_retry_after(value: &str, now_unix: u64) -> Option<u64> {
    if value.len() > 128 || value.bytes().any(|byte| matches!(byte, b'\r' | b'\n')) {
        return None;
    }
    let value = value.trim();
    if !value.is_empty() && value.len() <= 20 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return now_unix.checked_add(value.parse::<u64>().ok()?);
    }
    let fields: Vec<_> = value.split_ascii_whitespace().collect();
    if fields.len() != 6
        || fields[5] != "GMT"
        || !["Mon,", "Tue,", "Wed,", "Thu,", "Fri,", "Sat,", "Sun,"].contains(&fields[0])
    {
        return None;
    }
    let day = fields[1].parse::<u32>().ok()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|month| *month == fields[2])? as u32
        + 1;
    let year = fields[3].parse::<u32>().ok()?;
    if !(1970..=9999).contains(&year) || fields[3].len() != 4 {
        return None;
    }
    let time: Vec<_> = fields[4].split(':').collect();
    if time.len() != 3 || time.iter().any(|value| value.len() != 2) {
        return None;
    }
    let hour = time[0].parse::<u32>().ok()?;
    let minute = time[1].parse::<u32>().ok()?;
    let second = time[2].parse::<u32>().ok()?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let leap = |year: u32| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let days_per_month = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day == 0 || day > days_per_month[(month - 1) as usize] {
        return None;
    }
    let years = year - 1970;
    let prior_leaps = |year: u32| year / 4 - year / 100 + year / 400;
    let days = u64::from(years) * 365
        + u64::from(prior_leaps(year - 1) - prior_leaps(1969))
        + u64::from(days_per_month[..(month - 1) as usize].iter().sum::<u32>() + day - 1);
    Some((days * 86400 + u64::from(hour * 3600 + minute * 60 + second)).max(now_unix))
}

fn invalid() -> AuthError {
    AuthError::new(AuthErrorKind::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // This projection retains only fields actually observed in the error
    // response. No confirmed/logged-in response fixture exists in this suite.
    const OBSERVED_CODE_7: &[u8] = br#"{"message":"error","data":{"error_code":7,"description":"Maximum number of attempts reached. Try again later.","captcha":""}}"#;

    fn now() -> AuthTime {
        AuthTime {
            unix_seconds: 1_795_910_000,
            monotonic_millis: 10_000,
        }
    }
    fn nonce() -> Secret {
        Secret::new("test_nonce_for_local_binding_32_bytes".into()).unwrap()
    }

    /// Redacted reconstruction of the observed INIT schema, not a verified
    /// account login. All credential/link fields are replaced together, retaining
    /// the token relation. No unobserved successful poll state is fabricated.
    fn redacted_init() -> Vec<u8> {
        serde_json::to_vec(&json!({"message":"success","data":{
            "token":"REDACTED_QR_TOKEN",
            "qrcode_index_url":"https://www.tiktok.com/passport/web/scan_index/?aid=1459&token=REDACTED_QR_TOKEN&next_url=https%3A%2F%2Fwww.tiktok.com&qr_source_aid=1459&append_common_params=1&hide_nav_bar=1",
            "expire_time":1795910454u64,
            "ttwid_migration_ticket":"REDACTED_MIGRATION_TICKET",
            "qrcode":"REDACTED_OPAQUE_SERVER_QR_PAYLOAD"
        }})).unwrap()
    }

    #[test]
    fn observed_rate_limit_is_terminal_and_not_captcha_or_success() {
        let error = parse_qr_poll(OBSERVED_CODE_7, 200, Some("120"), now(), &nonce()).unwrap_err();
        assert_eq!(error.kind, AuthErrorKind::RateLimited);
        assert_eq!(error.server_code, Some(7));
        assert_eq!(error.retry_at_unix, Some(now().unix_seconds + 120));
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let mut flow = QrFlow::begin(init, nonce(), now()).unwrap();
        let poll_time = AuthTime {
            monotonic_millis: 12_000,
            ..now()
        };
        flow.poll_requests(&[AuthHost::Global], &AuthContext::default(), poll_time)
            .unwrap();
        assert!(flow.complete_poll(&[Err(error)], poll_time).is_err());
        assert_eq!(flow.state(), &QrState::Stopped(AuthErrorKind::RateLimited));
        let later = AuthTime {
            unix_seconds: now().unix_seconds + 121,
            monotonic_millis: 200_000,
        };
        assert!(
            flow.poll_requests(&[AuthHost::Europe], &AuthContext::default(), later)
                .is_err()
        );
    }

    #[test]
    fn bind_nonce_to_server_link_without_reusing_the_old_qr_image() {
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let original = init.scan_url.expose().to_string();
        let flow = QrFlow::begin(init, nonce(), now()).unwrap();
        assert_ne!(flow.scan_url().expose().as_str(), original);
        let next = one_query(flow.scan_url().expose(), "next_url")
            .unwrap()
            .unwrap();
        let next = Url::parse(&next).unwrap();
        assert_eq!(
            one_query(&next, "client_secret").unwrap().as_deref(),
            Some(nonce().expose())
        );
        assert_eq!(
            one_query(flow.scan_url().expose(), "token")
                .unwrap()
                .as_deref(),
            Some("REDACTED_QR_TOKEN")
        );
        assert!(!format!("{flow:?}").contains("REDACTED_QR_TOKEN"));
        assert!(!format!("{flow:?}").contains(nonce().expose()));
        assert_eq!(flow.state(), &QrState::AwaitingScan);
    }

    #[test]
    fn unknown_confirmation_without_bound_nonce_never_authenticates() {
        for data in [
            br#"{"message":"success","data":{}}"#.as_slice(),
            br#"{"message":"success","data":{"status":"unverified_future_status"}}"#,
        ] {
            let result = parse_qr_poll(data, 200, None, now(), &nonce());
            assert!(result.is_err() || matches!(result.unwrap().phase, QrPhase::Unknown));
        }
        // An adversarial server envelope is a negative validation case, not a
        // claimed real successful-authentication fixture.
        let data = br#"{"message":"success","data":{"status":"confirmed"}}"#;
        assert_eq!(
            parse_qr_poll(data, 200, None, now(), &nonce())
                .unwrap_err()
                .kind,
            AuthErrorKind::UnknownState
        );
        let data =
            br#"{"message":"success","data":{"status":"confirmed","client_secret":"wrong"}}"#;
        assert_eq!(
            parse_qr_poll(data, 200, None, now(), &nonce())
                .unwrap_err()
                .kind,
            AuthErrorKind::StateMismatch
        );
    }

    #[test]
    fn terminal_qr_phases_stop_further_regional_requests() {
        for phase in [QrPhase::AwaitingScan, QrPhase::Scanned] {
            assert!(!phase.ends_poll_batch());
        }
        for phase in [
            QrPhase::Refused,
            QrPhase::Expired,
            QrPhase::Unknown,
            QrPhase::ConfirmationReported,
        ] {
            assert!(phase.ends_poll_batch());
        }
    }

    #[test]
    fn refusal_expiry_and_unknown_override_confirmation_and_transient_retry() {
        // Adversarial internal state-machine inputs, not observed successful
        // login fixtures. Even a nonce-bound confirmation must lose to a
        // terminal refusal/expiry/unknown observation in either batch order.
        for (phase, expected) in [
            (QrPhase::Refused, QrState::Refused),
            (QrPhase::Expired, QrState::Expired),
            (QrPhase::Unknown, QrState::Unknown),
        ] {
            for transient_peer in [false, true] {
                for terminal_first in [false, true] {
                    let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
                    let mut flow = QrFlow::begin(init, nonce(), now()).unwrap();
                    let at = AuthTime {
                        monotonic_millis: 12_000,
                        ..now()
                    };
                    flow.poll_requests(
                        &[AuthHost::Global, AuthHost::Europe],
                        &AuthContext::default(),
                        at,
                    )
                    .unwrap();
                    let terminal = Ok(QrObservation {
                        phase,
                        confirmation_binding: None,
                    });
                    let peer = if transient_peer {
                        Err(AuthError::new(AuthErrorKind::ServerUnavailable))
                    } else {
                        Ok(QrObservation {
                            phase: QrPhase::ConfirmationReported,
                            confirmation_binding: Some(nonce()),
                        })
                    };
                    let batch = if terminal_first {
                        [terminal, peer]
                    } else {
                        [peer, terminal]
                    };
                    flow.complete_poll(&batch, at).unwrap();
                    assert_eq!(flow.state(), &expected);
                    assert!(
                        flow.auth_broadcast_requests(&[AuthHost::Global], &AuthContext::default())
                            .is_err()
                    );
                    let later = AuthTime {
                        monotonic_millis: 120_000,
                        ..now()
                    };
                    assert!(
                        flow.poll_requests(&[AuthHost::Europe], &AuthContext::default(), later)
                            .is_err()
                    );
                    assert!(flow.transport_failure(later).is_err());
                }
            }
        }
    }

    #[test]
    fn encoded_url_and_redirect_checks_prevent_secret_exfiltration() {
        let mut data: Value = serde_json::from_slice(&redacted_init()).unwrap();
        for url in [
            "https://www.tiktok.com.evil.test/passport/web/scan_index/?token=REDACTED_QR_TOKEN",
            "https://www.tiktok.com/passport/web/scan_index/?token=REDACTED_QR_TOKEN&next_url=https%3A%2F%2Fevil.test",
            "https://www.tiktok.com/passport/web/scan_index/?token=REDACTED_QR_TOKEN&token=OTHER&next_url=https%3A%2F%2Fwww.tiktok.com",
        ] {
            data["data"]["qrcode_index_url"] = json!(url);
            assert!(parse_qr_init(&serde_json::to_vec(&data).unwrap(), 200, None, now()).is_err());
        }
        let request = qr_init_request(&AuthContext::default()).unwrap();
        let mut redirect = request.url.expose().clone();
        redirect.set_host(Some("login-eu.www.tiktok.com")).unwrap();
        assert!(validate_redirect(&request, redirect.as_str(), 307).is_ok());
        redirect
            .set_host(Some("login-eu.www.tiktok.com.evil.test"))
            .unwrap();
        assert!(validate_redirect(&request, redirect.as_str(), 307).is_err());
        assert_eq!(decode_component("a%2Fb%2Bc+d").unwrap(), "a/b+c+d");
        assert!(decode_component("%Q0").is_err());
    }

    #[test]
    fn expiry_cannot_be_extended_by_rolling_back_the_wall_clock() {
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let mut flow = QrFlow::begin(init, nonce(), now()).unwrap();
        let future = AuthTime {
            unix_seconds: now().unix_seconds - 1000,
            monotonic_millis: 500_000,
        };
        flow.tick(future).unwrap();
        assert_eq!(flow.state(), &QrState::Expired);
    }

    #[test]
    fn transient_backoff_is_bounded_and_does_not_replace_rate_limits() {
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let mut flow = QrFlow::begin(init, nonce(), now()).unwrap();
        for (index, expected_delay) in [4_000, 8_000, 16_000].into_iter().enumerate() {
            let at = AuthTime {
                monotonic_millis: 20_000 + index as u64 * 20_000,
                ..now()
            };
            flow.transport_failure(at).unwrap();
            assert_eq!(
                flow.next_poll_monotonic(),
                at.monotonic_millis + expected_delay
            );
        }
        assert!(
            flow.transport_failure(AuthTime {
                monotonic_millis: 90_000,
                ..now()
            })
            .is_err()
        );
        assert_eq!(
            flow.state(),
            &QrState::Stopped(AuthErrorKind::ServerUnavailable)
        );
    }

    #[test]
    fn retry_after_accepts_real_http_dates_and_rejects_invalid_dates() {
        assert_eq!(parse_retry_after("120", 1000), Some(1120));
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:49:37 GMT", 0),
            Some(784111777)
        );
        for value in [
            "-1",
            "1.5",
            "Sun, 31 Feb 2026 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:49:37 GMT",
            "18446744073709551616",
        ] {
            assert_eq!(parse_retry_after(value, 0), None);
        }
    }

    #[test]
    fn malformed_or_http_failure_envelopes_never_become_a_ready_qr() {
        for source in [b"".as_slice(), b"{}", b"[]", b"{\"message\":\"success\"}"] {
            assert!(parse_qr_init(source, 200, None, now()).is_err());
        }
        assert_eq!(
            parse_qr_init(&redacted_init(), 429, None, now())
                .unwrap_err()
                .kind,
            AuthErrorKind::RateLimited
        );
        assert_eq!(
            parse_qr_init(&vec![0; MAX_AUTH_RESPONSE_BYTES + 1], 200, None, now())
                .unwrap_err()
                .kind,
            AuthErrorKind::TooLarge
        );
        assert!(Secret::new("header\r\ninjection".into()).is_err());
    }

    #[test]
    fn builders_distinguish_public_login_protocol_from_oauth_and_mutations() {
        let context = AuthContext::default();
        let init = qr_init_request(&context).unwrap();
        assert_eq!(init.method, AuthMethod::Get);
        assert_eq!(init.url.expose().path(), QR_PATH);
        assert_eq!(init.csrf, CsrfRequirement::OwnSessionCookie);
        let refresh = session_request(&context, true).unwrap();
        assert!(
            refresh
                .fixed_headers
                .contains(&("x-tt-passport-force-refresh-cookie", "1"))
        );
        let logout = logout_request(AuthHost::Europe, &context).unwrap();
        assert_eq!(logout.method, AuthMethod::Post);
        assert_eq!(logout.url.expose().path(), LOGOUT_PATH);
        assert!(logout.form.is_empty());
        assert!(validate_redirect(&logout, logout.url.expose().as_str(), 302).is_err());
    }

    #[test]
    fn account_schema_fails_closed_without_identity_or_on_expiry() {
        // Negative/malformed candidates only; there is no captured signed-in
        // account response and this test does not fabricate one as evidence.
        for data in [
            json!({}),
            json!({"user_id_str":"0"}),
            json!({"user_id_str":"001"}),
            json!({"user_id_str":"18446744073709551616"}),
            json!({"user_id_str":"123", "user_id":124}),
            json!({"user_id_str":"123", "username":"bad\r\nheader"}),
            json!({"user_id_str":"123", "captcha":"required"}),
        ] {
            let bytes = serde_json::to_vec(&json!({"message":"success", "data":data})).unwrap();
            assert!(parse_account_info(&bytes, 200, None, now()).is_err());
        }
        // Expired shape reported by the OpenTok author's live observation;
        // it is not a RustTok account login or logout test.
        let expired = br#"{"data":{"description":"session expired, please sign in again","error_code":13,"name":"session_expired"},"message":"error"}"#;
        assert_eq!(
            parse_account_info(expired, 200, None, now())
                .unwrap_err()
                .kind,
            AuthErrorKind::SessionExpired
        );
        assert!(parse_logout_response(expired, 200, None, now()).is_err());
    }

    #[test]
    fn retry_after_on_service_failure_is_a_minimum_wait_not_a_hint() {
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let mut flow = QrFlow::begin(init, nonce(), now()).unwrap();
        let at = AuthTime {
            monotonic_millis: 12_000,
            ..now()
        };
        flow.poll_requests(&[AuthHost::Global], &AuthContext::default(), at)
            .unwrap();
        let error = parse_qr_poll(b"", 503, Some("120"), at, &nonce()).unwrap_err();
        flow.complete_poll(&[Err(error)], at).unwrap();
        assert_eq!(flow.next_poll_monotonic(), at.monotonic_millis + 120_000);
        assert_eq!(parse_retry_after(&" ".repeat(129), 0), None);
        assert_eq!(parse_retry_after("1\r\n", 0), None);
    }

    #[test]
    fn broadcast_is_unavailable_before_nonce_bound_confirmation() {
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let flow = QrFlow::begin(init, nonce(), now()).unwrap();
        assert!(
            flow.auth_broadcast_requests(&[AuthHost::Global], &AuthContext::default())
                .is_err()
        );
        let context = AuthContext {
            guest_device_id: Some(Secret::new("not-a-server-device-id".into()).unwrap()),
            ..AuthContext::default()
        };
        assert!(qr_init_request(&context).is_err());
    }

    #[test]
    fn observed_login_bootstrap_app_type_is_bound_into_the_local_qr() {
        // Redacted projection of the preserved public login page. Its appType
        // and three origins are actual values; the own guest wid is omitted.
        let page = br#"<script id="SIGI_STATE" type="application/json">{"AppContext":{"appContext":{"appType":"m"}},"LoginContextModule":{"ttpConfig":{"open":true,"syncSeverList":[{"domain":"https://web-sg.tiktok.com","name":"global"},{"domain":"https://login-us.www.tiktok.com","name":"ttp"},{"domain":"https://login-eu.www.tiktok.com","name":"gcp"}]}}}</script>"#;
        let bootstrap = parse_login_page(page).unwrap();
        assert_eq!(bootstrap.app_type, "m");
        assert!(bootstrap.csrf_token.is_none());
        assert_eq!(
            bootstrap.poll_hosts,
            [AuthHost::Global, AuthHost::UnitedStates, AuthHost::Europe]
        );
        let init = parse_qr_init(&redacted_init(), 200, None, now()).unwrap();
        let flow = QrFlow::begin_for_app(init, nonce(), &bootstrap.app_type, now()).unwrap();
        assert_eq!(
            one_query(flow.scan_url().expose(), "app_type")
                .unwrap()
                .as_deref(),
            Some("m")
        );
    }

    #[test]
    fn optional_frontend_csrf_is_not_invented_or_printed() {
        let context = AuthContext::default();
        assert!(qr_init_request(&context).unwrap().csrf_override.is_none());
        let context = AuthContext {
            csrf_token: Some(Secret::new("SYNTHETIC_HEADER_VALIDATION_ONLY".into()).unwrap()),
            ..AuthContext::default()
        };
        let request = qr_init_request(&context).unwrap();
        assert!(request.csrf_override.is_some());
        assert!(!format!("{request:?}").contains("SYNTHETIC_HEADER_VALIDATION_ONLY"));
        for bad in ["token with spaces", "nonascii-ł"] {
            let context = AuthContext {
                csrf_token: Some(Secret::new(bad.into()).unwrap()),
                ..AuthContext::default()
            };
            assert!(qr_init_request(&context).is_err());
        }
    }
}
