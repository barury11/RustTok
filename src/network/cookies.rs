//! Cookies issued to this client only. No browser-profile import is provided.
//! RFC6265 matching is delegated to cookie_store; a fixed service-domain gate
//! additionally rejects public-suffix and unrelated-domain cookie scope.

use crate::tiktok::{ImportError, is_tiktok_media_host, validate_media_url};
use cookie_store::{Cookie, CookieDomain, CookieStore};
use std::sync::{Arc, Mutex};
use url::Url;

const MAX_COOKIES: usize = 256;
const MAX_COOKIE_BYTES: usize = 8192;
const MAX_HEADER_BYTES: usize = 32 * 1024;
pub const MAX_SESSION_BYTES: usize = 256 * 1024;

#[derive(Default)]
struct SessionCookies {
    jar: CookieStore,
    epoch: u64,
}

#[derive(Clone, Default)]
pub struct CookieSession(Arc<Mutex<SessionCookies>>);

impl std::fmt::Debug for CookieSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CookieSession([redacted])")
    }
}

fn permitted_host(host: &str) -> bool {
    is_tiktok_media_host(host)
}

fn permitted_url(url: &Url) -> bool {
    validate_media_url(url.as_str()).is_ok()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(permitted_host)
}

fn permitted_cookie(cookie: &Cookie<'_>) -> bool {
    let Some(domain) = cookie.domain.as_cow() else {
        return false;
    };
    if !permitted_host(&domain)
        || cookie.name().is_empty()
        || cookie.name().len() > 256
        || cookie
            .name()
            .bytes()
            .any(|b| b <= 32 || b >= 127 || b"()<>@,;:\\\"/[]?={}".contains(&b))
        || cookie.value().len() > MAX_COOKIE_BYTES
        || cookie
            .value()
            .bytes()
            .any(|b| b < 32 || b == 127 || b == b';')
    {
        return false;
    }
    if cookie.name().starts_with("__Secure-") && cookie.secure() != Some(true) {
        return false;
    }
    if cookie.name().starts_with("__Host-")
        && (cookie.secure() != Some(true)
            || !matches!(cookie.domain, CookieDomain::HostOnly(_))
            || &*cookie.path != "/")
    {
        return false;
    }
    true
}

fn lock_error() -> ImportError {
    ImportError::Unavailable("Sesja HTTPS nie jest dostępna. Uruchom klienta ponownie.".into())
}

impl CookieSession {
    /// A Set-Cookie value from one response header, before following redirects.
    /// Invalid cookies are ignored as prescribed for user agents, never logged.
    pub fn receive(&self, origin: &Url, header: &str) -> Result<bool, ImportError> {
        self.receive_in_epoch(origin, header, self.epoch()?)
    }

    /// Bind an in-flight response to the session that started its request.
    /// Logout advances this epoch, so an older transfer cannot restore cookies.
    pub fn epoch(&self) -> Result<u64, ImportError> {
        Ok(self.0.lock().map_err(|_| lock_error())?.epoch)
    }

