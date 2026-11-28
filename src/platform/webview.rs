//! One lazily created WebView2 controller on the application's STA thread.
//!
//! The official page owns its account session. No host object, cookie bridge,
//! injected production script, browser profile import, or private API is used.
//! Native callbacks retain only a weak state reference, never an `App` pointer.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    os::windows::ffi::OsStrExt,
    path::Path,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HWND, LPARAM, RECT, WPARAM},
        Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
        System::Com::{STGC_DEFAULT, STGM_CREATE, STGM_SHARE_EXCLUSIVE, STGM_WRITE},
        UI::{
            Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT},
            Shell::SHCreateStreamOnFileEx,
            WindowsAndMessaging::{PostMessageW, WM_APP},
        },
    },
    core::{BOOL, Error, Interface, PCWSTR, PWSTR, Result},
};

pub const WEBVIEW_MESSAGE: u32 = WM_APP + 10;
const CREATE_TIMEOUT: Duration = Duration::from_secs(30);
const NAVIGATION_TIMEOUT: Duration = Duration::from_secs(60);
const EVENT_LIMIT: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct BrowserSnapshot {
    pub ready: bool,
    pub loading: bool,
    /// Committed top-level source. A pending redirect never relabels old content.
    pub url: String,
    /// Latest allowed navigation target, also retained when navigation fails.
    pub requested_url: String,
    pub title: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub error: Option<String>,
    pub missing_runtime: bool,
    pub runtime_version: String,
}

#[derive(Debug)]
pub enum BrowserEvent {
    FocusLeaving { backwards: bool },
    Notice(String),
    DiagnosticComplete(std::result::Result<String, String>),
    CaptureComplete(std::result::Result<(), String>),
}

struct Shared {
    hwnd: HWND,
    alive: Cell<bool>,
    terminal: Cell<bool>,
    wake_pending: Cell<bool>,
    diagnostic: bool,
    fixture_navigation_pending: Cell<bool>,
    started: Instant,
    navigation_started: Cell<Option<Instant>>,
    navigation_id: Cell<u64>,
    timed_out_navigation: Cell<Option<u64>>,
    bounds: Cell<RECT>,
    visible: Cell<bool>,
    pending_url: RefCell<Option<String>>,
    snapshot: RefCell<BrowserSnapshot>,
    events: RefCell<VecDeque<BrowserEvent>>,
    environment: RefCell<Option<ICoreWebView2Environment>>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    core: RefCell<Option<ICoreWebView2>>,
}

impl Shared {
    fn wake(&self) {
        if self.alive.get() && !self.wake_pending.replace(true) {
            // SAFETY: this is a notification with no borrowed pointers. The
            // parent outlives BrowserHost, whose Drop disarms further posts.
            if unsafe { PostMessageW(Some(self.hwnd), WEBVIEW_MESSAGE, WPARAM(0), LPARAM(0)) }
                .is_err()
            {
                self.wake_pending.set(false);
            }
        }
    }

    fn event(&self, event: BrowserEvent) {
        {
            let mut events = self.events.borrow_mut();
            if events.len() == EVENT_LIMIT {
                events.pop_front();
            }
            events.push_back(event);
        }
        self.wake();
    }

    fn fail(&self, message: String, missing_runtime: bool, terminal: bool) {
        if terminal {
            self.terminal.set(true);
        }
        self.navigation_started.set(None);
        {
            let mut snapshot = self.snapshot.borrow_mut();
            snapshot.error = Some(message);
            snapshot.missing_runtime = missing_runtime;
            snapshot.loading = false;
            if terminal {
                snapshot.ready = false;
            }
        }
        self.wake();
    }

    fn close_controller(&self) {
        // Take COM references before calling COM: Close may dispatch events.
        let controller = self.controller.borrow_mut().take();
        let core = self.core.borrow_mut().take();
        let environment = self.environment.borrow_mut().take();
        if let Some(controller) = controller {
            // SAFETY: the interface belongs to this STA and has not been closed.
            let _ = unsafe { controller.Close() };
        }
        drop(core);
        drop(environment);
    }
}

