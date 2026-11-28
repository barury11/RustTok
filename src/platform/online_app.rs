//! Online mode orchestration. Account data stays in the official web surface.

#[cfg(feature = "online")]
use super::webview::{BrowserEvent, BrowserSnapshot};
use super::*;

#[cfg(feature = "online")]
#[derive(Default)]
pub(super) struct OnlineSmoke {
    phase: u8,
    cycles: u8,
    document_since: Option<Instant>,
    probe: Option<serde_json::Value>,
    runtime_version: String,
    captured: bool,
    last_observation: Option<String>,
}

impl Application {
    #[cfg(feature = "online")]
    fn browser_bounds(&self) -> RECT {
        let rect = self.layout().online_content;
        RECT {
            left: (rect.left * self.scale).round() as i32,
            top: (rect.top * self.scale).round() as i32,
            right: (rect.right * self.scale).round() as i32,
            bottom: (rect.bottom * self.scale).round() as i32,
        }
    }

    pub(super) fn open_online(&mut self, page: OnlinePage, url: String) -> Result<()> {
        let url = crate::online::validate_navigation_url(&url).map_err(fail)?;
        self.cancel_slider_drag();
        self.player.pause()?;
        // Do not resume a local movie automatically after leaving a feed.
        self.wants_play = false;
        self.worker.cancel();
        self.import_generation = None;
        self.cache_generation = None;
        self.view.has_video = false;
        self.view.is_loading = false;
        self.view.hovered = None;
        self.view.focused = Some(UiAction::OpenOnline(page));
        self.view.online = Some(OnlineView::starting(page, url.clone()));
        self.view.status = "TikTok online • oficjalna strona • osobna sesja konta".into();
        self.view_dirty = true;
        self.dirty = true;
        self.update_timer();

        if self.options.smoke_online_fallback {
            self.online_failed(
                "Test planu B: panel jest niedostępny. Możesz ponowić próbę lub otworzyć TikToka w przeglądarce.".into(),
                true,
            );
            return Ok(());
        }
        #[cfg(feature = "online")]
        {
            if let Some(browser) = &self.browser {
                if let Err(error) = browser.navigate(&url) {
                    self.online_failed(format!("Nawigacja nie powiodła się: {error}"), false);
                    return Ok(());
                }
            } else {
                // A diagnostic profile intentionally exercises non-ASCII paths.
                let profile = self.data_root.join(if self.options.smoke {
                    "WebView2 sesja żółć"
                } else {
                    "WebView2"
                });
                if let Err(error) = std::fs::create_dir_all(&profile) {
                    self.online_failed(format!("Nie można zapisać profilu panelu: {error}"), false);
                    return Ok(());
                }
                let browser = if self.options.smoke_online || self.options.smoke_online_site {
                    BrowserHost::new_diagnostic(self.hwnd, &profile, self.browser_bounds())
                } else {
                    BrowserHost::new(self.hwnd, &profile, &url, self.browser_bounds())
                };
                match browser {
                    Ok(browser) => self.browser = Some(browser),
                    Err(error) => {
                        self.online_failed(format!("Nie można otworzyć panelu: {error}"), false);
                        return Ok(());
                    }
                }
            }
            // Timeout checking is only active while starting/loading. The
            // browser delivers events; there is no native polling loop at idle.
            self.sync_online()?;
        }
        #[cfg(not(feature = "online"))]
        self.online_failed(
            "Ta wersja zawiera natywny odtwarzacz bez WebView2. Otwórz TikToka w przeglądarce lub użyj standardowej wersji RustTok.".into(),
            false,
        );
        Ok(())
    }

    pub(super) fn show_local(&mut self) -> Result<()> {
        if self.view.online.take().is_none() {
            return Ok(());
        }
        #[cfg(feature = "online")]
        {
            self.browser.take();
        }
        // SAFETY: This is our HWND and application-private timer.
        let _ = unsafe { KillTimer(Some(self.hwnd), BROWSER_TIMER) };
        self.view.hovered = None;
        self.view.focused = Some(UiAction::ShowAll);
        self.view.status =
            "Odtwarzacz lokalny • panel online zamknięty • sesja konta zachowana".into();
        self.view.is_loading = self.active_source && !self.player.is_ready();
        self.view_dirty = true;
        self.dirty = true;
        self.wants_play = false;
        self.player.pause()?;
        // SAFETY: Native navigation owns focus after its child controller closes.
        let _ = unsafe { SetFocus(Some(self.hwnd)) };
        self.update_timer();
        Ok(())
    }