    pub fn receive_in_epoch(
        &self,
        origin: &Url,
        header: &str,
        epoch: u64,
    ) -> Result<bool, ImportError> {
        if !permitted_url(origin)
            || header.len() > MAX_COOKIE_BYTES
            || header.chars().any(|c| c == '\r' || c == '\n' || c == '\0')
        {
            return Ok(false);
        }
        let cookie = match Cookie::parse(header.to_owned(), origin) {
            Ok(cookie) if permitted_cookie(&cookie) => cookie,
            _ => return Ok(false),
        };
        let mut session = self.0.lock().map_err(|_| lock_error())?;
        if session.epoch != epoch {
            return Ok(false);
        }
        let jar = &mut session.jar;
        let domain = cookie.domain.as_cow().ok_or_else(lock_error)?;
        if !jar.contains_any(&domain, &cookie.path, cookie.name())
            && jar.iter_any().count() >= MAX_COOKIES
        {
            // Discard expired records before rejecting an over-budget addition.
            let live = jar
                .iter_unexpired()
                .cloned()
                .map(Ok::<_, std::convert::Infallible>);
            *jar = CookieStore::from_cookies(live, false).unwrap_or_else(|never| match never {});
            if jar.iter_any().count() >= MAX_COOKIES {
                return Ok(false);
            }
        }
        // Expiry/deletion responses are handled by CookieStore::insert.
        match jar.insert(cookie, origin) {
            Ok(_) | Err(cookie_store::CookieError::Expired) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    pub fn request_header(&self, target: &Url) -> Result<Option<String>, ImportError> {
        if !permitted_url(target) {
            return Ok(None);
        }
        let session = self.0.lock().map_err(|_| lock_error())?;
        let mut matched = session.jar.matches(target);
        // RFC6265: more specific paths precede less specific paths. Remaining
        // order is deterministic; no value is exposed through Debug or errors.
        matched.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then_with(|| a.name().cmp(b.name()))
        });
        let mut value = String::new();
        for cookie in matched {
            if !permitted_cookie(cookie) {
                continue;
            }
            if !value.is_empty() {
                value.push_str("; ");
            }
            value.push_str(cookie.name());
            value.push('=');
            value.push_str(cookie.value());
            if value.len() > MAX_HEADER_BYTES {
                return Err(ImportError::TooLarge);
            }
        }
        Ok((!value.is_empty()).then_some(value))
    }

    /// Used only for the server-issued CSRF value bound to the exact endpoint.
    pub fn value(&self, target: &Url, name: &str) -> Result<Option<String>, ImportError> {
        if !permitted_url(target) {
            return Ok(None);
        }
        let session = self.0.lock().map_err(|_| lock_error())?;
        let mut result = None;
        for (cookie_name, value) in session
            .jar
            .get_request_values(target)
            .filter(|(n, _)| *n == name)
        {
            let _ = cookie_name;
            if result.as_deref().is_some_and(|previous| previous != value) {
                return Err(ImportError::Unavailable(
                    "Niejednoznaczny kontekst CSRF serwera.".into(),
                ));
            }
            result = Some(value.to_owned());
        }
        Ok(result)
    }

    pub fn clear(&self) -> Result<(), ImportError> {
        let mut session = self.0.lock().map_err(|_| lock_error())?;
        session.epoch = session.epoch.checked_add(1).ok_or_else(lock_error)?;
        session.jar.clear();
        Ok(())
    }

