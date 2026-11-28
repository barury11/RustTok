//! Win32 shell. Window procedures enqueue values; only the outer event loop
//! mutates the application, avoiding reentrant `&mut App` aliases across COM.

pub mod accessibility;
mod dialogs;
mod online_app;
mod storage;
#[cfg(feature = "online")]
mod webview;
mod worker;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, E_FAIL, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND,
            LPARAM, LRESULT, RECT, WPARAM,
        },
        Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT},
        Media::MediaFoundation::{
            MF_MEDIA_ENGINE_EVENT_CANPLAY, MF_MEDIA_ENGINE_EVENT_ENDED,
            MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_LOADEDDATA,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            Threading::CreateMutexW,
        },
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{
                GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_SHIFT,
            },
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

use crate::{
    app::AppState,
    media::{MEDIA_EVENT_MESSAGE, MediaFoundationGuard, MediaPlayer},
    online::{OnlinePage, OnlineStatus, OnlineView},
    renderer::Renderer,
    tiktok::MediaSource,
    ui::{Layout, UiAction, UiEntry, UiSnapshot},
};
use accessibility::{ACCESSIBILITY_ACTION_MESSAGE, ACCESSIBILITY_FOCUS_MESSAGE, AccessibleWindow};
#[cfg(feature = "online")]
use webview::{BrowserHost, WEBVIEW_MESSAGE};
use worker::{IoWorker, WORKER_MESSAGE, WorkerEvent};

const PLAYBACK_TIMER: usize = 1;
const SMOKE_TIMER: usize = 2;
const BROWSER_TIMER: usize = 3;

pub(crate) fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}
fn fail(message: impl AsRef<str>) -> Error {
    Error::new(E_FAIL, message.as_ref())
}

#[derive(Debug)]
enum Event {
    Paint,
    Resize,
    ParentMoved,
    Key {
        key: u32,
        ctrl: bool,
        shift: bool,
        repeated: bool,
    },
    Move(f32, f32),
    Click(f32, f32),
    Release(f32),
    CaptureChanged,
    CancelPointer,
    Wheel(i16, f32),
    Drop(Vec<String>),
    Media(u32),
    Timer,
    Worker,
    #[cfg(feature = "online")]
    Browser,
    Activate(bool),
    Action(UiAction),
    Focus(UiAction),
    Close,
}

#[derive(Default)]
struct WindowEvents {
    queue: RefCell<VecDeque<Event>>,
}