    fn online_failed(&mut self, message: String, missing_runtime: bool) {
        if self.options.smoke {
            eprintln!("RustTok online state: {message}");
        }
        #[cfg(feature = "online")]
        {
            self.browser.take();
        }
        if let Some(online) = &mut self.view.online {
            online.status = if missing_runtime {
                OnlineStatus::RuntimeMissing
            } else {
                OnlineStatus::Failed
            };
            online.is_loading = false;
            online.message = message;
            online.can_go_back = false;
            online.can_go_forward = false;
        }
        // SAFETY: Owned window and private timer. A failed panel is not polled.
        let _ = unsafe { KillTimer(Some(self.hwnd), BROWSER_TIMER) };
        self.view.status =
            "Panel online niedostępny • użyj przycisku „Otwórz w przeglądarce”".into();
        self.view_dirty = true;
        self.dirty = true;
    }

    pub(super) fn resize_online(&mut self) -> Result<()> {
        #[cfg(feature = "online")]
        if let Some(browser) = &self.browser {
            let result = browser
                .resize(self.browser_bounds())
                .and_then(|()| browser.set_visible(!self.minimized && self.view.online.is_some()));
            if let Err(error) = result {
                self.online_failed(format!("Nie można odświeżyć panelu: {error}"), false);
            }
        }
        Ok(())
    }

    pub(super) fn online_action(&mut self, action: UiAction) -> Result<()> {
        match action {
            UiAction::OnlineExternal => {
                if let Some(view) = &self.view.online {
                    // OAuth state belongs to this web session. An external
                    // browser must start its own login on TikTok, not resume a
                    // provider callback created for the embedded profile.
                    let url =
                        crate::online::external_fallback_url(&view.url, view.page).map_err(fail)?;
                    open_external(self.hwnd, &url)?;
                    self.external_dispatched = true;
                    self.view.status = "Otworzono przeglądarkę. Jej sesja nie jest współdzielona z panelem RustTok.".into();
                }
            }
            UiAction::OnlineInstallRuntime => {
                open_external(self.hwnd, crate::online::WEBVIEW_RUNTIME_URL)?;
                self.view.status =
                    "Otworzono oficjalną stronę WebView2. Po instalacji wybierz „Ponów”.".into();
            }
            UiAction::OnlineRetry => {
                if let Some(view) = &self.view.online {
                    let page = view.page;
                    let url = view.url.clone();
                    #[cfg(feature = "online")]
                    {
                        self.browser.take();
                    }
                    self.open_online(page, url)?;
                }
            }
            _ =>
            {
                #[cfg(feature = "online")]
                if let Some(browser) = &self.browser {
                    let result = match action {
                        UiAction::OnlineBack => browser.back(),
                        UiAction::OnlineForward => browser.forward(),
                        UiAction::OnlineReload => browser.reload(),
                        UiAction::OnlineFocus => browser.focus(),
                        _ => Ok(()),
                    };
                    if let Err(error) = result {
                        self.online_failed(
                            format!("Operacja panelu nie powiodła się: {error}"),
                            false,
                        );
                    } else {
                        self.sync_online()?;
                    }
                }
            }
        }
        self.dirty = true;
        Ok(())
    }

    pub(super) fn online_key(
        &mut self,
        key: u32,
        ctrl: bool,
        shift: bool,
        repeated: bool,
    ) -> Result<()> {
        if repeated && key != 0x09 {
            return Ok(());
        }
        if ctrl {
            return match key {
                0x4f => self.action(UiAction::OpenFile),
                0x4c | 0x46 => self.action(UiAction::OnlineSearch),
                _ => Ok(()),
            };
        }
        match key {
            0x09 => {
                let actions = self.layout().focusable_actions_view(&self.view);
                if !actions.is_empty() {
                    let current = self
                        .view
                        .focused
                        .and_then(|a| actions.iter().position(|&b| a == b));
                    let next = if shift {
                        current
                            .map(|i| (i + actions.len() - 1) % actions.len())
                            .unwrap_or(actions.len() - 1)
                    } else {
                        current.map(|i| (i + 1) % actions.len()).unwrap_or(0)
                    };
                    self.view.focused = actions.get(next).copied();
                    self.dirty = true;
                }
            }
            0x0d | 0x20 => {
                if let Some(action) = self.view.focused {
                    self.action(action)?;
                }
            }
            0x74 => self.action(UiAction::OnlineReload)?,
            0x70 => self.action(UiAction::ShowHelp)?,
            _ => {}
        }
        Ok(())
    }