    /// Only the DPAPI store consumes this private serialized form. Callers must
    /// never log it or expose an import/export UI for external browser sessions.
    #[cfg(any(windows, test))]
    pub(crate) fn serialize_for_dpapi(&self) -> Result<Vec<u8>, ImportError> {
        let session = self.0.lock().map_err(|_| lock_error())?;
        let live: Vec<_> = session
            .jar
            .iter_unexpired()
            .filter(|c| permitted_cookie(c))
            .collect();
        let bytes = serde_json::to_vec(&live)?;
        if bytes.len() > MAX_SESSION_BYTES {
            return Err(ImportError::TooLarge);
        }
        Ok(bytes)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn restore_from_dpapi(bytes: &[u8]) -> Result<Self, ImportError> {
        if bytes.len() > MAX_SESSION_BYTES {
            return Err(ImportError::TooLarge);
        }
        let restored: Vec<Cookie<'static>> = serde_json::from_slice(bytes)
            .map_err(|_| ImportError::Unavailable("Nieprawidłowy zapis sesji HTTPS.".into()))?;
        if restored.len() > MAX_COOKIES || restored.iter().any(|c| !permitted_cookie(c)) {
            return Err(ImportError::Unavailable(
                "Nieprawidłowy zakres zapisanej sesji HTTPS.".into(),
            ));
        }
        let jar = CookieStore::from_cookies(
            restored.into_iter().map(Ok::<_, std::convert::Infallible>),
            false,
        )
        .unwrap_or_else(|never| match never {});
        Ok(Self(Arc::new(Mutex::new(SessionCookies { jar, epoch: 0 }))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn url(path: &str) -> Url {
        Url::parse(path).unwrap()
    }

    #[test]
    fn domain_path_secure_scope_and_deletion_survive_own_session_round_trip() {
        let jar = CookieSession::default();
        let origin = url("https://www.tiktok.com/login");
        assert!(
            jar.receive(
                &origin,
                "sessionid=test-only; Domain=.tiktok.com; Path=/; Secure; HttpOnly"
            )
            .unwrap()
        );
        assert!(
            jar.receive(&origin, "csrf=test-csrf; Path=/passport/; Secure")
                .unwrap()
        );
        assert!(
            !jar.receive(&origin, "bad=value; Domain=com; Path=/")
                .unwrap()
        );
        assert!(
            !jar.receive(&origin, "bad=value; Domain=example.com; Path=/")
                .unwrap()
        );
        assert!(
            !jar.receive(
                &origin,
                "__Host-bad=value; Domain=tiktok.com; Path=/; Secure"
            )
            .unwrap()
        );
        assert!(
            jar.request_header(&url("https://www.tiktok.com/foryou"))
                .unwrap()
                .unwrap()
                .contains("sessionid=test-only")
        );
        assert!(
            !jar.request_header(&url("https://www.tiktok.com/foryou"))
                .unwrap()
                .unwrap()
                .contains("csrf=")
        );
        for forbidden in [
            "https://example.com/",
            "https://tiktok.com.evil.example/",
            "https://www.tiktok.com:444/",
            "http://www.tiktok.com/",
        ] {
            assert!(jar.request_header(&url(forbidden)).unwrap().is_none());
        }
        let restored =
            CookieSession::restore_from_dpapi(&jar.serialize_for_dpapi().unwrap()).unwrap();
        assert_eq!(
            restored.request_header(&origin).unwrap(),
            jar.request_header(&origin).unwrap()
        );
        assert!(
            restored
                .receive(
                    &origin,
                    "sessionid=deleted; Domain=tiktok.com; Path=/; Max-Age=0; Secure"
                )
                .unwrap()
        );
        assert!(restored.request_header(&origin).unwrap().is_none());
        assert!(!format!("{jar:?}").contains("test-only"));
    }

    #[test]
    fn poison_or_foreign_cookie_headers_do_not_become_request_headers() {
        let jar = CookieSession::default();
        let origin = url("https://www.tiktok.com/");
        assert!(!jar.receive(&origin, "a=b\r\nAuthorization: bad").unwrap());
        assert!(
            !jar.receive(&url("https://example.com/"), "a=b; Domain=tiktok.com")
                .unwrap()
        );
        assert!(!jar.receive(&origin, "__Secure-bad=b; Path=/").unwrap());
        assert!(jar.request_header(&origin).unwrap().is_none());
    }

    #[test]
    fn logout_rejects_cookies_from_an_in_flight_older_request() {
        let jar = CookieSession::default();
        let origin = url("https://www.tiktok.com/");
        let in_flight = jar.epoch().unwrap();
        assert!(
            jar.receive_in_epoch(&origin, "sessionid=old; Secure; Path=/", in_flight)
                .unwrap()
        );
        jar.clear().unwrap();
        assert!(
            !jar.receive_in_epoch(
                &origin,
                "sessionid=refreshed-old; Secure; Path=/",
                in_flight
            )
            .unwrap()
        );
        assert!(jar.request_header(&origin).unwrap().is_none());
        assert!(
            jar.receive(&origin, "sessionid=new; Secure; Path=/")
                .unwrap()
        );
        assert_eq!(
            jar.request_header(&origin).unwrap().as_deref(),
            Some("sessionid=new")
        );
    }
}
