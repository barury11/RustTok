//! Portable routing and URL boundaries for the official TikTok web client.
//!
//! Account operations stay inside the provider's own page and session. These
//! routes do not imply access to a private API or availability for every account.

use url::Url;

pub const TIKTOK_HOME: &str = "https://www.tiktok.com/";
pub const WEBVIEW_RUNTIME_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";
pub const MAX_URL_BYTES: usize = 8192;
pub const MAX_SEARCH_CHARS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnlinePage {
    ForYou,
    Following,
    Explore,
    Live,
    Messages,
    Studio,
    Login,
}

impl OnlinePage {
    pub const ALL: [Self; 7] = [
        Self::ForYou,
        Self::Following,
        Self::Explore,
        Self::Live,
        Self::Messages,
        Self::Studio,
        Self::Login,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ForYou => "Dla Ciebie",
            Self::Following => "Obserwowani",
            Self::Explore => "Odkrywaj",
            Self::Live => "LIVE",
            Self::Messages => "Wiadomości",
            Self::Studio => "Publikuj / Studio",
            Self::Login => "Zaloguj się",
        }
    }

    pub const fn url(self) -> &'static str {
        match self {
            Self::ForYou => "https://www.tiktok.com/foryou",
            Self::Following => "https://www.tiktok.com/following",
            Self::Explore => "https://www.tiktok.com/explore",
            Self::Live => "https://www.tiktok.com/live",
            Self::Messages => "https://www.tiktok.com/messages",
            Self::Studio => "https://www.tiktok.com/tiktokstudio/upload",
            Self::Login => "https://www.tiktok.com/login",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnlineStatus {
    Starting,
    Ready,
    Failed,
    RuntimeMissing,
}

#[derive(Clone, Debug)]
pub struct OnlineView {
    pub page: OnlinePage,
    /// Actual top-level page URL supplied by WebView2, never an invented origin.
    pub url: String,
    pub status: OnlineStatus,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_loading: bool,
    pub message: String,
}

impl OnlineView {
    pub fn starting(page: OnlinePage, url: String) -> Self {
        Self {
            page,
            url,
            status: OnlineStatus::Starting,
            can_go_back: false,
            can_go_forward: false,
            is_loading: true,
            message: "Uruchamianie oficjalnego TikToka…".into(),
        }
    }
}

/// The native host may open only ordinary HTTPS URLs. OAuth redirects can use
/// other HTTPS origins; the native chrome must always show the actual origin.
/// Subresources remain subject to WebView2's normal web security model.
pub fn validate_navigation_url(input: &str) -> Result<String, String> {
    if input.len() > MAX_URL_BYTES || input.chars().any(char::is_control) {
        return Err("Adres jest zbyt długi lub zawiera niedozwolone znaki.".into());
    }
    // Reject leading/trailing whitespace rather than allowing URL parsing to
    // silently repair an ambiguous address at the operating-system boundary.
    if input.trim() != input {
        return Err("Adres nie może zaczynać się ani kończyć białymi znakami.".into());
    }
    let url = Url::parse(input).map_err(|_| "Nieprawidłowy adres strony.".to_owned())?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err("RustTok otwiera strony tylko przez HTTPS.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Adres strony nie może zawierać danych logowania.".into());
    }
    Ok(url.into())
}

pub fn validate_external_url(input: &str) -> Result<String, String> {
    validate_navigation_url(input)
}

/// Account/OAuth session state cannot be moved into the system browser. Keep
/// ordinary TikTok content URLs, but restart at the requested TikTok section
/// when a provider login has navigated to a different site.
pub fn external_fallback_url(current: &str, page: OnlinePage) -> Result<String, String> {
    let current = validate_external_url(current)?;
    let parsed = Url::parse(&current).map_err(|_| "Nieprawidłowy adres strony.".to_owned())?;
    if parsed
        .host_str()
        .is_some_and(|host| host == "tiktok.com" || host.ends_with(".tiktok.com"))
    {
        Ok(current)
    } else {
        Ok(page.url().to_owned())
    }
}