    #[cfg(feature = "online")]
    pub(super) fn sync_online(&mut self) -> Result<()> {
        let Some(browser) = &self.browser else {
            return Ok(());
        };
        let events = browser.drain_events();
        let snapshot = browser.snapshot();
        if self.options.smoke_online || self.options.smoke_online_site {
            let compact = |value: &str| value.chars().take(160).collect::<String>();
            let observation = format!(
                "phase={} cycle={} ready={} loading={} title={:?} source={:?} requested={:?} error={:?}",
                self.online_smoke.phase,
                self.online_smoke.cycles,
                snapshot.ready,
                snapshot.loading,
                snapshot.title,
                compact(&snapshot.url),
                compact(&snapshot.requested_url),
                snapshot.error
            );
            if self.online_smoke.last_observation.as_ref() != Some(&observation) {
                eprintln!("RustTok online diagnostic: {observation}");
                self.online_smoke.last_observation = Some(observation);
            }
        }
        if let Some(message) = snapshot.error.clone() {
            if self.options.smoke && !self.options.smoke_online_fallback {
                return Err(fail(message));
            }
            if let Some(view) = &mut self.view.online
                && let Ok(target) = crate::online::validate_navigation_url(&snapshot.requested_url)
            {
                view.url = target;
            }
            self.online_failed(message, snapshot.missing_runtime);
            return Ok(());
        }
        if let Some(view) = &mut self.view.online {
            view.status = if snapshot.ready {
                OnlineStatus::Ready
            } else {
                OnlineStatus::Starting
            };
            view.is_loading = snapshot.loading;
            // about:blank is reserved for internal diagnostic pages only.
            if let Ok(url) = crate::online::validate_navigation_url(&snapshot.url) {
                view.url = url;
            }
            view.can_go_back = snapshot.can_go_back;
            view.can_go_forward = snapshot.can_go_forward;
            view.message = if snapshot.loading {
                "Wczytywanie oficjalnej strony…".into()
            } else {
                "Funkcje konta obsługuje oficjalny TikTok. F6 wraca do nawigacji RustTok.".into()
            };
        }
        // SAFETY: Only our window/private timer is touched. No timer while idle.
        unsafe {
            if !snapshot.ready || snapshot.loading {
                if SetTimer(Some(self.hwnd), BROWSER_TIMER, 500, None) == 0 {
                    return Err(Error::from_thread());
                }
            } else {
                let _ = KillTimer(Some(self.hwnd), BROWSER_TIMER);
            }
        }
        self.advance_online_smoke(&snapshot)?;
        for event in events {
            match event {
                BrowserEvent::FocusLeaving { backwards } => {
                    // SAFETY: Browser yielded focus back to its live parent HWND.
                    let _ = unsafe { SetFocus(Some(self.hwnd)) };
                    let actions = self.layout().focusable_actions_view(&self.view);
                    self.view.focused = actions
                        .iter()
                        .position(|&a| a == UiAction::OnlineFocus)
                        .and_then(|i| {
                            if backwards {
                                i.checked_sub(1)
                            } else {
                                Some(i + 1)
                            }
                        })
                        .and_then(|i| actions.get(i).copied())
                        .or(Some(UiAction::ShowLocal));
                }
                BrowserEvent::Notice(message) => {
                    if self.options.smoke {
                        eprintln!("RustTok online diagnostic notice: {message}");
                    }
                    self.view.status = message;
                }
                BrowserEvent::DiagnosticComplete(result) => self.diagnostic_complete(result)?,
                BrowserEvent::CaptureComplete(result) => {
                    result.map_err(fail)?;
                    self.online_smoke.captured = true;
                    self.online_smoke.phase = 4;
                }
            }
        }
        self.view_dirty = true;
        self.dirty = true;
        Ok(())
    }