fn live(weak: &Weak<Shared>) -> Option<Rc<Shared>> {
    weak.upgrade()
        .filter(|state| state.alive.get() && !state.terminal.get())
}

fn error(context: &str, failure: &Error) -> String {
    format!("{context} (0x{:08X}).", failure.code().0 as u32)
}

fn fail(context: &str) -> Error {
    Error::new(E_FAIL, context)
}

fn utf16(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn read_com_string(read: impl FnOnce(*mut PWSTR) -> Result<()>) -> Result<String> {
    let mut value = PWSTR::null();
    let result = read(&mut value);
    // WebView2 string getters allocate with CoTaskMemAlloc. Free even if a
    // failing getter supplied a buffer, and never retain its borrowed pointer.
    let text = take_pwstr(value);
    result.map(|()| text)
}

pub struct BrowserHost {
    shared: Rc<Shared>,
}

impl BrowserHost {
    /// Starts environment/controller creation and returns without pumping or
    /// blocking the Win32 message loop. Failures are exposed in `snapshot()`.
    pub fn new(hwnd: HWND, profile: &Path, initial_url: &str, bounds: RECT) -> Result<Self> {
        let url = crate::online::validate_navigation_url(initial_url)
            .map_err(|message| Error::new(E_INVALIDARG, message))?;
        Self::create(hwnd, profile, Some(url), bounds, false)
    }

    /// Diagnostic hosts use a caller-owned temporary profile and have no first
    /// network navigation. Production construction never enables script probes.
    pub fn new_diagnostic(hwnd: HWND, profile: &Path, bounds: RECT) -> Result<Self> {
        Self::create(hwnd, profile, None, bounds, true)
    }

    fn create(
        hwnd: HWND,
        profile: &Path,
        initial_url: Option<String>,
        bounds: RECT,
        diagnostic: bool,
    ) -> Result<Self> {
        let profile_wide: Vec<u16> = profile.as_os_str().encode_wide().chain(Some(0)).collect();
        if !profile.is_absolute() || profile_wide[..profile_wide.len() - 1].contains(&0) {
            return Err(Error::new(
                E_INVALIDARG,
                "Profil WebView2 musi mieć bezwzględną ścieżkę.",
            ));
        }
        let shared = Rc::new(Shared {
            hwnd,
            alive: Cell::new(true),
            terminal: Cell::new(false),
            wake_pending: Cell::new(false),
            diagnostic,
            fixture_navigation_pending: Cell::new(false),
            started: Instant::now(),
            navigation_started: Cell::new(None),
            navigation_id: Cell::new(0),
            timed_out_navigation: Cell::new(None),
            bounds: Cell::new(bounds),
            visible: Cell::new(true),
            pending_url: RefCell::new(initial_url.clone()),
            snapshot: RefCell::new(BrowserSnapshot {
                loading: true,
                url: "about:blank".to_owned(),
                requested_url: initial_url.unwrap_or_else(|| "about:blank".to_owned()),
                ..Default::default()
            }),
            events: RefCell::new(VecDeque::new()),
            environment: RefCell::new(None),
            controller: RefCell::new(None),
            core: RefCell::new(None),
        });
        let host = Self { shared };
        // SAFETY: loader call reads installation metadata and returns an owned
        // CoTaskMem string. No Edge process or browser profile is opened here.
        match read_com_string(|out| unsafe {
            GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), out)
        }) {
            Ok(version) => host.shared.snapshot.borrow_mut().runtime_version = version,
            Err(failure) => {
                let missing = failure.code().0 as u32 == 0x8007_0002;
                host.shared.fail(
                    if missing {
                        "Brak Microsoft Edge WebView2 Runtime. Zainstaluj go lub otwórz TikToka w przeglądarce.".to_owned()
                    } else {
                        error("Nie można odczytać instalacji WebView2", &failure)
                    },
                    missing,
                    true,
                );
                return Ok(host);
            }
        }

        let weak = Rc::downgrade(&host.shared);
        let completed = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                let Some(shared) = live(&weak) else {
                    return Ok(());
                };
                let environment = match result.and_then(|()| {
                    environment.ok_or_else(|| fail("WebView2 nie zwrócił środowiska."))
                }) {
                    Ok(environment) => environment,
                    Err(failure) => {
                        shared.fail(
                            error("Nie można uruchomić WebView2", &failure),
                            failure.code().0 as u32 == 0x8007_0002,
                            true,
                        );
                        return Ok(());
                    }
                };
                *shared.environment.borrow_mut() = Some(environment.clone());
                let weak_controller = Rc::downgrade(&shared);
                let completed = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |result, controller| {
                        let Some(shared) = live(&weak_controller) else {
                            if let Some(controller) = controller {
                                // SAFETY: late controller must not outlive a
                                // closed/retried host or attach to a reused HWND.
                                let _ = unsafe { controller.Close() };
                            }
                            return Ok(());
                        };
                        let controller = match result.and_then(|()| {
                            controller.ok_or_else(|| fail("WebView2 nie zwrócił kontrolki."))
                        }) {
                            Ok(controller) => controller,
                            Err(failure) => {
                                shared.fail(
                                    error("Nie można utworzyć panelu TikTok", &failure),
                                    false,
                                    true,
                                );
                                return Ok(());
                            }
                        };
                        if let Err(failure) = install_controller(&shared, &controller) {
                            // SAFETY: initialization failed before handing this
                            // controller to the application. Close it once here.
                            let _ = unsafe { controller.Close() };
                            shared.fail(
                                error("Nie można skonfigurować panelu TikTok", &failure),
                                false,
                                true,
                            );
                        }
                        Ok(())
                    },
                ));
                let creation =
                    // SAFETY: the parent and callback are valid on this STA; COM
                    // retains the callback until asynchronous creation completes.
                    unsafe { environment.CreateCoreWebView2Controller(shared.hwnd, &completed) };
                if let Err(failure) = creation {
                    shared.fail(
                        error("Nie można utworzyć panelu TikTok", &failure),
                        false,
                        true,
                    );
                }
                Ok(())
            },
        ));
        // SAFETY: profile buffer remains alive for this call; WebView2 copies
        // its arguments and retains the callback. Null uses installed Evergreen.
        if let Err(failure) = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(profile_wide.as_ptr()),
                None,
                &completed,
            )
        } {
            host.shared.fail(
                error("Nie można uruchomić WebView2", &failure),
                failure.code().0 as u32 == 0x8007_0002,
                true,
            );
        }
        Ok(host)
    }

    pub fn snapshot(&self) -> BrowserSnapshot {
        self.shared.snapshot.borrow().clone()
    }

    pub fn drain_events(&self) -> Vec<BrowserEvent> {
        self.shared.wake_pending.set(false);
        self.shared.events.borrow_mut().drain(..).collect()
    }

    pub fn navigate(&self, url: &str) -> Result<()> {
        let url = crate::online::validate_navigation_url(url)
            .map_err(|message| Error::new(E_INVALIDARG, message))?;
        if self.shared.terminal.get() {
            return Err(fail("Panel wymaga ponownego uruchomienia."));
        }
        self.shared.fixture_navigation_pending.set(false);
        let core = self.shared.core.borrow().clone();
        if let Some(core) = core {
            let wide = utf16(&url);
            // SAFETY: live COM object and temporary null-terminated URL buffer.
            unsafe { core.Navigate(PCWSTR(wide.as_ptr()))? };
        } else {
            *self.shared.pending_url.borrow_mut() = Some(url.clone());
        }
        {
            let mut snapshot = self.shared.snapshot.borrow_mut();
            snapshot.requested_url = url;
            snapshot.loading = true;
            snapshot.error = None;
        }
        self.shared.wake();
        Ok(())
    }

    pub fn resize(&self, bounds: RECT) -> Result<()> {
        self.shared.bounds.set(bounds);
        let controller = self.shared.controller.borrow().clone();
        if let Some(controller) = controller {
            // SAFETY: current client coordinates in physical pixels on this STA.
            unsafe {
                controller.SetBounds(bounds)?;
                controller.NotifyParentWindowPositionChanged()?;
            }
        }
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) -> Result<()> {
        self.shared.visible.set(visible);
        let controller = self.shared.controller.borrow().clone();
        if let Some(controller) = controller {
            // SAFETY: live STA controller. Dropping the host, rather than hiding
            // it, is required when switching to native playback to stop audio.
            unsafe { controller.SetIsVisible(visible)? };
        }
        Ok(())
    }

    fn core(&self) -> Result<ICoreWebView2> {
        if self.shared.terminal.get() {
            return Err(fail("Panel wymaga ponownego uruchomienia."));
        }
        self.shared
            .core
            .borrow()
            .clone()
            .ok_or_else(|| fail("Panel TikTok jeszcze nie jest gotowy."))
    }

    pub fn back(&self) -> Result<()> {
        let core = self.core()?;
        // SAFETY: live COM object on its original STA; WebView2 validates history.
        unsafe { core.GoBack() }
    }

    pub fn forward(&self) -> Result<()> {
        let core = self.core()?;
        // SAFETY: live COM object on its original STA; WebView2 validates history.
        unsafe { core.GoForward() }
    }

    pub fn reload(&self) -> Result<()> {
        let core = self.core()?;
        // SAFETY: live COM object on its original STA.
        unsafe { core.Reload() }
    }

    pub fn focus(&self) -> Result<()> {
        let controller = self
            .shared
            .controller
            .borrow()
            .clone()
            .ok_or_else(|| fail("Panel TikTok jeszcze nie jest gotowy."))?;
        // SAFETY: focus transfer belongs to the controller's own parent STA.
        unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) }
    }

    /// Called by the application's low-frequency status timer, not a spin loop.
    /// A failed host is retried only by an explicit user action/reconstruction.
    pub fn check_timeout(&self) -> bool {
        if self.shared.terminal.get() {
            return false;
        }
        if !self.shared.snapshot.borrow().ready && self.shared.started.elapsed() > CREATE_TIMEOUT {
            self.shared.fail("Uruchomienie WebView2 przekroczyło 30 s. Ponów próbę lub otwórz TikToka w przeglądarce.".to_owned(), false, true);
            self.shared.close_controller();
            return true;
        }
        if self
            .shared
            .navigation_started
            .get()
            .is_some_and(|time| time.elapsed() > NAVIGATION_TIMEOUT)
        {
            self.shared.navigation_started.set(None);
            self.shared
                .timed_out_navigation
                .set(Some(self.shared.navigation_id.get()));
            let core = self.shared.core.borrow().clone();
            if let Some(core) = core {
                // SAFETY: cancel the timed-out navigation on the owning STA.
                let _ = unsafe { core.Stop() };
            }
            self.shared.fail("Strona nie zakończyła ładowania w ciągu 60 s. Możesz odświeżyć ją lub przejść do przeglądarki.".to_owned(), false, false);
            return true;
        }
        false
    }

    pub fn navigate_test_page(&self) -> Result<()> {
        self.require_diagnostic()?;
        let html = utf16(DIAGNOSTIC_HTML);
        let core = self.core()?;
        // NavigateToString commits about:blank, but NavigationStarting can
        // carry a data:text/html URI containing the encoded supplied string.
        // Permit that one internal navigation only; never relax production or
        // public-page diagnostic navigation to arbitrary data URLs.
        self.shared.fixture_navigation_pending.set(true);
        self.shared.navigation_started.set(Some(Instant::now()));
        self.shared.snapshot.borrow_mut().loading = true;
        // SAFETY: fixed diagnostic HTML is not reachable from website messages.
        let result = unsafe { core.NavigateToString(PCWSTR(html.as_ptr())) };
        if result.is_err() {
            self.shared.fixture_navigation_pending.set(false);
            self.shared.navigation_started.set(None);
            self.shared.snapshot.borrow_mut().loading = false;
        }
        self.shared.wake();
        result
    }

    pub fn run_diagnostic_probe(&self) -> Result<()> {
        self.execute_diagnostic(DIAGNOSTIC_PROBE)
    }

    /// Reads public page structure only in an explicitly created diagnostic host.
    /// It does not inspect cookies, local storage, form values, or account tokens.
    pub fn run_public_page_probe(&self) -> Result<()> {
        self.execute_diagnostic(PUBLIC_PAGE_PROBE)
    }

    fn require_diagnostic(&self) -> Result<()> {
        if self.shared.diagnostic {
            Ok(())
        } else {
            Err(fail("Diagnostyka nie jest aktywna."))
        }
    }

    fn execute_diagnostic(&self, script: &str) -> Result<()> {
        self.require_diagnostic()?;
        let core = self.core()?;
        let weak = Rc::downgrade(&self.shared);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            if let Some(shared) = live(&weak) {
                shared.event(BrowserEvent::DiagnosticComplete(
                    result
                        .map(|()| json)
                        .map_err(|failure| error("Próba JavaScript nie powiodła się", &failure)),
                ));
            }
            Ok(())
        }));
        let wide = utf16(script);
        // SAFETY: fixed internal script; callback owns all captured values.
        unsafe { core.ExecuteScript(PCWSTR(wide.as_ptr()), &handler) }
    }

    pub fn capture_preview(&self, path: &Path) -> Result<()> {
        self.require_diagnostic()?;
        let core = self.core()?;
        let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if path_wide[..path_wide.len() - 1].contains(&0) {
            return Err(Error::new(E_INVALIDARG, "Nieprawidłowa ścieżka zrzutu."));
        }
        // SAFETY: valid filename buffer, create a fresh write-only diagnostic
        // stream. WebView2 retains the stream until completion; we retain it too.
        let stream = unsafe {
            SHCreateStreamOnFileEx(
                PCWSTR(path_wide.as_ptr()),
                STGM_WRITE.0 | STGM_CREATE.0 | STGM_SHARE_EXCLUSIVE.0,
                FILE_ATTRIBUTE_NORMAL.0,
                true,
                None,
            )?
        };
        let retained = stream.clone();
        let weak = Rc::downgrade(&self.shared);
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
            // SAFETY: flush a completed IStream on its owning STA before
            // notifying the application that the PNG can be read.
            let result = result.and_then(|()| unsafe { retained.Commit(STGC_DEFAULT) });
            drop(retained);
            if let Some(shared) = live(&weak) {
                shared.event(BrowserEvent::CaptureComplete(result.map_err(|failure| {
                    error("Nie można zapisać zrzutu WebView2", &failure)
                })));
            }
            Ok(())
        }));
        // SAFETY: valid COM stream/handler and supported PNG format.
        unsafe {
            core.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        }
    }
}