pub fn search_url(query: &str) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Wpisz tekst do wyszukania.".into());
    }
    if query.chars().count() > MAX_SEARCH_CHARS || query.chars().any(char::is_control) {
        return Err(format!(
            "Wyszukiwanie może zawierać najwyżej {MAX_SEARCH_CHARS} znaków."
        ));
    }
    let mut url = Url::parse("https://www.tiktok.com/search")
        .map_err(|_| "Nieprawidłowa konfiguracja wyszukiwania.".to_owned())?;
    url.query_pairs_mut().append_pair("q", query);
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_stay_on_the_official_origin() {
        for page in OnlinePage::ALL {
            let address = validate_navigation_url(page.url()).unwrap();
            let url = Url::parse(&address).unwrap();
            assert_eq!(url.origin().ascii_serialization(), "https://www.tiktok.com");
            assert!(!page.label().is_empty());
        }
        assert!(validate_external_url(WEBVIEW_RUNTIME_URL).is_ok());
    }

    #[test]
    fn os_boundary_rejects_executable_or_ambiguous_urls() {
        for address in [
            "javascript:alert(1)",
            "file:///C:/Windows/System32/cmd.exe",
            "data:text/html,<script>alert(1)</script>",
            "ms-settings:privacy",
            "http://www.tiktok.com/",
            "https://user:secret@www.tiktok.com/",
            "https://user@www.tiktok.com/",
            "https://www.tiktok.com/\n",
            " https://www.tiktok.com/",
            "https://www.tik\ttok.com/",
            "https://www.tiktok.com/\0",
            "//www.tiktok.com/",
            "",
        ] {
            assert!(validate_navigation_url(address).is_err(), "{address:?}");
            assert!(validate_external_url(address).is_err(), "{address:?}");
        }
        assert!(
            validate_navigation_url(&format!(
                "https://www.tiktok.com/{}",
                "x".repeat(MAX_URL_BYTES)
            ))
            .is_err()
        );
    }

    #[test]
    fn oauth_https_and_profile_links_remain_navigable() {
        assert!(
            validate_navigation_url("https://accounts.google.com/o/oauth2/v2/auth?state=abc")
                .is_ok()
        );
        assert!(validate_navigation_url("https://www.tiktok.com/@example/video/123").is_ok());
    }

    #[test]
    fn browser_fallback_does_not_replay_embedded_oauth_state() {
        let provider = "https://accounts.google.com/o/oauth2/v2/auth?state=local-session";
        assert_eq!(
            external_fallback_url(provider, OnlinePage::Messages).unwrap(),
            OnlinePage::Messages.url()
        );
        let video = "https://www.tiktok.com/@example/video/123";
        assert_eq!(
            external_fallback_url(video, OnlinePage::ForYou).unwrap(),
            video
        );
        assert_eq!(
            external_fallback_url("https://tiktok.com.evil.example/", OnlinePage::Login).unwrap(),
            OnlinePage::Login.url()
        );
        assert!(external_fallback_url("file:///C:/Windows", OnlinePage::ForYou).is_err());
    }

    #[test]
    fn search_is_one_encoded_query_not_an_injected_route() {
        let input = "Zażółć gęślą & q=bad #tag + 音楽";
        let url = Url::parse(&search_url(input).unwrap()).unwrap();
        assert_eq!(url.path(), "/search");
        assert!(url.fragment().is_none());
        let pairs: Vec<_> = url.query_pairs().collect();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0, "q");
        assert_eq!(pairs[0].1, input);
        assert!(search_url(" \t ").is_err());
        assert!(search_url("line\nbreak").is_err());
        assert!(search_url(&"x".repeat(MAX_SEARCH_CHARS + 1)).is_err());
    }
}