    pub(super) fn tick_online(&mut self) -> Result<()> {
        if self.smoke_finished_at.is_some() {
            self.dirty = true;
            return Ok(());
        }
        if self.options.smoke
            && self.options.online
            && !self.options.smoke_online_fallback
            && let Some(view) = &self.view.online
            && matches!(
                view.status,
                OnlineStatus::Failed | OnlineStatus::RuntimeMissing
            )
        {
            return Err(fail(&view.message));
        }
        #[cfg(feature = "online")]
        if let Some(browser) = &self.browser {
            browser.check_timeout();
            self.sync_online()?;
        }
        if self.options.smoke_online_fallback {
            self.dirty = true;
        }
        Ok(())
    }

    pub(super) fn smoke_timeout_message(&self) -> String {
        let mut message =
            "Test uruchomienia przekroczył limit czasu bez oczekiwanego wyniku.".to_owned();
        if let Some(view) = &self.view.online {
            message.push_str(&format!(
                " Stan panelu: {:?}; {}.",
                view.status, view.message
            ));
        }
        #[cfg(feature = "online")]
        if let Some(observation) = &self.online_smoke.last_observation {
            message.push_str(observation);
        }
        message
    }

    #[cfg(feature = "online")]
    fn advance_online_smoke(&mut self, snapshot: &BrowserSnapshot) -> Result<()> {
        if !(self.options.smoke_online || self.options.smoke_online_site) {
            return Ok(());
        }
        let Some(browser) = &self.browser else {
            return Ok(());
        };
        self.online_smoke
            .runtime_version
            .clone_from(&snapshot.runtime_version);
        if self.online_smoke.phase == 0 && snapshot.ready {
            self.online_smoke.phase = 1;
            if self.options.smoke_online_site {
                browser.navigate(OnlinePage::ForYou.url())?;
            } else {
                browser.navigate_test_page()?;
            }
        } else if self.online_smoke.phase == 1 && snapshot.ready && !snapshot.loading {
            if self.options.smoke_online_site && snapshot.url.starts_with("https://") {
                let since = self
                    .online_smoke
                    .document_since
                    .get_or_insert_with(Instant::now);
                // Give ordinary site scripts time to render; no account actions.
                if since.elapsed() >= Duration::from_secs(8) {
                    self.online_smoke.phase = 2;
                    browser.run_public_page_probe()?;
                }
            } else if !self.options.smoke_online_site && snapshot.title == "RustTok WebView2 smoke"
            {
                self.online_smoke.phase = 2;
                browser.run_diagnostic_probe()?;
            }
        }
        Ok(())
    }