impl Drop for BrowserHost {
    fn drop(&mut self) {
        self.shared.alive.set(false);
        self.shared.terminal.set(true);
        self.shared.close_controller();
    }
}

fn install_controller(shared: &Rc<Shared>, controller: &ICoreWebView2Controller) -> Result<()> {
    // SAFETY: all objects were created on the current STA, all out parameters
    // are valid, and no RefCell borrow survives a COM call or callback dispatch.
    unsafe {
        controller.SetBounds(shared.bounds.get())?;
        controller.SetIsVisible(shared.visible.get())?;
        if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
            controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 255,
                R: 14,
                G: 15,
                B: 19,
            })?;
        }
        let core = controller.CoreWebView2()?;
        let settings = core.Settings()?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(true)?;
        // Browser dialogs, context menus, password management, permission
        // prompts, and file selection retain the provider/runtime defaults.
        // No PermissionRequested handler auto-approves camera/microphone/etc.

        let weak = Rc::downgrade(shared);
        let mut token = 0;
        core.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else { return Ok(()) };
            let Some(shared) = live(&weak) else { return args.SetCancel(true) };
            let uri = read_com_string(|out| args.Uri(out))?;
            let fixture = fixture_navigation_allowed(
                &uri, shared.diagnostic, shared.fixture_navigation_pending.get(),
            );
            let safe = crate::online::validate_navigation_url(&uri).is_ok()
                || (shared.diagnostic && uri == "about:blank") || fixture;
            if !safe {
                args.SetCancel(true)?;
                let message = if shared.diagnostic {
                    format!("Diagnostyka: zablokowany schemat nawigacji {:?}.", uri.chars().take(80).collect::<String>())
                } else {
                    "Zablokowano nawigację poza bezpieczne adresy HTTPS. Użyj oficjalnej strony w przeglądarce, jeśli wymaga innej aplikacji.".to_owned()
                };
                shared.event(BrowserEvent::Notice(message));
                return Ok(());
            }
            if fixture { shared.fixture_navigation_pending.set(false); }
            let mut id = 0;
            args.NavigationId(&mut id)?;
            shared.navigation_id.set(id);
            shared.timed_out_navigation.set(None);
            shared.navigation_started.set(Some(Instant::now()));
            {
                let mut snapshot = shared.snapshot.borrow_mut();
                snapshot.requested_url = uri;
                snapshot.loading = true;
                snapshot.error = None;
            }
            shared.wake();
            Ok(())
        })), &mut token)?;

        let weak = Rc::downgrade(shared);
        core.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
            let (Some(shared), Some(args)) = (live(&weak), args) else { return Ok(()) };
            let mut id = 0;
            args.NavigationId(&mut id)?;
            if id != shared.navigation_id.get() { return Ok(()) }
            shared.navigation_started.set(None);
            let mut success = BOOL(0);
            args.IsSuccess(&mut success)?;
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
            args.WebErrorStatus(&mut status)?;
            {
                let mut snapshot = shared.snapshot.borrow_mut();
                snapshot.loading = false;
                if shared.timed_out_navigation.get() != Some(id) {
                    snapshot.error = if success.as_bool() || status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                        None
                    } else {
                        Some(format!("Strona nie została załadowana (błąd WebView2 {}). Odśwież ją lub otwórz w przeglądarce.", status.0))
                    };
                }
            }
            if let Some(core) = sender { update_page_state(&shared, &core); }
            shared.wake();
            Ok(())
        })), &mut token)?;

        let weak = Rc::downgrade(shared);
        core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |sender, _args| {
                if let (Some(shared), Some(core)) = (live(&weak), sender) {
                    update_page_state(&shared, &core);
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(shared);
        core.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |sender, _args| {
                if let (Some(shared), Some(core)) = (live(&weak), sender) {
                    update_page_state(&shared, &core);
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(shared);
        core.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |sender, _args| {
                if let (Some(shared), Some(core)) = (live(&weak), sender) {
                    update_page_state(&shared, &core);
                }
                Ok(())
            })),
            &mut token,
        )?;

        let weak = Rc::downgrade(shared);
        core.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(shared) = live(&weak) {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                if let Some(args) = args { let _ = args.ProcessFailedKind(&mut kind); }
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                    shared.fail(format!("Proces WebView2 został przerwany (typ {}). Ponów uruchomienie panelu lub otwórz TikToka w przeglądarce.", kind.0), false, true);
                } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
                    shared.event(BrowserEvent::Notice("Strona nie odpowiada. Możesz poczekać, odświeżyć panel lub przejść do przeglądarki.".to_owned()));
                } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED {
                    shared.event(BrowserEvent::Notice("Część strony przestała działać. Odśwież ją, jeśli treść nie wróci.".to_owned()));
                } else {
                    // GPU and utility processes are recovered by the runtime.
                    // Do not tear down a working account session for them.
                    shared.event(BrowserEvent::Notice("WebView2 przywraca pomocniczy proces. Jeśli problem pozostanie, odśwież stronę.".to_owned()));
                }
            }
            Ok(())
        })), &mut token)?;

        let weak = Rc::downgrade(shared);
        core.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else { return Ok(()) };
            // Single-view policy: no untracked windows, processes, or popups.
            args.SetHandled(true)?;
            let Some(shared) = live(&weak) else { return Ok(()) };
            let mut user_initiated = BOOL(0);
            args.IsUserInitiated(&mut user_initiated)?;
            if !user_initiated.as_bool() {
                shared.event(BrowserEvent::Notice("Strona próbowała otworzyć dodatkowe okno. W razie problemu z logowaniem użyj przeglądarki.".to_owned()));
                return Ok(());
            }
            let uri = read_com_string(|out| args.Uri(out))?;
            match (crate::online::validate_navigation_url(&uri), sender) {
                (Ok(uri), Some(core)) => {
                    let wide = utf16(&uri);
                    core.Navigate(PCWSTR(wide.as_ptr()))?;
                }
                _ => shared.event(BrowserEvent::Notice("Nie otwarto dodatkowego okna. Kontynuuj na oficjalnej stronie w przeglądarce.".to_owned())),
            }
            Ok(())
        })), &mut token)?;

        if let Ok(core18) = core.cast::<ICoreWebView2_18>() {
            let weak = Rc::downgrade(shared);
            core18.add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_sender, args| {
                    if let Some(args) = args {
                        // Covers protocol-launch requests from subframes too.
                        // Only the explicit native HTTPS fallback launches an
                        // external browser; content cannot launch other apps.
                        args.SetCancel(true)?;
                    }
                    if let Some(shared) = live(&weak) {
                        shared.event(BrowserEvent::Notice(
                            "Strona prosi o uruchomienie innej aplikacji. Kontynuuj tę funkcję w przeglądarce.".to_owned(),
                        ));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        let weak = Rc::downgrade(shared);
        controller.add_MoveFocusRequested(
            &MoveFocusRequestedEventHandler::create(Box::new(move |_sender, args| {
                let (Some(shared), Some(args)) = (live(&weak), args) else {
                    return Ok(());
                };
                let mut reason = COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT;
                args.Reason(&mut reason)?;
                args.SetHandled(true)?;
                shared.event(BrowserEvent::FocusLeaving {
                    backwards: reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS,
                });
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(shared);
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
                let (Some(shared), Some(args)) = (live(&weak), args) else {
                    return Ok(());
                };
                let mut key = 0;
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                args.VirtualKey(&mut key)?;
                args.KeyEventKind(&mut kind)?;
                // F6 moves focus to native navigation without intercepting normal
                // text entry, web shortcuts, or the page's media keys.
                if key == 0x75
                    && (kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN)
                {
                    args.SetHandled(true)?;
                    shared.event(BrowserEvent::FocusLeaving {
                        backwards: GetKeyState(VK_SHIFT.0 as i32) < 0,
                    });
                }
                Ok(())
            })),
            &mut token,
        )?;

        *shared.controller.borrow_mut() = Some(controller.clone());
        *shared.core.borrow_mut() = Some(core.clone());
        let pending = shared.pending_url.borrow_mut().take();
        {
            let mut snapshot = shared.snapshot.borrow_mut();
            snapshot.ready = true;
            snapshot.loading = pending.is_some();
            snapshot.error = None;
        }
        shared.wake();
        if let Some(url) = pending {
            let wide = utf16(&url);
            if let Err(failure) = core.Navigate(PCWSTR(wide.as_ptr())) {
                shared.fail(error("Nie można otworzyć strony", &failure), false, false);
            }
        }
        Ok(())
    }
}

fn update_page_state(shared: &Shared, core: &ICoreWebView2) {
    // SAFETY: getters run on the controller STA with valid out pointers, and
    // every COM read is finished before borrowing shared state for mutation.
    let (url, title, back, forward) = unsafe {
        let url = read_com_string(|out| core.Source(out)).ok();
        let title = read_com_string(|out| core.DocumentTitle(out)).ok();
        let mut back = BOOL(0);
        let mut forward = BOOL(0);
        let _ = core.CanGoBack(&mut back);
        let _ = core.CanGoForward(&mut forward);
        (url, title, back.as_bool(), forward.as_bool())
    };
    {
        let mut snapshot = shared.snapshot.borrow_mut();
        if let Some(url) = url {
            snapshot.url = url;
        }
        if let Some(title) = title {
            snapshot.title = title.chars().take(256).collect();
        }
        snapshot.can_go_back = back;
        snapshot.can_go_forward = forward;
    }
    shared.wake();
}

fn fixture_navigation_allowed(uri: &str, diagnostic: bool, pending: bool) -> bool {
    if !diagnostic || !pending || uri.len() > crate::online::MAX_URL_BYTES {
        return false;
    }
    let Some((header, _)) = uri.split_once(',') else {
        return false;
    };
    let mime = header.split(';').next().unwrap_or_default();
    mime.eq_ignore_ascii_case("data:text/html")
}

const DIAGNOSTIC_HTML: &str = r#"<!doctype html><html lang="pl"><meta charset="utf-8"><meta name="color-scheme" content="dark"><title>RustTok WebView2 smoke</title><style>body{margin:0;background:#101116;color:#f3f4f7;font:20px system-ui;display:grid;place-content:center;min-height:100vh}article{padding:40px;border:1px solid #30333e;border-radius:20px}h1{color:#39eadb;margin-top:0}button{font:inherit;background:#39eadb;color:#101116;border:0;border-radius:9px;padding:12px 22px}p{color:#b9becc}</style><article data-rusttok="fixture"><h1>RustTok · WebView2</h1><p>Widok online działa. To lokalna strona diagnostyczna.</p><button id="probe" type="button">Sprawdź interakcję</button><p id="result">0</p></article><script>document.querySelector('#probe').addEventListener('click',()=>{const p=document.querySelector('#result');p.textContent=String(Number(p.textContent)+1)})</script></html>"#;

const DIAGNOSTIC_PROBE: &str = r#"(()=>{const b=document.querySelector('#probe'),r=document.querySelector('#result');if(b)b.click();const count=Number(r?.textContent);return{passed:document.title==='RustTok WebView2 smoke'&&!!document.querySelector('[data-rusttok="fixture"]')&&count===1,title:document.title,button_count:count,width:innerWidth,height:innerHeight}})()"#;

const PUBLIC_PAGE_PROBE: &str = r#"(()=>({kind:'public_page',title:document.title,url:location.href,readyState:document.readyState,videoElements:document.querySelectorAll('video').length,videos:Array.from(document.querySelectorAll('video')).slice(0,3).map(v=>({readyState:v.readyState,networkState:v.networkState,paused:v.paused,muted:v.muted,currentTime:v.currentTime,duration:Number.isFinite(v.duration)?v.duration:null,width:v.videoWidth,height:v.videoHeight,error:v.error?.code??null})),bodyExcerpt:(document.body?.innerText||'').slice(0,600)}))()"#;

#[cfg(test)]
mod tests {
    use super::fixture_navigation_allowed;

    #[test]
    fn internal_html_permission_never_applies_to_production_or_public_navigation() {
        for uri in [
            "data:text/html,<p>fixture</p>",
            "data:text/html;charset=utf-8;base64,SGk=",
        ] {
            assert!(fixture_navigation_allowed(uri, true, true));
            assert!(!fixture_navigation_allowed(uri, false, true));
            assert!(!fixture_navigation_allowed(uri, true, false));
        }
        for uri in [
            "data:text/html-evil,content",
            "data:application/javascript,alert(1)",
            "data:text/html",
            "https://www.tiktok.com/",
        ] {
            assert!(!fixture_navigation_allowed(uri, true, true));
        }
    }
}