impl WindowEvents {
    fn push(&self, event: Event) {
        let mut queue = self.queue.borrow_mut();
        // Win32 runs nested message loops for window sizing and modal dialogs.
        // Retain only the newest redraw/timer/mouse work during those loops.
        let duplicate = |old: &Event| {
            matches!(
                (&event, old),
                (Event::Timer, Event::Timer)
                    | (Event::Paint, Event::Paint)
                    | (Event::Resize, Event::Resize)
                    | (Event::ParentMoved, Event::ParentMoved)
                    | (Event::Move(..), Event::Move(..))
            ) || {
                #[cfg(feature = "online")]
                {
                    matches!((&event, old), (Event::Browser, Event::Browser))
                }
                #[cfg(not(feature = "online"))]
                {
                    false
                }
            }
        };
        if let Some(index) = queue.iter().position(duplicate) {
            queue.remove(index);
        }
        queue.push_back(event);
    }
    fn pop(&self) -> Option<Event> {
        self.queue.borrow_mut().pop_front()
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: CreateWindowEx receives a stable boxed WindowEvents which outlives
    // HWND. No App references enter a window procedure or a native callback.
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowEvents;
        if !pointer.is_null() {
            let events = &*pointer;
            let x = (lparam.0 as u16 as i16) as f32;
            let y = ((lparam.0 >> 16) as u16 as i16) as f32;
            match msg {
                WM_GETOBJECT => {
                    if let Some(result) = accessibility::handle_get_object(hwnd, wparam, lparam) {
                        return result;
                    }
                }
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut paint);
                    let _ = EndPaint(hwnd, &paint);
                    events.push(Event::Paint);
                    return LRESULT(0);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_SIZE => {
                    events.push(Event::Resize);
                    return LRESULT(0);
                }
                WM_MOVE => {
                    events.push(Event::ParentMoved);
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let proposed = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        proposed.left,
                        proposed.top,
                        proposed.right - proposed.left,
                        proposed.bottom - proposed.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    events.push(Event::Resize);
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                    info.ptMinTrackSize.x = 760 * dpi / 96;
                    info.ptMinTrackSize.y = 560 * dpi / 96;
                    return LRESULT(0);
                }
                WM_KEYDOWN => {
                    events.push(Event::Key {
                        key: wparam.0 as u32,
                        ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
                        shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                        repeated: (lparam.0 & (1 << 30)) != 0,
                    });
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    events.push(Event::Move(x, y));
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let _ = SetFocus(Some(hwnd));
                    events.push(Event::Click(x, y));
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    events.push(Event::Release(x));
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => {
                    events.push(Event::CaptureChanged);
                    return LRESULT(0);
                }
                WM_CANCELMODE => {
                    events.push(Event::CancelPointer);
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    let mut point = windows::Win32::Foundation::POINT {
                        x: x as i32,
                        y: y as i32,
                    };
                    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut point);
                    events.push(Event::Wheel((wparam.0 >> 16) as u16 as i16, point.x as f32));
                    return LRESULT(0);
                }
                WM_DROPFILES => {
                    let drop = HDROP(wparam.0 as *mut _);
                    let count = DragQueryFileW(drop, u32::MAX, None).min(1024);
                    let mut paths = Vec::new();
                    for index in 0..count {
                        let length = DragQueryFileW(drop, index, None) as usize;
                        if length > 32768 {
                            continue;
                        }
                        let mut buffer = vec![0u16; length + 1];
                        let read = DragQueryFileW(drop, index, Some(&mut buffer)) as usize;
                        paths.push(String::from_utf16_lossy(&buffer[..read]));
                    }
                    DragFinish(drop);
                    events.push(Event::Drop(paths));
                    return LRESULT(0);
                }
                MEDIA_EVENT_MESSAGE => {
                    events.push(Event::Media(wparam.0 as u32));
                    return LRESULT(0);
                }
                WORKER_MESSAGE => {
                    events.push(Event::Worker);
                    return LRESULT(0);
                }
                #[cfg(feature = "online")]
                WEBVIEW_MESSAGE => {
                    events.push(Event::Browser);
                    return LRESULT(0);
                }
                ACCESSIBILITY_ACTION_MESSAGE => {
                    if let Some(action) = accessibility::action_from_id(wparam.0) {
                        events.push(Event::Action(action));
                    }
                    return LRESULT(0);
                }
                ACCESSIBILITY_FOCUS_MESSAGE => {
                    if let Some(action) = accessibility::action_from_id(wparam.0) {
                        events.push(Event::Focus(action));
                    }
                    return LRESULT(0);
                }
                WM_TIMER => {
                    events.push(Event::Timer);
                    return LRESULT(0);
                }
                WM_ACTIVATE => {
                    events.push(Event::Activate(wparam.0 & 0xffff != WA_INACTIVE as usize));
                }
                WM_CLOSE => {
                    events.push(Event::Close);
                    return LRESULT(0);
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

struct ComApartment;
impl ComApartment {
    fn new() -> Result<Self> {
        // SAFETY: This is the GUI entry thread; every success is balanced below.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: This guard is created and dropped on the same UI thread.
        unsafe { CoUninitialize() };
    }
}
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: Owned HWND is destroyed once, after all callback sources stop.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct InstanceLock(HANDLE);
impl InstanceLock {
    fn acquire() -> Result<Option<Self>> {
        // Hash the per-user data directory so different users never share a
        // mutex. One writer also owns cache eviction and atomic session saves.
        let root = storage::data_directory()?;
        let hash = root
            .to_string_lossy()
            .bytes()
            .fold(0xcbf29ce484222325u64, |value, byte| {
                (value ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
        let name = wide(OsStr::new(&format!("Global\\RustTok.Native.{hash:016x}")));
        // SAFETY: Mutex name is terminated. The returned handle is owned here;
        // no protected memory is accessed through a raw pointer.
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                if let Ok(existing) = FindWindowW(w!("RustTok.MainWindow"), None) {
                    let _ = ShowWindow(existing, SW_RESTORE);
                    let _ = SetForegroundWindow(existing);
                }
                return Ok(None);
            }
            Ok(Some(Self(handle)))
        }
    }
}
impl Drop for InstanceLock {
    fn drop(&mut self) {
        // SAFETY: This is the sole owner of the mutex handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Default)]
struct Options {
    inputs: Vec<String>,
    smoke: bool,
    smoke_ui: bool,
    report: Option<PathBuf>,
    screenshot: Option<PathBuf>,
    online: bool,
    smoke_online: bool,
    smoke_online_fallback: bool,
    smoke_online_site: bool,
    smoke_online_external: bool,
    browser_capture: Option<PathBuf>,
    smoke_hold_ms: u64,
}
impl Options {
    fn parse() -> Result<Self> {
        let mut options = Self::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(argument) = args.next() {
            match argument.to_string_lossy().as_ref() {
                "--online" => options.online = true,
                "--smoke-online"
                | "--smoke-online-site"
                | "--smoke-online-fallback"
                | "--smoke-online-external" => {
                    options.smoke = true;
                    options.online = true;
                    options.smoke_online = argument == "--smoke-online";
                    options.smoke_online_site = argument == "--smoke-online-site";
                    options.smoke_online_fallback = argument == "--smoke-online-fallback"
                        || argument == "--smoke-online-external";
                    options.smoke_online_external = argument == "--smoke-online-external";
                }
                "--smoke-test" => {
                    options.smoke = true;
                    options.inputs.push(
                        args.next()
                            .ok_or_else(|| fail("--smoke-test wymaga ścieżki filmu."))?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                "--smoke-ui" => {
                    options.smoke = true;
                    options.smoke_ui = true;
                }
                "--report" => {
                    options.report = Some(
                        args.next()
                            .ok_or_else(|| fail("--report wymaga ścieżki."))?
                            .into(),
                    )
                }
                "--screenshot" => {
                    options.screenshot = Some(
                        args.next()
                            .ok_or_else(|| fail("--screenshot wymaga ścieżki BMP."))?
                            .into(),
                    )
                }
                "--browser-capture" => {
                    options.browser_capture = Some(
                        args.next()
                            .ok_or_else(|| fail("--browser-capture wymaga ścieżki PNG."))?
                            .into(),
                    )
                }
                "--smoke-hold-ms" => {
                    options.smoke_hold_ms = args
                        .next()
                        .and_then(|value| value.to_str().and_then(|s| s.parse::<u64>().ok()))
                        .filter(|&value| value <= 5000)
                        .ok_or_else(|| fail("--smoke-hold-ms wymaga liczby od 0 do 5000."))?;
                }
                other if other.starts_with("--") => {
                    return Err(fail(format!("Nieznana opcja: {other}")));
                }
                _ => options.inputs.push(argument.to_string_lossy().into_owned()),
            }
        }
        if options.online && (!options.inputs.is_empty() || options.smoke_ui) {
            return Err(fail(
                "Tryb online i testy lokalnego odtwarzacza uruchamiaj osobno.",
            ));
        }
        if options.smoke_hold_ms != 0 && (!options.smoke || !options.online) {
            return Err(fail(
                "--smoke-hold-ms jest dostępne tylko w testach panelu online.",
            ));
        }
        if (options.smoke_online || options.smoke_online_site) && !cfg!(feature = "online") {
            return Err(fail(
                "Ta kompilacja nie zawiera WebView2. Użyj wersji z funkcją online.",
            ));
        }
        Ok(options)
    }
}

#[derive(Clone, Copy)]
enum SliderTarget {
    Seek,
    Volume,
}

impl SliderTarget {
    fn action(self, fraction: f32) -> UiAction {
        match self {
            Self::Seek => UiAction::Seek(fraction),
            Self::Volume => UiAction::Volume(fraction),
        }
    }

    fn fraction_at(self, x_dip: f32, layout: &Layout) -> f32 {
        let track = match self {
            Self::Seek => layout.progress,
            Self::Volume => layout.volume,
        };
        ((x_dip - track.left) / track.width().max(1.0)).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy)]
struct SliderDrag {
    target: SliderTarget,
    fraction: f32,
}

struct Application {
    // Fields drop in declaration order: callback owners before device/window.
    #[cfg(feature = "online")]
    browser: Option<BrowserHost>,
    worker: IoWorker,
    player: MediaPlayer,
    renderer: Renderer,
    state: AppState,
    view: UiSnapshot,
    hwnd: HWND,
    data_root: PathBuf,
    visible: Vec<usize>,
    list_offset: usize,
    reveal_selection: bool,
    scale: f32,
    width: u32,
    height: u32,
    dirty: bool,
    view_dirty: bool,
    closing: bool,
    minimized: bool,
    wants_play: bool,
    active_source: bool,
    timer_enabled: bool,
    import_generation: Option<u64>,
    cache_generation: Option<u64>,
    cached: HashMap<String, PathBuf>,
    active_cached_path: Option<PathBuf>,
    options: Options,
    started: Instant,
    first_present_ms: Option<f64>,
    frames: u64,
    video_frames: u64,
    wheel_remainder: i32,
    slider_drag: Option<SliderDrag>,
    last_accessibility_update: Instant,
    last_accessibility_focus: Option<UiAction>,
    external_dispatched: bool,
    smoke_finished_at: Option<Instant>,
    #[cfg(feature = "online")]
    online_smoke: online_app::OnlineSmoke,
}

impl Application {
    fn new(hwnd: HWND, options: Options, started: Instant) -> Result<Self> {
        let data_root = if options.smoke {
            std::env::temp_dir().join(format!("RustTok-smoke-{}", std::process::id()))
        } else {
            storage::data_directory()?
        };
        let (session, warning) = if options.smoke {
            (Default::default(), None)
        } else {
            match storage::load(&data_root) {
                Ok(session) => (session, None),
                Err(error) => (Default::default(), Some(error)),
            }
        };
        let renderer = Renderer::new(hwnd)?;
        let player = MediaPlayer::new(renderer.device(), hwnd)?;
        player.set_loop(true)?;
        player.set_volume(session.volume as f64)?;
        player.set_muted(session.muted)?;
        let worker =
            IoWorker::new(hwnd, data_root.join("cache")).map_err(|e| fail(e.to_string()))?;
        let mut app = Self {
            #[cfg(feature = "online")]
            browser: None,
            worker,
            player,
            renderer,
            state: AppState::new(session),
            view: UiSnapshot::default(),
            hwnd,
            data_root,
            visible: Vec::new(),
            list_offset: 0,
            reveal_selection: true,
            scale: 1.0,
            width: 0,
            height: 0,
            dirty: true,
            view_dirty: true,
            closing: false,
            minimized: false,
            wants_play: false,
            active_source: false,
            timer_enabled: false,
            import_generation: None,
            cache_generation: None,
            cached: HashMap::new(),
            active_cached_path: None,
            options,
            started,
            first_present_ms: None,
            frames: 0,
            video_frames: 0,
            wheel_remainder: 0,
            slider_drag: None,
            last_accessibility_update: started,
            last_accessibility_focus: None,
            external_dispatched: false,
            smoke_finished_at: None,
            #[cfg(feature = "online")]
            online_smoke: online_app::OnlineSmoke::default(),
        };
        app.view.status = warning.unwrap_or_else(|| {
            if app.renderer.is_software() {
                "Grafika WARP (programowa) • Ctrl+O: pliki • Ctrl+V: link".into()
            } else {
                "Gotowy • Ctrl+O: pliki • Ctrl+V: link • F1: skróty".into()
            }
        });
        app.resize()?;
        if app.options.smoke {
            // SAFETY: Owned HWND, application-private timer ID, no callback.
            if unsafe { SetTimer(Some(hwnd), SMOKE_TIMER, 250, None) } == 0 {
                return Err(Error::from_thread());
            }
        }
        if app.options.online {
            app.open_online(OnlinePage::ForYou, OnlinePage::ForYou.url().into())?;
        } else if app.options.smoke_ui {
            if let Some(path) = app.options.screenshot.clone() {
                app.renderer.request_capture(path);
            }
        } else if !app.options.inputs.is_empty() {
            app.import(app.options.inputs.clone());
        }
        Ok(app)
    }

    fn layout(&self) -> Layout {
        Layout::new(
            self.width as f32 / self.scale,
            self.height as f32 / self.scale,
        )
    }

    fn resize(&mut self) -> Result<()> {
        self.cancel_slider_drag();
        let mut rect = RECT::default();
        // SAFETY: Called on the owning thread with a live window.
        unsafe {
            GetClientRect(self.hwnd, &mut rect)?;
        }
        // SAFETY: Read-only query of the live owned HWND.
        let minimized =
            rect.right == 0 || rect.bottom == 0 || unsafe { IsIconic(self.hwnd).as_bool() };
        if minimized && !self.minimized {
            self.player.pause()?;
        } else if !minimized
            && self.minimized
            && self.wants_play
            && self.player.is_ready()
            && self.view.online.is_none()
        {
            self.player.play()?;
        }
        self.minimized = minimized;
        // SAFETY: DPI query has no side effects and uses the live window.
        self.scale = unsafe { GetDpiForWindow(self.hwnd).max(96) } as f32 / 96.0;
        self.width = rect.right.max(0) as u32;
        self.height = rect.bottom.max(0) as u32;
        if !minimized {
            self.renderer
                .resize(self.width, self.height, self.scale * 96.0)?;
        }
        self.resize_online()?;
        self.view_dirty = true;
        self.dirty = true;
        self.update_timer();
        Ok(())
    }

    fn update_timer(&mut self) {
        let needed = self.view.online.is_none()
            && !self.minimized
            && self.active_source
            && !self.player.is_paused();
        if needed == self.timer_enabled {
            return;
        }
        // SAFETY: Timer is attached to our HWND, never stores references, and is
        // disabled whenever playback is paused/minimized and on shutdown.
        unsafe {
            if needed {
                self.timer_enabled = SetTimer(Some(self.hwnd), PLAYBACK_TIMER, 16, None) != 0;
            } else {
                let _ = KillTimer(Some(self.hwnd), PLAYBACK_TIMER);
                self.timer_enabled = false;
            }
        }
    }

    fn import(&mut self, inputs: Vec<String>) {
        if inputs.is_empty() {
            return;
        }
        self.cancel_slider_drag();
        self.view.status = "Importowanie…".into();
        self.view.is_loading = !self.active_source;
        self.import_generation = Some(self.worker.import(inputs));
        self.cache_generation = None;
        self.dirty = true;
    }

    fn select(&mut self, index: usize) -> Result<()> {
        self.cancel_slider_drag();
        let Some(video) = self.state.session.videos.get(index) else {
            return Ok(());
        };
        self.worker.cancel();
        self.import_generation = None;
        self.cache_generation = None;
        let mut source = video.source.as_player_source();
        self.active_cached_path = None;
        if let MediaSource::Https(url) = &video.source
            && let Some(path) = self.cached.get(url).filter(|p| p.is_file())
        {
            source = MediaSource::Local(path.clone()).as_player_source();
            self.active_cached_path = Some(path.clone());
        }
        self.state.session.selected = Some(index);
        self.reveal_selection = true;
        self.player.load(&source)?;
        self.active_source = true;
        self.wants_play = true;
        self.view.has_video = false;
        self.view.is_loading = true;
        self.view.status = "Wczytywanie filmu…".into();
        self.view_dirty = true;
        self.dirty = true;
        self.update_timer();
        Ok(())
    }

    fn prefetch(&mut self) {
        if self.view.online.is_some()
            || self.import_generation.is_some()
            || self.cache_generation.is_some()
        {
            return;
        }
        let Some(next) = self.state.neighbor(true) else {
            return;
        };
        let MediaSource::Https(url) = &self.state.session.videos[next].source else {
            return;
        };
        if self.cached.get(url).is_some_and(|p| p.is_file()) {
            return;
        }
        self.cache_generation = Some(self.worker.prefetch(
            url.clone(),
            self.active_cached_path.iter().cloned().collect(),
        ));
    }

    fn refresh_view(&mut self) {
        self.visible = self.state.visible_indices();
        let row_count = self.layout().rows.len();
        if self.reveal_selection
            && let Some(position) = self
                .state
                .session
                .selected
                .and_then(|active| self.visible.iter().position(|&i| i == active))
            && row_count > 0
            && (position < self.list_offset || position >= self.list_offset + row_count)
        {
            self.list_offset = position.saturating_sub(row_count / 2);
        }
        self.reveal_selection = false;
        self.list_offset = self
            .list_offset
            .min(self.visible.len().saturating_sub(row_count.max(1)));
        self.view.entries = self
            .visible
            .iter()
            .skip(self.list_offset)
            .take(row_count)
            .map(|&i| {
                let video = &self.state.session.videos[i];
                UiEntry {
                    title: video.caption.clone(),
                    author: video.author.clone(),
                    bookmarked: self.state.is_bookmarked(video),
                }
            })
            .collect();
        self.view.current_index = self
            .state
            .session
            .selected
            .and_then(|active| self.visible.iter().position(|&i| i == active))
            .and_then(|i| i.checked_sub(self.list_offset));
        self.view.bookmarks_only = self.state.bookmarks_only;
        self.view.total_items = self.visible.len();
        self.view.list_offset = self.list_offset;
        if let Some(video) = self.state.current() {
            self.view.title = if video.caption.is_empty() {
                "Film".into()
            } else {
                video.caption.clone()
            };
            self.view.author = video.author.clone();
            self.view.caption = video.caption.clone();
            self.view.bookmarked = self.state.is_bookmarked(video);
        } else {
            self.view.title.clear();
            self.view.author.clear();
            self.view.caption.clear();
            self.view.bookmarked = false;
        }
        self.view.volume = self.state.session.volume;
        self.view.muted = self.state.session.muted;
        self.view_dirty = false;
    }

    fn begin_slider_drag(&mut self, action: UiAction) -> Result<()> {
        let (target, fraction) = match action {
            UiAction::Seek(value) => (SliderTarget::Seek, value),
            UiAction::Volume(value) => (SliderTarget::Volume, value),
            _ => return Ok(()),
        };
        self.cancel_slider_drag();
        // SAFETY: Only the UI thread captures its own live HWND. No pointer or
        // borrowed application state is passed through the window procedure.
        let captured = unsafe {
            let _ = SetCapture(self.hwnd);
            GetCapture() == self.hwnd
        };
        if !captured {
            // Keep a normal click functional even if Windows denied capture.
            return self.action(action);
        }
        self.slider_drag = Some(SliderDrag { target, fraction });
        self.view.focused = Some(action);
        self.view.hovered = Some(action);
        self.dirty = true;
        // Seeking is committed once on release; volume is cheap to update live.
        if matches!(target, SliderTarget::Volume) {
            self.action(action)?;
        }
        Ok(())
    }

    fn move_slider_drag(&mut self, x: f32) -> Result<()> {
        let Some(mut drag) = self.slider_drag else {
            return Ok(());
        };
        drag.fraction = drag.target.fraction_at(x / self.scale, &self.layout());
        self.slider_drag = Some(drag);
        let action = drag.target.action(drag.fraction);
        self.view.focused = Some(action);
        self.view.hovered = Some(action);
        self.dirty = true;
        if matches!(drag.target, SliderTarget::Volume) {
            self.action(action)?;
        }
        Ok(())
    }

    fn finish_slider_drag(&mut self, x: f32) -> Result<()> {
        let Some(drag) = self.slider_drag else {
            return Ok(());
        };
        let action = drag
            .target
            .action(drag.target.fraction_at(x / self.scale, &self.layout()));
        // Release before calling MF, so an operation error cannot leave capture
        // active. Mouse-up coordinates also preserve the final value if Win32
        // coalesced the last move or the pointer left the client rectangle.
        self.cancel_slider_drag();
        self.view.focused = Some(action);
        self.action(action)
    }

    fn cancel_slider_drag(&mut self) {
        if self.slider_drag.take().is_none() {
            return;
        }
        // SAFETY: Only release capture owned by this drag; another window may
        // already have taken it by the time WM_CAPTURECHANGED is processed.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
        self.view.hovered = None;
        self.dirty = true;
    }

    fn action(&mut self, action: UiAction) -> Result<()> {
        // UIA clients can retain a provider after its control disappears. The
        // application enforces this invariant even for queued/stale Invokes.
        if self.view.online.is_some()
            && matches!(
                action,
                UiAction::Previous
                    | UiAction::Next
                    | UiAction::Select(_)
                    | UiAction::TogglePlayback
                    | UiAction::ToggleMute
                    | UiAction::ToggleBookmark
                    | UiAction::Seek(_)
                    | UiAction::Volume(_)
            )
        {
            return Ok(());
        }
        if !matches!(action, UiAction::Seek(_) | UiAction::Volume(_)) {
            self.cancel_slider_drag();
        }
        match action {
            UiAction::OpenOnline(page) => self.open_online(page, page.url().into())?,
            UiAction::ShowLocal => self.show_local()?,
            UiAction::OnlineSearch => {
                if let Some(query) = dialogs::search_online(self.hwnd)? {
                    match crate::online::search_url(&query) {
                        Ok(url) => self.open_online(OnlinePage::Explore, url)?,
                        Err(message) => self.view.status = message,
                    }
                }
            }
            UiAction::OnlineBack
            | UiAction::OnlineForward
            | UiAction::OnlineReload
            | UiAction::OnlineExternal
            | UiAction::OnlineRetry
            | UiAction::OnlineInstallRuntime
            | UiAction::OnlineFocus => {
                self.online_action(action)?;
            }
            UiAction::OpenFile | UiAction::ImportUrl => {
                self.show_local()?;
                let playing = !self.player.is_paused();
                self.player.pause()?;
                self.update_timer();
                let result = if action == UiAction::OpenFile {
                    dialogs::open_files(self.hwnd).map(|p| {
                        p.into_iter()
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect()
                    })
                } else {
                    dialogs::import_url(self.hwnd).map(|url| url.into_iter().collect())
                };
                if playing {
                    self.player.play()?;
                }
                match result {
                    Ok(inputs) => self.import(inputs),
                    Err(error) => self.view.status = format!("Nie można otworzyć okna: {error}"),
                }
            }
            UiAction::Previous | UiAction::Next => {
                if let Some(index) = self.state.neighbor(action == UiAction::Next) {
                    self.select(index)?;
                }
            }
            UiAction::Select(row) => {
                if let Some(index) = self.visible.get(self.list_offset + row).copied() {
                    self.select(index)?;
                }
            }
            UiAction::TogglePlayback => {
                if !self.active_source {
                    if let Some(index) = self.state.session.selected {
                        self.select(index)?;
                    }
                } else {
                    self.wants_play = self.player.is_paused();
                    self.player.toggle()?;
                }
            }
            UiAction::ToggleMute => {
                self.state.session.muted = !self.state.session.muted;
                self.player.set_muted(self.state.session.muted)?;
                self.view_dirty = true;
            }
            UiAction::ToggleBookmark => {
                self.state.toggle_bookmark();
                self.view_dirty = true;
            }
            UiAction::Seek(value) => {
                let duration = self.player.duration();
                if duration.is_finite() && duration > 0.0 {
                    self.player.seek(value as f64 * duration)?;
                }
            }
            UiAction::Volume(value) => {
                if value.is_finite() {
                    self.state.session.volume = value.clamp(0.0, 1.0);
                    self.state.session.muted = false;
                    self.player.set_volume(self.state.session.volume as f64)?;
                    self.player.set_muted(false)?;
                    self.view_dirty = true;
                }
            }
            UiAction::ShowAll | UiAction::ShowBookmarks => {
                self.show_local()?;
                self.state.bookmarks_only = action == UiAction::ShowBookmarks;
                self.list_offset = 0;
                self.reveal_selection = true;
                self.view_dirty = true;
            }
            UiAction::ShowHelp => {
                let playing = !self.player.is_paused();
                self.player.pause()?;
                self.update_timer();
                // SAFETY: Constant strings and a live owner window for a modal message.
                unsafe {
                    MessageBoxW(
                        Some(self.hwnd),
                        w!(
                            "Ctrl+T — otwórz TikToka online\nCtrl+O — otwórz pliki / playlistę JSON\nCtrl+L — szukaj online / importuj link lokalnie\nCtrl+V — importuj link ze schowka (tryb lokalny)\nF5 — odśwież stronę (tryb online)\nTab / Shift+Tab — zmiana kontrolki\nEnter — aktywuj kontrolkę\n\nOdtwarzacz lokalny:\nSpacja / K — odtwarzaj lub pauza\n↑ / ↓ — poprzedni / następny film\n← / → — przewiń o 5 sekund\nM — wyciszenie; B — lokalna zakładka\n+ / − — głośność; Esc — anuluj import\n\nOnline: logowanie i działania na koncie obsługuje oficjalna strona TikToka. Dostępność zależy od konta, regionu i wersji web. Panel ma osobną sesję; logowanie w przeglądarce systemowej jej nie przenosi. Powrót do odtwarzacza zamyka panel WebView2. Przy problemie wybierz „Otwórz w przeglądarce”."
                        ),
                        w!("Skróty i możliwości — RustTok"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                if playing {
                    self.player.play()?;
                }
            }
        }
        self.dirty = true;
        self.update_timer();
        Ok(())
    }

    fn key(&mut self, key: u32, ctrl: bool, shift: bool, repeated: bool) -> Result<()> {
        self.cancel_slider_drag();
        if ctrl && key == 0x54 && !repeated {
            return self.action(UiAction::OpenOnline(OnlinePage::ForYou));
        }
        if self.view.online.is_some() {
            return self.online_key(key, ctrl, shift, repeated);
        }
        if ctrl {
            if repeated {
                return Ok(());
            }
            match key {
                0x4f => self.action(UiAction::OpenFile)?,
                0x4c => self.action(UiAction::ImportUrl)?,
                0x56 => {
                    if let Some(text) = dialogs::clipboard_text(self.hwnd) {
                        self.import(vec![text.trim().into()]);
                    } else {
                        self.view.status = "Schowek nie zawiera tekstu.".into();
                        self.dirty = true;
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        match key {
            0x09 => {
                let actions = self.layout().focusable_actions_view(&self.view);
                let current = self
                    .view
                    .focused
                    .and_then(|action| actions.iter().position(|&a| a == action));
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
            0x0d if !repeated => {
                if let Some(action) = self.view.focused {
                    self.action(action)?;
                }
            }
            0x20 | 0x4b if !repeated => self.action(UiAction::TogglePlayback)?,
            0x26 => self.action(UiAction::Previous)?,
            0x28 => self.action(UiAction::Next)?,
            0x25 | 0x27 => {
                let direction = if key == 0x25 { -5.0 } else { 5.0 };
                if self.active_source && self.player.is_ready() {
                    self.player
                        .seek((self.player.current_time() + direction).max(0.0))?;
                    self.dirty = true;
                }
            }
            0x4d if !repeated => self.action(UiAction::ToggleMute)?,
            0x42 if !repeated => self.action(UiAction::ToggleBookmark)?,
            0xbb | 0x6b => self.action(UiAction::Volume(self.state.session.volume + 0.05))?,
            0xbd | 0x6d => self.action(UiAction::Volume(self.state.session.volume - 0.05))?,
            0x70 if !repeated => self.action(UiAction::ShowHelp)?,
            0x1b => {
                self.worker.cancel();
                self.import_generation = None;
                self.cache_generation = None;
                self.view.is_loading = self.active_source && !self.player.is_ready();
                self.view.status = "Anulowano import / pobieranie.".into();
                self.dirty = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Paint => self.dirty = true,
            Event::Resize => self.resize()?,
            Event::ParentMoved => self.resize_online()?,
            Event::Key {
                key,
                ctrl,
                shift,
                repeated,
            } => self.key(key, ctrl, shift, repeated)?,
            Event::Move(x, y) => {
                if self.slider_drag.is_some() {
                    return self.move_slider_drag(x);
                }
                let hover = self
                    .layout()
                    .hit_test_view(&self.view, x / self.scale, y / self.scale);
                if self.view.hovered != hover {
                    self.view.hovered = hover;
                    self.dirty = true;
                }
            }
            Event::Click(x, y) => {
                if let Some(action) =
                    self.layout()
                        .hit_test_view(&self.view, x / self.scale, y / self.scale)
                {
                    self.view.focused = Some(action);
                    if matches!(action, UiAction::Seek(_) | UiAction::Volume(_)) {
                        self.begin_slider_drag(action)?;
                    } else {
                        self.action(action)?;
                    }
                }
            }
            Event::Release(x) => self.finish_slider_drag(x)?,
            Event::CaptureChanged => {
                // SAFETY: Read-only query. Ignore an old release notification
                // if a newer drag has already recaptured this window.
                if unsafe { GetCapture() } != self.hwnd {
                    self.cancel_slider_drag();
                }
            }
            Event::CancelPointer => self.cancel_slider_drag(),
            Event::Wheel(delta, x) => {
                if self.view.online.is_some() {
                    return Ok(());
                }
                self.cancel_slider_drag();
                self.wheel_remainder += delta as i32;
                if self.wheel_remainder.abs() >= 120 {
                    let forward = self.wheel_remainder < 0;
                    self.wheel_remainder = 0;
                    if x / self.scale < self.layout().sidebar.right {
                        let max = self
                            .visible
                            .len()
                            .saturating_sub(self.layout().rows.len().max(1));
                        self.list_offset = if forward {
                            (self.list_offset + 1).min(max)
                        } else {
                            self.list_offset.saturating_sub(1)
                        };
                        self.view_dirty = true;
                        self.dirty = true;
                    } else {
                        self.action(if forward {
                            UiAction::Next
                        } else {
                            UiAction::Previous
                        })?;
                    }
                }
            }
            Event::Drop(paths) => {
                self.show_local()?;
                self.import(paths);
            }
            Event::Media(event) => {
                if event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32
                    || event == MF_MEDIA_ENGINE_EVENT_LOADEDDATA.0 as u32
                {
                    if self.player.is_ready()
                        && self.wants_play
                        && !self.minimized
                        && self.view.online.is_none()
                    {
                        self.player.play()?;
                    }
                    self.view.is_loading = !self.player.is_ready();
                    if self.view.online.is_none() {
                        self.view.status = if self.player.is_paused() {
                            "Pauza • natywny silnik Windows".into()
                        } else if self.renderer.is_software() {
                            "Odtwarzanie • grafika WARP".into()
                        } else {
                            "Odtwarzanie • natywny silnik Windows".into()
                        };
                    }
                    self.prefetch();
                } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
                    let Some(error) = self.player.error_description() else {
                        return Ok(());
                    };
                    self.cancel_slider_drag();
                    self.wants_play = false;
                    self.view.is_loading = false;
                    let _ = self.player.pause();
                    if self.options.smoke {
                        return Err(fail(error));
                    }
                    self.view.status =
                        format!("{error} Ponownie zaimportuj wygasły link lub sprawdź kodek.");
                } else if event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32 {
                    self.dirty = true;
                }
                self.view_dirty = true;
                self.dirty = true;
                self.update_timer();
            }
            Event::Worker => {
                while let Ok(event) = self.worker.events.try_recv() {
                    match event {
                        WorkerEvent::Imported { generation, result }
                            if self.import_generation == Some(generation) =>
                        {
                            self.import_generation = None;
                            match result {
                                Ok(videos) => {
                                    if let Some(index) = self.state.append(videos) {
                                        self.select(index)?;
                                    } else {
                                        self.view.status = "Źródło nie zawiera filmów.".into();
                                    }
                                }
                                Err(error) => {
                                    if self.options.smoke {
                                        return Err(fail(error));
                                    }
                                    self.view.status = error;
                                    self.view.is_loading = false;
                                }
                            }
                            self.view_dirty = true;
                            self.dirty = true;
                        }
                        WorkerEvent::Cached {
                            generation,
                            url,
                            result,
                        } if self.cache_generation == Some(generation) => {
                            if let Ok(path) = result {
                                self.cached.insert(url, path);
                            }
                            self.cache_generation = None;
                        }
                        _ => {}
                    }
                }
            }
            Event::Timer => {
                if self.options.smoke
                    && self.started.elapsed()
                        > Duration::from_secs(if self.options.online { 75 } else { 30 })
                {
                    return Err(fail(self.smoke_timeout_message()));
                }
                self.tick_online()?;
                if self.view.online.is_none()
                    && self.active_source
                    && self.player.is_ready()
                    && !self.minimized
                {
                    match self.player.poll_frame() {
                        Ok(true) => self.dirty = true,
                        Ok(false) => {}
                        Err(error) => {
                            self.wants_play = false;
                            let _ = self.player.pause();
                            self.update_timer();
                            return Err(error);
                        }
                    }
                }
            }
            #[cfg(feature = "online")]
            Event::Browser => self.sync_online()?,
            Event::Activate(active) => {
                if active {
                    self.dirty = true;
                } else {
                    self.cancel_slider_drag();
                }
            }
            Event::Action(action) => {
                self.cancel_slider_drag();
                self.action(action)?;
            }
            Event::Focus(action) => {
                self.cancel_slider_drag();
                self.view.focused = Some(action);
                self.dirty = true;
                // SAFETY: Focus belongs to the application window on this thread.
                let _ = unsafe { SetFocus(Some(self.hwnd)) };
                if action == UiAction::OnlineFocus {
                    self.online_action(action)?;
                }
            }
            Event::Close => {
                self.cancel_slider_drag();
                self.closing = true;
            }
        }
        Ok(())
    }

    fn render(&mut self, accessible: &AccessibleWindow) -> Result<()> {
        if !self.dirty || self.minimized {
            return Ok(());
        }
        let metadata_changed = self.view_dirty;
        if self.view_dirty {
            self.refresh_view();
        }
        self.view.has_video = self.view.online.is_none()
            && self.active_source
            && self.player.is_ready()
            && self.player.has_video();
        self.view.current_time = self.player.current_time();
        self.view.duration = self.player.duration();
        if let Some(SliderDrag {
            target: SliderTarget::Seek,
            fraction,
        }) = self.slider_drag
        {
            self.view.current_time = self.view.duration * f64::from(fraction);
        }
        self.view.paused = self.player.is_paused();
        if metadata_changed
            || self.last_accessibility_focus != self.view.focused
            || self.last_accessibility_update.elapsed() >= Duration::from_millis(250)
        {
            accessible.update(&self.view, &self.layout());
            self.last_accessibility_update = Instant::now();
            self.last_accessibility_focus = self.view.focused;
        }
        let finished = self.options.smoke
            && !self.options.online
            && (self.options.smoke_ui
                || (self.view.has_video
                    && self.video_frames >= 8
                    && self.view.current_time > 0.25));
        if finished && let Some(path) = self.options.screenshot.take() {
            self.renderer.request_capture(path);
        }
        if !self.options.smoke
            && (self.view.has_video || self.options.inputs.is_empty())
            && let Some(path) = self.options.screenshot.take()
        {
            self.renderer.request_capture(path);
        }
        let player = &self.player;
        self.renderer.render(&self.view, |target, dest| {
            player.transfer_frame(target, dest)
        })?;
        self.frames += 1;
        if self.view.has_video {
            self.video_frames += 1;
        }
        self.first_present_ms
            .get_or_insert(self.started.elapsed().as_secs_f64() * 1000.0);
        self.dirty = false;
        self.finish_online_smoke()?;
        if finished {
            if let Some(path) = &self.options.report {
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent).map_err(|e| fail(e.to_string()))?;
                }
                let report = serde_json::json!({
                    "passed": true,
                    "kind": if self.options.smoke_ui { "ui" } else { "playback" },
                    "rendered_frames": self.frames,
                    "video_frames_transferred": self.video_frames,
                    "playback_seconds": self.view.current_time,
                    "startup_to_first_present_ms": self.first_present_ms,
                    "graphics_backend": if self.renderer.is_software() { "D3D11 WARP" } else { "D3D11 hardware device" },
                    "hardware_decode_verified": false,
                    "architecture": std::env::consts::ARCH,
                });
                std::fs::write(
                    path,
                    serde_json::to_vec_pretty(&report).map_err(|e| fail(e.to_string()))?,
                )
                .map_err(|e| fail(e.to_string()))?;
            }
            self.closing = true;
        }
        Ok(())
    }
}

pub fn run() -> Result<()> {
    let started = Instant::now();
    let options = Options::parse()?;
    // SAFETY: Called before creating any HWND. The embedded manifest normally
    // already set this; ACCESS_DENIED simply means awareness is already fixed.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let _com = ComApartment::new()?;
    let _instance = if options.smoke {
        None
    } else {
        let Some(lock) = InstanceLock::acquire()? else {
            return Ok(());
        };
        Some(lock)
    };
    let _media_foundation = MediaFoundationGuard::startup()?;
    let events = Box::<WindowEvents>::default();
    // SAFETY: Window registration uses a static callback and class name. The
    // events pointer remains stable until after all windows and workers drop.
    let window = unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("RustTok.MainWindow");
        let atom = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            style: CS_HREDRAW | CS_VREDRAW,
            ..Default::default()
        });
        if atom == 0 {
            return Err(Error::from_thread());
        }
        Window(CreateWindowExW(
            WS_EX_ACCEPTFILES,
            class,
            w!("RustTok"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1140,
            860,
            None,
            None,
            Some(instance),
            Some((&*events as *const WindowEvents).cast()),
        )?)
    };
    let accessible = AccessibleWindow::new(window.0)?;
    let mut app = Application::new(window.0, options, started)?;
    // SAFETY: Live window, owned by this thread; messages are queued by WndProc.
    unsafe {
        DragAcceptFiles(window.0, true);
        let _ = ShowWindow(window.0, SW_SHOW);
    }
    app.render(&accessible)?;
    let mut message = MSG::default();
    let result = (|| -> Result<()> {
        while !app.closing {
            while let Some(event) = events.pop() {
                if let Err(error) = app.handle(event) {
                    app.cancel_slider_drag();
                    if app.options.smoke {
                        return Err(error);
                    }
                    app.view.status = format!("Operacja nie powiodła się: {error}");
                    app.dirty = true;
                }
            }
            if app.closing {
                break;
            }
            app.render(&accessible)?;
            if app.closing {
                break;
            }
            // SAFETY: Standard blocking Win32 message loop; no spin when idle.
            unsafe {
                let status = GetMessageW(&mut message, None, 0, 0).0;
                if status == -1 {
                    return Err(Error::from_thread());
                }
                if status == 0 {
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        Ok(())
    })();
    app.cancel_slider_drag();
    // SAFETY: Stop native timers before callback owners/window teardown.
    unsafe {
        let _ = KillTimer(Some(window.0), PLAYBACK_TIMER);
        let _ = KillTimer(Some(window.0), SMOKE_TIMER);
        let _ = KillTimer(Some(window.0), BROWSER_TIMER);
    }
    let _ = app.player.pause();
    if !app.options.smoke
        && let Err(error) = storage::save(&app.data_root, &app.state.session)
    {
        report_error(&error);
    }
    let smoke_root = app.options.smoke.then(|| app.data_root.clone());
    drop(app);
    if let Some(path) = smoke_root {
        let _ = std::fs::remove_dir_all(path);
    }
    result
}

pub fn report_error(message: &str) {
    if std::env::args().any(|arg| arg.starts_with("--smoke-")) {
        let args: Vec<_> = std::env::args_os().collect();
        if let Some(index) = args.iter().position(|arg| arg == "--report")
            && let Some(path) = args.get(index + 1)
        {
            let path = PathBuf::from(path);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) =
                serde_json::to_vec_pretty(&serde_json::json!({"passed":false,"error":message}))
            {
                let _ = std::fs::write(path, json);
            }
        }
        eprintln!("RustTok: {message}");
        return;
    }
    let message = wide(OsStr::new(message));
    // SAFETY: Null-terminated string is live throughout the modal call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            w!("RustTok"),
            MB_OK | MB_ICONERROR,
        );
    }
}