    #[cfg(feature = "online")]
    fn diagnostic_complete(&mut self, result: std::result::Result<String, String>) -> Result<()> {
        if !(self.options.smoke_online || self.options.smoke_online_site) {
            return Ok(());
        }
        let value: serde_json::Value =
            serde_json::from_str(&result.map_err(fail)?).map_err(|e| fail(e.to_string()))?;
        if self.options.smoke_online && value.get("passed").and_then(|v| v.as_bool()) != Some(true)
        {
            return Err(fail(format!("Test strony WebView2 nie przeszedł: {value}")));
        }
        self.online_smoke.probe = Some(value);
        if self.options.smoke_online && self.online_smoke.cycles == 0 {
            // Exercise visibility, resize and real destruction/recreation with
            // the same isolated Unicode profile; no fixture-only mock host.
            if let Some(browser) = &self.browser {
                browser.set_visible(false)?;
                let mut smaller = self.browser_bounds();
                smaller.right -= 40;
                smaller.bottom -= 30;
                browser.resize(smaller)?;
                browser.resize(self.browser_bounds())?;
                browser.set_visible(true)?;
            }
            self.show_local()?;
            if self.browser.is_some() || self.view.online.is_some() || !self.player.is_paused() {
                return Err(fail("Powrót do trybu lokalnego nie zamknął panelu."));
            }
            self.online_smoke.cycles = 1;
            self.online_smoke.phase = 0;
            self.open_online(OnlinePage::ForYou, OnlinePage::ForYou.url().into())?;
        } else {
            self.online_smoke.phase = 3;
            if let Some(path) = &self.options.browser_capture {
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent).map_err(|e| fail(e.to_string()))?;
                }
                self.browser
                    .as_ref()
                    .ok_or_else(|| fail("Brak panelu do zrzutu."))?
                    .capture_preview(path)?;
            } else {
                self.online_smoke.phase = 4;
            }
        }
        Ok(())
    }

    pub(super) fn finish_online_smoke(&mut self) -> Result<()> {
        if !self.options.smoke || !self.options.online {
            return Ok(());
        }
        if let Some(finished) = self.smoke_finished_at {
            self.closing = finished.elapsed() >= Duration::from_millis(self.options.smoke_hold_ms);
            return Ok(());
        }
        #[cfg(feature = "online")]
        let complete = self.options.smoke_online_fallback || self.online_smoke.phase >= 4;
        #[cfg(not(feature = "online"))]
        let complete = self.options.smoke_online_fallback;
        if !complete {
            return Ok(());
        }
        if self.options.smoke_online_external && !self.external_dispatched {
            self.online_action(UiAction::OnlineExternal)?;
        }
        // Capture the native chrome on the next actual render. The WebView PNG
        // is captured separately by its own compositor, never faked in D3D.
        if let Some(path) = self.options.screenshot.take() {
            self.renderer.request_capture(path);
            self.dirty = true;
            return Ok(());
        }
        if self.options.smoke_online_fallback {
            let online = self
                .view
                .online
                .as_ref()
                .ok_or_else(|| fail("Brak ekranu awarii."))?;
            if !matches!(
                online.status,
                OnlineStatus::Failed | OnlineStatus::RuntimeMissing
            ) {
                return Err(fail("Plan B nie wyświetla stanu awarii."));
            }
            crate::online::validate_external_url(&online.url).map_err(fail)?;
            let actions = self.layout().focusable_actions_view(&self.view);
            for required in [
                UiAction::OnlineExternal,
                UiAction::OnlineRetry,
                UiAction::ShowLocal,
            ] {
                if !actions.contains(&required) {
                    return Err(fail("Brak przycisku odzyskiwania na ekranie awarii."));
                }
            }
        }
        let report = serde_json::json!({
            "passed": true,
            "kind": if self.options.smoke_online_fallback { "online_fallback" }
                else if self.options.smoke_online_site { "online_public_navigation" } else { "online_fixture" },
            "native_frames": self.frames,
            "architecture": std::env::consts::ARCH,
            "startup_to_first_present_ms": self.first_present_ms,
            "account_features_verified": false,
            "system_browser_dispatched": self.external_dispatched,
            "system_browser_page_verified": false,
            "isolated_profile": true,
        });
        #[cfg(feature = "online")]
        let report = {
            let mut report = report;
            report["runtime_version"] = self.online_smoke.runtime_version.clone().into();
            report["browser_capture_completed"] = self.online_smoke.captured.into();
            report["close_recreate_cycles"] = self.online_smoke.cycles.into();
            report["page_probe"] = self.online_smoke.probe.clone().unwrap_or_default();
            report
        };
        if let Some(path) = &self.options.report {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent).map_err(|e| fail(e.to_string()))?;
            }
            std::fs::write(
                path,
                serde_json::to_vec_pretty(&report).map_err(|e| fail(e.to_string()))?,
            )
            .map_err(|e| fail(e.to_string()))?;
        }
        self.smoke_finished_at = Some(Instant::now());
        self.closing = self.options.smoke_hold_ms == 0;
        Ok(())
    }
}

fn open_external(hwnd: HWND, address: &str) -> Result<()> {
    let address = crate::online::validate_external_url(address).map_err(fail)?;
    let address = wide(OsStr::new(&address));
    // SAFETY: HTTPS-only, validated, terminated URL; no command arguments or
    // shell command string. The user's registered browser handles the URL.
    let result = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            Some(hwnd),
            w!("open"),
            PCWSTR(address.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err(fail(
            "Windows nie mógł uruchomić domyślnej przeglądarki. Sprawdź jej ustawienie.",
        ));
    }
    Ok(())
}
