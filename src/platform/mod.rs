//! Win32 shell. Window procedures enqueue values; only the outer event loop
//! mutates the application, avoiding reentrant `&mut App` aliases across COM.

pub mod accessibility;
mod account_dialog;
mod caption_controls;
mod dialogs;
mod fullscreen;
mod history;
mod interaction_smoke;
mod native_app;
mod playback_settings;
mod session_writer;
pub(crate) mod storage;
mod worker;
mod worker_cache;
mod worker_captions;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::{OsStr, OsString},
    io::Write,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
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
            MF_MEDIA_ENGINE_EVENT_SEEKED,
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
    app::{AppState, LibraryView},
    media::{MEDIA_EVENT_MESSAGE, MediaFoundationGuard, MediaPlayer, byte_stream::SourceHandle},
    network::cookies::CookieSession,
    renderer::Renderer,
    tiktok::{MediaSource, VideoQuality, client::BrowseRequest},
    ui::{Layout, NativePanel, NativeSection, PhotoView, UiAction, UiEntry, UiSnapshot},
};
use accessibility::{ACCESSIBILITY_ACTION_MESSAGE, ACCESSIBILITY_FOCUS_MESSAGE, AccessibleWindow};
use session_writer::{SESSION_SAVE_MESSAGE, SessionWriter};
use worker::{IoWorker, WORKER_MESSAGE, WorkerEvent};

const PLAYBACK_TIMER: usize = 1;
const SMOKE_TIMER: usize = 2;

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
    DisplayChanged,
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
    Wheel(i16, f32, f32),
    Drop(Vec<String>),
    Media(u32),
    Timer,
    Worker,
    SessionSaved,
    Activate(bool),
    Action(UiAction, usize),
    Focus(UiAction, usize),
    RootFocus,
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
                    | (Event::Move(..), Event::Move(..))
            )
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
                WM_DPICHANGED => {
                    let proposed = &*(lparam.0 as *const RECT);
                    if fullscreen::has_fullscreen_style(hwnd) {
                        let _ = fullscreen::fit_to_monitor(hwnd, Some(proposed));
                    } else {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            proposed.left,
                            proposed.top,
                            proposed.right - proposed.left,
                            proposed.bottom - proposed.top,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                    events.push(Event::Resize);
                    return LRESULT(0);
                }
                WM_DISPLAYCHANGE => {
                    events.push(Event::DisplayChanged);
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    if fullscreen::has_fullscreen_style(hwnd) {
                        info.ptMinTrackSize.x = 1;
                        info.ptMinTrackSize.y = 1;
                    } else {
                        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                        info.ptMinTrackSize.x = 760 * dpi / 96;
                        info.ptMinTrackSize.y = 560 * dpi / 96;
                    }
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
                    events.push(Event::Wheel(
                        (wparam.0 >> 16) as u16 as i16,
                        point.x as f32,
                        point.y as f32,
                    ));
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
                SESSION_SAVE_MESSAGE => {
                    events.push(Event::SessionSaved);
                    return LRESULT(0);
                }
                ACCESSIBILITY_ACTION_MESSAGE => {
                    if let Some(action) = accessibility::action_from_id(wparam.0) {
                        events.push(Event::Action(action, lparam.0 as usize));
                    }
                    return LRESULT(0);
                }
                ACCESSIBILITY_FOCUS_MESSAGE => {
                    if wparam.0 == 0 && lparam.0 == 0 {
                        events.push(Event::RootFocus);
                    } else if let Some(action) = accessibility::action_from_id(wparam.0) {
                        events.push(Event::Focus(action, lparam.0 as usize));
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
    caption_file: Option<PathBuf>,
    smoke: bool,
    smoke_ui: bool,
    report: Option<PathBuf>,
    screenshot: Option<PathBuf>,
    browse: Option<BrowseRequest>,
    library: bool,
    smoke_native: bool,
    smoke_photo: bool,
    smoke_resume: bool,
    smoke_interactive: bool,
    smoke_hold_ms: u64,
}

fn smoke_kind(argument: &OsStr) -> Option<&'static str> {
    match argument.to_str()? {
        "--smoke-test" => Some("playback"),
        "--smoke-ui" => Some("ui"),
        "--smoke-native" => Some("native_tiktok"),
        "--smoke-photo" => Some("native_photo"),
        "--smoke-resume" => Some("local_resume"),
        "--smoke-interactive" => Some("native_interactive"),
        _ => None,
    }
}

fn smoke_report_target(args: &[OsString]) -> Option<(&'static str, PathBuf)> {
    let kind = args.iter().find_map(|arg| smoke_kind(arg))?;
    let report = args.iter().position(|arg| arg == "--report")?;
    Some((kind, PathBuf::from(args.get(report + 1)?)))
}

fn save_smoke_report(path: &Path, report: &serde_json::Value) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| fail(error.to_string()))?;
    }
    let bytes = serde_json::to_vec_pretty(report).map_err(|error| fail(error.to_string()))?;
    let mut file = std::fs::File::create(path).map_err(|error| fail(error.to_string()))?;
    file.write_all(&bytes)
        .map_err(|error| fail(error.to_string()))?;
    file.sync_all().map_err(|error| fail(error.to_string()))
}

fn save_startup_smoke_failure(path: &Path, kind: &str, message: &str) -> Result<()> {
    let existing = std::fs::metadata(path)
        .ok()
        .filter(|metadata| metadata.len() <= 128 * 1024)
        .and_then(|_| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    if existing.as_ref().is_some_and(|report| {
        report["passed"] == false
            && report["process_id"] == std::process::id()
            && report["kind"] == kind
            && report["error"] == message
    }) {
        // run() has already saved the live engine and UI state. main() must
        // not overwrite that evidence after these objects have been dropped.
        return Ok(());
    }
    save_smoke_report(
        path,
        &serde_json::json!({
            "schema_version": 1, "passed": false, "kind": kind,
            "diagnostic_source": "startup", "stage": "initialization",
            "process_id": std::process::id(), "error": message,
        }),
    )
}

impl Options {
    fn parse() -> Result<Self> {
        let mut options = Self::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(argument) = args.next() {
            options.smoke |= smoke_kind(&argument).is_some();
            match argument.to_string_lossy().as_ref() {
                "--discover" => options.browse = Some(BrowseRequest::Discover),
                "--library" => options.library = true,
                "--captions" => {
                    if options.caption_file.is_some() {
                        return Err(fail("Podaj tylko jeden początkowy plik napisów."));
                    }
                    options.caption_file = Some(
                        args.next()
                            .ok_or_else(|| fail("--captions wymaga ścieżki pliku VTT/SRT."))?
                            .into(),
                    );
                }
                "--search" | "--profile" => {
                    let value = args
                        .next()
                        .ok_or_else(|| fail("Opcja wymaga tekstu."))?
                        .to_string_lossy()
                        .into_owned();
                    options.browse = Some(if argument == "--search" {
                        BrowseRequest::Search(value)
                    } else {
                        BrowseRequest::Profile(value)
                    });
                }
                "--smoke-native" => {
                    options.smoke_native = true;
                    options.browse = Some(BrowseRequest::Video(
                        "https://www.tiktok.com/@scout2015/video/6718335390845095173".into(),
                    ));
                }
                "--smoke-photo" => {
                    options.smoke_photo = true;
                    options.browse = Some(BrowseRequest::Video(
                        "https://www.tiktok.com/@chillezy/photo/7240568259186019630".into(),
                    ));
                }
                "--smoke-hold-ms" => {
                    options.smoke_hold_ms = args
                        .next()
                        .and_then(|v| v.to_str().and_then(|s| s.parse::<u64>().ok()))
                        .filter(|v| *v <= 5000)
                        .ok_or_else(|| fail("--smoke-hold-ms: zakres 0–5000."))?;
                }
                "--smoke-test" | "--smoke-resume" => {
                    options.smoke_resume = argument == "--smoke-resume";
                    options.inputs.push(
                        args.next()
                            .ok_or_else(|| {
                                fail("Test lokalnego odtwarzania wymaga ścieżki filmu.")
                            })?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                "--smoke-ui" => {
                    options.smoke_ui = true;
                }
                "--smoke-interactive" => options.smoke_interactive = true,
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
                other if other.starts_with("--") => {
                    return Err(fail(format!("Nieznana opcja: {other}")));
                }
                _ => options.inputs.push(argument.to_string_lossy().into_owned()),
            }
        }
        if let Some(request) = &options.browse {
            request.url().map_err(|e| fail(e.to_string()))?;
        }
        if options.browse.is_some()
            && (!options.inputs.is_empty() || options.smoke_ui || options.library)
        {
            return Err(fail(
                "Wybierz jeden tryb: odtwarzanie pliku, przeglądanie albo biblioteka.",
            ));
        }
        if options.smoke_hold_ms > 0 && !options.smoke {
            return Err(fail("--smoke-hold-ms jest opcją diagnostyczną."));
        }
        if options.caption_file.is_some() && (options.inputs.len() != 1 || options.browse.is_some())
        {
            return Err(fail(
                "--captions wymaga jednego jawnego źródła filmu: pliku lub linku.",
            ));
        }
        if options.smoke_resume
            && (options.inputs.len() != 1 || !Path::new(&options.inputs[0]).is_file())
        {
            return Err(fail("--smoke-resume wymaga istniejącego lokalnego filmu."));
        }
        if options.smoke_interactive
            && (options.inputs.len() != 1
                || options.report.is_none()
                || options.smoke_ui
                || options.smoke_native
                || options.smoke_photo
                || options.smoke_resume
                || options.browse.is_some())
        {
            return Err(fail(
                "--smoke-interactive wymaga jednego źródła i --report, bez innego trybu testu.",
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
    worker: IoWorker,
    session_writer: SessionWriter,
    session_save_generation: u64,
    history: history::HistoryRuntime,
    captions: crate::app::captions::CaptionState,
    fullscreen: Option<fullscreen::WindowedState>,
    fullscreen_smoke: fullscreen::SmokeState,
    media_load_count: u64,
    selected_quality: VideoQuality,
    quality_post_key: Option<String>,
    quality_smoke: playback_settings::QualitySmoke,
    interaction_smoke: interaction_smoke::InteractionSmoke,
    cache_clear: playback_settings::CacheClearState,
    cookies: CookieSession,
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
    timer_interval_ms: Option<u32>,
    import_generation: Option<u64>,
    cache_generation: Option<u64>,
    browse_generation: Option<u64>,
    play_generation: Option<u64>,
    photo_generation: Option<u64>,
    photo_audio_generation: Option<u64>,
    photo_audio_post: Option<String>,
    photo_audio_load_count: u32,
    photo_audio_navigation: Option<(f64, f64)>,
    photo_first_capture_done: bool,
    streaming_generation: Option<u64>,
    active_stream: Option<SourceHandle>,
    stream_fallback_used: bool,
    first_frame_stream_bytes: Option<(u64, u64, bool)>,
    first_frame_media_source_kind: Option<&'static str>,
    first_frame_video_id: Option<String>,
    first_frame_stream_fallback_used: Option<bool>,
    photo_fingerprint: Option<u64>,
    photo_presented: Vec<(usize, u64)>,
    native_data: native_app::NativeData,
    cached: HashMap<String, PathBuf>,
    active_cached_path: Option<PathBuf>,
    options: Options,
    started: Instant,
    first_present_ms: Option<f64>,
    first_video_frame_ms: Option<f64>,
    frames: u64,
    video_frames: u64,
    wheel_remainder: i32,
    slider_drag: Option<SliderDrag>,
    last_accessibility_update: Instant,
    last_accessibility_focus: Option<UiAction>,
    smoke_finished_at: Option<Instant>,
    smoke_stage: &'static str,
    last_media_event: Option<u32>,
}

impl Application {
    fn new(hwnd: HWND, options: Options, started: Instant) -> Result<Self> {
        let data_root = if options.smoke {
            std::env::temp_dir().join(format!("RustTok-smoke-{}", std::process::id()))
        } else {
            storage::data_directory()?
        };
        let (mut session, mut warning) = if options.smoke {
            (Default::default(), None)
        } else {
            match storage::load(&data_root) {
                Ok(session) => (session, None),
                Err(error) => (Default::default(), Some(error)),
            }
        };
        if options.smoke_interactive {
            session.muted = true;
        }
        let cookies = if options.smoke {
            CookieSession::default()
        } else {
            match storage::load_account_session(&data_root) {
                Ok(session) => session.unwrap_or_default(),
                Err(error) => {
                    warning.get_or_insert(error);
                    CookieSession::default()
                }
            }
        };
        let renderer = Renderer::new(hwnd)?;
        let player = MediaPlayer::new(renderer.device(), hwnd)?;
        player.set_loop(true)?;
        player.set_volume(session.volume as f64)?;
        player.set_muted(session.muted)?;
        let worker = IoWorker::new(hwnd, data_root.join("cache"), cookies.clone())
            .map_err(|e| fail(e.to_string()))?;
        let session_writer =
            SessionWriter::new(data_root.clone(), hwnd).map_err(|error| fail(error.to_string()))?;
        let mut app = Self {
            worker,
            session_writer,
            session_save_generation: 0,
            history: history::HistoryRuntime::default(),
            captions: crate::app::captions::CaptionState::default(),
            fullscreen: None,
            fullscreen_smoke: fullscreen::SmokeState::default(),
            media_load_count: 0,
            selected_quality: VideoQuality::Auto,
            quality_post_key: None,
            quality_smoke: playback_settings::QualitySmoke::default(),
            interaction_smoke: interaction_smoke::InteractionSmoke::default(),
            cache_clear: playback_settings::CacheClearState::default(),
            cookies,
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
            timer_interval_ms: None,
            import_generation: None,
            cache_generation: None,
            browse_generation: None,
            play_generation: None,
            photo_generation: None,
            photo_audio_generation: None,
            photo_audio_post: None,
            photo_audio_load_count: 0,
            photo_audio_navigation: None,
            photo_first_capture_done: false,
            streaming_generation: None,
            active_stream: None,
            stream_fallback_used: false,
            first_frame_stream_bytes: None,
            first_frame_media_source_kind: None,
            first_frame_video_id: None,
            first_frame_stream_fallback_used: None,
            photo_fingerprint: None,
            photo_presented: Vec::new(),
            native_data: native_app::NativeData::default(),
            cached: HashMap::new(),
            active_cached_path: None,
            options,
            started,
            first_present_ms: None,
            first_video_frame_ms: None,
            frames: 0,
            video_frames: 0,
            wheel_remainder: 0,
            slider_drag: None,
            last_accessibility_update: started,
            last_accessibility_focus: None,
            smoke_finished_at: None,
            smoke_stage: "initializing",
            last_media_event: None,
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
        if app.options.smoke_ui {
            if let Some(path) = app.options.screenshot.clone() {
                app.renderer.request_capture(path);
            }
        } else if !app.options.inputs.is_empty() {
            app.import(app.options.inputs.clone());
        } else if let Some(request) = app.options.browse.clone() {
            app.smoke_stage = "public_post_download";
            app.browse(request)?;
        } else if !app.options.library && !app.options.smoke {
            app.browse(BrowseRequest::Discover)?;
        }
        Ok(app)
    }

    fn layout(&self) -> Layout {
        Layout::new(
            self.width as f32 / self.scale,
            self.height as f32 / self.scale,
        )
        .with_view(&self.view)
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
        if minimized && !self.minimized && self.active_source {
            self.player.pause()?;
        } else if !minimized
            && self.minimized
            && self.active_source
            && self.wants_play
            && self.player.is_ready()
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
        self.view_dirty = true;
        self.dirty = true;
        self.update_timer();
        Ok(())
    }

    fn update_timer(&mut self) {
        let interval = (!self.minimized
            && self.active_source
            && (!self.player.is_paused() || self.history.waiting_for_seek()))
        .then(|| {
            if self.view.photo.is_none() && self.player.has_video() {
                16
            } else {
                250
            }
        });
        if interval == self.timer_interval_ms {
            return;
        }
        // SAFETY: Timer is attached to our HWND, never stores references, and is
        // disabled whenever playback is paused/minimized and on shutdown.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), PLAYBACK_TIMER);
            self.timer_interval_ms = None;
            if let Some(interval) = interval
                && SetTimer(Some(self.hwnd), PLAYBACK_TIMER, interval, None) != 0
            {
                self.timer_interval_ms = Some(interval);
            }
        }
    }

    fn import(&mut self, inputs: Vec<String>) {
        if inputs.is_empty() || self.cache_clear_blocks_sources() {
            return;
        }
        if inputs.len() == 1 && crate::tiktok::validate_tiktok_url(inputs[0].trim()).is_ok() {
            if let Err(error) = self.browse(BrowseRequest::Video(inputs[0].trim().into())) {
                self.view.status = error.to_string();
                self.dirty = true;
            }
            return;
        }
        self.cancel_slider_drag();
        self.state.set_library_view(LibraryView::All);
        self.state.set_local_filter("");
        self.view.native.section = NativeSection::Library;
        self.native_data.request = None;
        self.native_data.profile = None;
        self.native_data.notice.clear();
        self.native_data.comments.clear();
        self.native_data.reply_thread = None;
        self.native_data.comment_video_id = None;
        self.native_data.comment_cursor = None;
        self.native_data.comments_have_more = false;
        self.native_data.detail_notice.clear();
        self.view.native.panel = NativePanel::Details;
        self.view.native.detail_offset = 0;
        self.browse_generation = None;
        self.play_generation = None;
        self.photo_generation = None;
        self.view.status = "Importowanie…".into();
        self.view.is_loading = !self.active_source;
        self.import_generation = Some(self.worker.import(inputs));
        self.cache_generation = None;
        self.dirty = true;
    }

    fn reset_media(&mut self) -> Result<()> {
        self.remember_history_progress(true)?;
        self.worker.cancel_captions();
        if self.captions.pending.is_some() {
            self.captions.disable();
        }
        self.captions.invalidate_text();
        self.view.timed_caption.clear();
        self.history.reset_selection();
        self.fullscreen_smoke.new_frame_ready = false;
        self.quality_smoke.new_frame_ready = false;
        self.native_data.reply_thread = None;
        if self.active_source {
            self.player.pause()?;
        }
        self.active_source = false;
        self.wants_play = false;
        self.worker.cancel_stream();
        if let Some(source) = self.active_stream.take() {
            source.close();
        }
        self.streaming_generation = None;
        self.stream_fallback_used = false;
        self.photo_generation = None;
        self.photo_audio_generation = None;
        self.photo_audio_post = None;
        self.photo_audio_load_count = 0;
        self.photo_audio_navigation = None;
        self.photo_first_capture_done = false;
        self.photo_fingerprint = None;
        self.photo_presented.clear();
        self.renderer.clear_photo();
        self.view.photo = None;
        self.view.has_video = false;
        self.view.has_audio = false;
        self.view.audio_loading = false;
        self.view.audio_status.clear();
        // Keep the last MF file pinned until another source replaces it. A
        // paused engine can still own its file while a photo is being shown.
        Ok(())
    }

    fn request_photo(&mut self, index: usize) {
        if self.cache_clear_blocks_sources() {
            return;
        }
        let Some(video) = self.state.current().cloned() else {
            return;
        };
        if !matches!(video.source, MediaSource::Photos(_)) {
            return;
        }
        let count = self
            .native_data
            .metadata
            .get(&video.id)
            .and_then(|metadata| metadata.photo.as_ref())
            .map_or(0, |photo| photo.images.len());
        if count != 0 && index >= count {
            return;
        }
        self.smoke_stage = "photo_download_decode";
        let cancelled_comments = self.browse_generation.is_some()
            && matches!(
                self.view.native.panel,
                NativePanel::Comments | NativePanel::Replies
            );
        if cancelled_comments {
            self.cancel_reply_request();
        }
        self.import_generation = None;
        self.cache_generation = None;
        self.browse_generation = None;
        self.play_generation = None;
        self.renderer.clear_photo();
        self.photo_fingerprint = None;
        self.view.photo = Some(PhotoView {
            post_identity: crate::app::video_key(&video),
            index,
            count,
            ready: false,
        });
        self.view.is_loading = true;
        self.view.has_video = false;
        self.view.status = format!("Pobieranie zdjęcia {}…", index + 1);
        if cancelled_comments {
            self.native_data.detail_notice =
                "Pobieranie komentarzy przerwano przy zmianie zdjęcia.".into();
        } else if !matches!(
            self.view.native.panel,
            NativePanel::Comments | NativePanel::Replies
        ) {
            self.native_data.detail_notice.clear();
        }
        self.photo_generation = Some(self.worker.photo(video, index));
        self.view_dirty = true;
        self.dirty = true;
    }

    fn write_smoke_failure(&self, error: &Error) -> Result<()> {
        if !self.options.smoke {
            return Ok(());
        }
        if self.options.smoke_interactive {
            return self.write_interaction_report(Some(error));
        }
        let Some(path) = &self.options.report else {
            return Ok(());
        };
        let mut report = serde_json::json!({
            "schema_version": 1,
            "passed": false,
            "kind": if self.options.smoke_ui { "ui" } else if self.options.smoke_photo { "native_photo" } else if self.options.smoke_native { "native_tiktok" } else if self.options.smoke_resume { "local_resume" } else { "playback" },
            "diagnostic_source": "application",
            "process_id": std::process::id(),
            "stage": self.smoke_stage,
            "error": error.to_string(),
            "error_hresult": format!("0x{:08X}", error.code().0 as u32),
            "elapsed_ms": self.started.elapsed().as_secs_f64() * 1000.0,
            "rendered_frames": self.frames,
            "video_frames_transferred": self.video_frames,
            "current_video_id": self.state.current().map(|video| &video.id),
            "photo_count": self.view.photo.as_ref().map(|photo| photo.count),
            "photo_index": self.view.photo.as_ref().map(|photo| photo.index),
            "photo_image_ready": self.view.photo.as_ref().is_some_and(|photo| photo.ready),
            "photo_indices_presented": self.photo_presented.iter().map(|(index,_)| *index).collect::<Vec<_>>(),
            "photo_pixel_fingerprints": self.photo_presented.iter().map(|(_,fingerprint)| format!("{fingerprint:016x}")).collect::<Vec<_>>(),
            "photo_first_capture_complete": self.photo_first_capture_done,
            "photo_audio_load_count": self.photo_audio_load_count,
            "photo_audio_seconds_before_navigation": self.photo_audio_navigation.map(|(before,_)| before),
            "photo_audio_seconds_after_navigation": self.photo_audio_navigation.map(|(_,after)| after),
            "photo_audio_audibility_verified": false,
            "photo_audio_status": self.view.audio_status,
            "playback_timer_interval_ms": self.timer_interval_ms,
            "active_source": self.active_source,
            "cached_source": self.active_cached_path.is_some(),
            "wants_play": self.wants_play,
            "browse_pending": self.browse_generation.is_some(),
            "photo_pending": self.photo_generation.is_some(),
            "photo_audio_pending": self.photo_audio_generation.is_some(),
            "last_media_event": self.last_media_event,
            "media_muted": self.player.is_muted(),
            "media_state": self.player.diagnostic_state(),
            "media_error": self.player.error_description(),
        });
        if let (serde_json::Value::Object(report), serde_json::Value::Object(fields)) = (
            &mut report,
            self.fullscreen_smoke
                .report(self.hwnd, self.media_load_count),
        ) {
            report.extend(fields);
        }
        if let (serde_json::Value::Object(report), serde_json::Value::Object(fields)) = (
            &mut report,
            self.quality_smoke
                .report(self.media_load_count, self.history.resumed_target),
        ) {
            report.extend(fields);
        }
        save_smoke_report(path, &report)
    }

    fn start_photo_audio(&mut self) -> Result<()> {
        let Some(video) = self.state.current().cloned() else {
            return Ok(());
        };
        let MediaSource::Photos(post) = &video.source else {
            return Ok(());
        };
        if self.photo_audio_post.as_ref() == Some(post) {
            return Ok(());
        }
        let music_url = self
            .native_data
            .metadata
            .get(&video.id)
            .and_then(|metadata| metadata.photo.as_ref())
            .and_then(|photo| photo.music.as_ref())
            .and_then(|music| music.url.clone());
        // Record this post once: an unavailable track is not retried by every
        // slide change, and an active track is never loaded a second time.
        self.photo_audio_post = Some(post.clone());
        if let Some(music_url) = music_url {
            self.smoke_stage = "photo_audio_download";
            self.view.audio_loading = true;
            self.view.audio_status = "Pobieranie dźwięku…".into();
            self.photo_audio_generation = Some(self.worker.photo_audio(
                video,
                music_url,
                self.active_cached_path.iter().cloned().collect(),
            ));
        } else {
            self.smoke_stage = "photo_audio_metadata";
            self.view.audio_status = "Serwis nie udostępnił ścieżki dźwiękowej.".into();
            if self.options.smoke_photo {
                return Err(fail("Próbka karuzeli nie zawiera dostępnej ścieżki audio."));
            }
        }
        self.view_dirty = true;
        self.dirty = true;
        Ok(())
    }

    fn refresh_media_flags(&mut self) {
        let ready = self.active_source && self.player.is_ready();
        self.view.has_video = ready
            && self.view.photo.is_none()
            && self.player.has_video()
            && !self.history.waiting_for_seek();
        self.view.has_audio = ready && self.player.has_audio();
    }

    fn fallback_to_cached_video(&mut self) -> Result<bool> {
        if self.cache_clear.blocking_sources
            || self.stream_fallback_used
            || self
                .active_stream
                .as_ref()
                .is_some_and(|source| source.snapshot().failed)
        {
            return Ok(false);
        }
        let Some(video) = self.state.current().cloned().filter(|video| {
            matches!(video.source, MediaSource::Https(_))
                && video
                    .original_url
                    .as_deref()
                    .is_some_and(|url| crate::tiktok::validate_tiktok_url(url).is_ok())
        }) else {
            return Ok(false);
        };
        self.stream_fallback_used = true;
        self.player.pause()?;
        self.worker.cancel_stream();
        if let Some(source) = self.active_stream.take() {
            source.close();
        }
        self.streaming_generation = None;
        self.active_source = false;
        self.view.has_video = false;
        self.view.is_loading = true;
        self.play_generation = Some(self.worker.prepare_cached_with_quality(
            video,
            self.active_cached_path.iter().cloned().collect(),
            self.selected_quality.clone(),
        ));
        self.view.status = "Próba odtworzenia po pełnym pobraniu pliku…".into();
        self.view_dirty = true;
        self.dirty = true;
        self.update_timer();
        Ok(true)
    }

    fn select(&mut self, index: usize) -> Result<()> {
        self.select_internal(index, false)
    }

    fn select_internal(&mut self, index: usize, force_prepare: bool) -> Result<()> {
        if self.cache_clear_blocks_sources() {
            return Ok(());
        }
        self.cancel_slider_drag();
        let Some(video) = self.state.session.videos.get(index).cloned() else {
            return Ok(());
        };
        let post_key = crate::app::video_key(&video);
        if self.quality_post_key.as_deref() != Some(post_key.as_str()) {
            self.selected_quality = VideoQuality::Auto;
            self.quality_post_key = Some(post_key);
        }
        let protected: Vec<_> = self.active_cached_path.iter().cloned().collect();
        self.worker.cancel();
        self.reset_media()?;
        self.import_generation = None;
        self.cache_generation = None;
        self.browse_generation = None;
        self.play_generation = None;
        self.view.native.panel = NativePanel::Details;
        self.view.native.detail_offset = 0;
        self.native_data.comments.clear();
        self.native_data.comment_video_id = None;
        self.native_data.comment_cursor = None;
        self.native_data.comments_have_more = false;
        self.native_data.detail_notice.clear();
        let mut source = video.source.as_player_source();
        self.active_source = false;
        let mut from_cache = false;
        if !force_prepare
            && self.cached_source_matches_quality(&video)
            && let MediaSource::Https(url) = &video.source
            && let Some(path) = self.cached.get(url).filter(|p| p.is_file())
        {
            source = MediaSource::Local(path.clone()).as_player_source();
            self.active_cached_path = Some(path.clone());
            from_cache = true;
        }
        self.state.session.selected = Some(index);
        if self
            .captions
            .select_post(Some(&crate::app::video_key(&video)))
        {
            self.worker.cancel_captions();
        }
        self.begin_history_selection(&video);
        if let Some(path) = self.options.caption_file.take() {
            self.choose_captions(crate::app::captions::CaptionChoice::Local(path))?;
        }
        self.reveal_selection = true;
        self.wants_play = true;
        self.view.has_video = false;
        self.view.is_loading = true;
        self.view_dirty = true;
        self.dirty = true;
        self.queue_session()?;
        if matches!(video.source, MediaSource::Photos(_)) {
            // Image zero is valid even when the live carousel is now shorter
            // than its saved metadata. Its returned count bounds the restore
            // before any image is presented or entered into history.
            self.request_photo(0);
            self.update_timer();
            return Ok(());
        }
        if !from_cache
            && matches!(video.source, MediaSource::Https(_))
            && video
                .original_url
                .as_deref()
                .is_some_and(|url| crate::tiktok::validate_tiktok_url(url).is_ok())
        {
            self.play_generation = Some(if self.selected_quality == VideoQuality::Auto {
                self.worker.prepare(video, protected)
            } else {
                self.worker
                    .prepare_with_quality(video, protected, self.selected_quality.clone())
            });
            self.view.status = "Pobieranie strumienia w natywnej sesji HTTPS…".into();
            self.update_timer();
            return Ok(());
        }
        if !from_cache {
            self.active_cached_path = None;
        }
        self.media_load_count = self.media_load_count.saturating_add(1);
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
        if self.view.photo.is_some()
            || self
                .active_stream
                .as_ref()
                .is_some_and(|source| !source.snapshot().complete)
        {
            return;
        }
        if self.import_generation.is_some()
            || self.cache_generation.is_some()
            || self.browse_generation.is_some()
            || self.play_generation.is_some()
            || self.options.smoke
            || self.cache_clear.request_id.is_some()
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
        self.cache_generation = Some(self.worker.prepare_cached(
            self.state.session.videos[next].clone(),
            self.active_cached_path.iter().cloned().collect(),
        ));
    }

    fn refresh_view(&mut self) {
        self.refresh_quality_label();
        let previous_reply_focus = match self.view.focused {
            Some(UiAction::OpenReplies(row)) => self
                .view
                .native
                .detail_reply_links
                .get(row)
                .and_then(Option::as_ref)
                .map(|link| (row, link.video_id.clone(), link.parent_id.clone())),
            _ => None,
        };
        let previous_focus = match self.view.focused {
            Some(UiAction::Select(row)) => self
                .view
                .entries
                .get(row)
                .map(|entry| (row, entry.identity.clone())),
            _ => None,
        };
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
                    identity: crate::app::video_key(video),
                    title: video.caption.clone(),
                    author: video.author.clone(),
                    bookmarked: self.state.is_bookmarked(video),
                    is_photo: matches!(video.source, MediaSource::Photos(_)),
                    resume_label: history::resume_label(
                        self.state
                            .session
                            .history_entry(&crate::app::video_key(video)),
                    ),
                }
            })
            .collect();
        if let Some((row, identity)) = previous_focus
            && self
                .view
                .entries
                .get(row)
                .is_none_or(|entry| entry.identity != identity)
        {
            self.view.focused = None;
        }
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
        let current_caption_key = self.state.current().map(crate::app::video_key);
        if self.captions.select_post(current_caption_key.as_deref()) {
            self.worker.cancel_captions();
            self.view.timed_caption.clear();
        }
        self.refresh_native_view();
        if let Some((row, video_id, parent_id)) = previous_reply_focus
            && self
                .view
                .native
                .detail_reply_links
                .get(row)
                .and_then(Option::as_ref)
                .is_none_or(|link| link.video_id != video_id || link.parent_id != parent_id)
        {
            self.view.focused = None;
        }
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
        let Some(drag) = self.slider_drag.take() else {
            return;
        };
        // SAFETY: Only release capture owned by this drag; another window may
        // already have taken it by the time WM_CAPTURECHANGED is processed.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
        self.view.hovered = None;
        if matches!(drag.target, SliderTarget::Volume)
            && let Err(error) = self.queue_session()
        {
            self.view.status = format!("Nie można zapisać głośności: {error}");
        }
        self.dirty = true;
    }

    fn action(&mut self, action: UiAction) -> Result<()> {
        if playback_settings::changes_source(action) && self.cache_clear_blocks_sources() {
            return Ok(());
        }
        if !matches!(action, UiAction::Seek(_) | UiAction::Volume(_)) {
            self.cancel_slider_drag();
        }
        match action {
            UiAction::ToggleFullscreen => self.toggle_fullscreen()?,
            UiAction::PlaybackSettings => self.playback_settings()?,
            UiAction::Account => {
                if self.options.smoke {
                    return Ok(());
                }
                let epoch_before = match self.cookies.epoch() {
                    Ok(epoch) => epoch,
                    Err(error) => {
                        self.view.status = error.to_string();
                        self.dirty = true;
                        return Ok(());
                    }
                };
                let playing = self.active_source && !self.player.is_paused();
                if self.active_source {
                    self.player.pause()?;
                }
                self.update_timer();
                let result =
                    account_dialog::open_account(self.hwnd, self.cookies.clone(), &self.data_root);
                let session_changed = !self
                    .cookies
                    .epoch()
                    .is_ok_and(|epoch| epoch == epoch_before);
                if session_changed {
                    self.worker.cancel();
                    self.reset_media()?;
                    self.import_generation = None;
                    self.cache_generation = None;
                    self.browse_generation = None;
                    self.play_generation = None;
                    self.native_data = native_app::NativeData::default();
                    self.state.session.selected = None;
                    self.state.result_keys = None;
                    self.state.bookmarks_only = false;
                    self.view.native.section = NativeSection::Library;
                    self.view.native.panel = NativePanel::Details;
                    self.view.native.detail_offset = 0;
                    self.view.is_loading = false;
                } else if playing
                    && self.active_source
                    && self.wants_play
                    && !self.minimized
                    && self.player.is_ready()
                {
                    self.player.play()?;
                }
                self.view.status = match result {
                    Ok(Some(identity)) => match identity.username.or(identity.display_name) {
                        Some(name) => format!("TikTok potwierdził sesję konta: {name}."),
                        None => "TikTok potwierdził sesję konta.".into(),
                    },
                    Ok(None) => "Okno konta zamknięte.".into(),
                    Err(error) => format!("Nie można otworzyć okna konta: {error}"),
                };
                self.view_dirty = true;
            }
            UiAction::PhotoPrevious | UiAction::PhotoNext => {
                if let Some(photo) = &self.view.photo {
                    let next = if action == UiAction::PhotoNext {
                        photo
                            .index
                            .checked_add(1)
                            .filter(|index| *index < photo.count)
                    } else {
                        photo.index.checked_sub(1)
                    };
                    if let Some(index) = next {
                        self.history.photo_selected();
                        self.request_photo(index);
                    }
                }
            }
            UiAction::Discover => self.browse(BrowseRequest::Discover)?,
            UiAction::Search => {
                if let Some(query) = dialogs::search(self.hwnd)? {
                    self.browse(BrowseRequest::Search(query))?;
                }
            }
            UiAction::OpenProfile => {
                let initial = self
                    .state
                    .current()
                    .map(|video| video.author.as_str())
                    .unwrap_or("");
                if let Some(handle) = dialogs::profile(self.hwnd, initial)? {
                    self.browse(BrowseRequest::Profile(handle))?;
                }
            }
            UiAction::RefreshFeed => {
                if let Some(request) = self.native_data.request.clone() {
                    self.browse(request)?;
                } else if self.view.photo.is_some() {
                    let index = self.view.photo.as_ref().map_or(0, |photo| photo.index);
                    self.request_photo(index);
                }
            }
            UiAction::ShowComments => {
                if self.view.native.panel == NativePanel::Replies {
                    self.back_to_comments();
                    return Ok(());
                }
                if self.play_generation.is_some() || self.photo_generation.is_some() {
                    self.view.status =
                        "Trwa przygotowanie materiału. Komentarze możesz otworzyć za chwilę."
                            .into();
                    self.dirty = true;
                    return Ok(());
                }
                if let Some(video) = self.state.current()
                    && video
                        .original_url
                        .as_deref()
                        .is_some_and(|url| crate::tiktok::validate_tiktok_url(url).is_ok())
                {
                    self.browse(BrowseRequest::Comments {
                        video_id: video.id.clone(),
                    })?;
                } else {
                    self.view.native.panel = NativePanel::Comments;
                    self.native_data.detail_notice =
                        "Komentarze są dostępne dla publicznego filmu TikToka.".into();
                    self.view_dirty = true;
                }
            }
            UiAction::MoreComments => {
                if let (Some(video_id), Some(cursor)) = (
                    self.native_data.comment_video_id.clone(),
                    self.native_data.comment_cursor.clone(),
                ) && self.native_data.comments_have_more
                    && self.browse_generation.is_none()
                {
                    self.browse(BrowseRequest::MoreComments { video_id, cursor })?;
                }
            }
            UiAction::OpenReplies(row) => self.open_replies(row)?,
            UiAction::BackToComments => self.back_to_comments(),
            UiAction::MoreReplies => self.more_replies()?,
            UiAction::CopyLink => {
                if let Some(url) = self
                    .state
                    .current()
                    .and_then(|video| video.original_url.as_ref())
                {
                    dialogs::copy_text(self.hwnd, url)?;
                    self.view.status = "Link skopiowany do schowka.".into();
                }
            }
            UiAction::ShowCapabilities | UiAction::ShowDetails => {
                if self.view.native.panel == NativePanel::Replies {
                    self.back_to_comments();
                }
                self.view.native.panel = if action == UiAction::ShowCapabilities {
                    NativePanel::Capabilities
                } else {
                    NativePanel::Details
                };
                self.view.native.detail_offset = 0;
                self.view_dirty = true;
            }
            UiAction::DetailsUp | UiAction::DetailsDown => {
                let maximum = self
                    .view
                    .native
                    .detail_lines
                    .len()
                    .saturating_sub(self.layout().detail_rows.len().max(1));
                self.view.native.detail_offset = if action == UiAction::DetailsDown {
                    (self.view.native.detail_offset + 1).min(maximum)
                } else {
                    self.view.native.detail_offset.saturating_sub(1)
                };
                self.view_dirty = true;
            }
            UiAction::OpenFile | UiAction::ImportUrl => {
                let playing = self.active_source && !self.player.is_paused();
                if self.active_source {
                    self.player.pause()?;
                }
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
                if playing && self.active_source && self.wants_play && !self.minimized {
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
                } else if action == UiAction::Next {
                    self.view.status = if self.state.result_keys.is_some() {
                        "Koniec dostępnego zestawu. Serwis nie udostępnił kolejnej strony filmów."
                    } else {
                        "Koniec listy."
                    }
                    .into();
                }
            }
            UiAction::Select(row) => {
                if let Some(index) = self.visible.get(self.list_offset + row).copied() {
                    self.select(index)?;
                }
            }
            UiAction::TogglePlayback => {
                if self.view.photo.is_some() && (!self.active_source || !self.player.is_ready()) {
                    if self.view.audio_loading || self.photo_generation.is_some() {
                        self.wants_play = !self.wants_play;
                        self.view.status = if self.wants_play {
                            "Dźwięk uruchomi się po przygotowaniu."
                        } else {
                            "Dźwięk pozostanie w pauzie po przygotowaniu."
                        }
                        .into();
                        self.dirty = true;
                    }
                    return Ok(());
                }
                if self.play_generation.is_some() {
                    self.wants_play = !self.wants_play;
                    self.view.status = if self.wants_play {
                        "Film uruchomi się po pobraniu."
                    } else {
                        "Film pozostanie w pauzie po pobraniu."
                    }
                    .into();
                } else if !self.active_source {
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
                self.queue_session()?;
                self.view_dirty = true;
            }
            UiAction::CyclePlaybackRate => {
                if self.active_source
                    && self.player.is_ready()
                    && (self.player.has_video() || self.player.has_audio())
                {
                    let next = crate::ui::next_playback_rate(self.view.playback_rate);
                    self.player.set_playback_rate(next)?;
                    let actual = self.player.playback_rate();
                    if !actual.is_finite() || (actual - next).abs() > 0.000_001 {
                        return Err(fail(
                            "Silnik nie potwierdził wybranej prędkości odtwarzania.",
                        ));
                    }
                    self.view.playback_rate = next;
                    self.view.status = format!(
                        "Prędkość {} • R: zmień prędkość",
                        crate::ui::format_playback_rate(next)
                    );
                    self.view_dirty = true;
                }
            }
            UiAction::ToggleBookmark => {
                let added = self.state.toggle_bookmark();
                if !added && self.state.bookmarks_only {
                    self.show_library(LibraryView::Saved)?;
                }
                self.queue_session()?;
                self.view_dirty = true;
            }
            UiAction::Seek(value) => {
                let duration = self.player.duration();
                if self.active_source
                    && self.player.is_ready()
                    && duration.is_finite()
                    && duration > 0.0
                {
                    self.player.seek(value as f64 * duration)?;
                    self.history.cancel_seek();
                }
            }
            UiAction::Volume(value) => {
                if value.is_finite() {
                    self.state.session.volume = value.clamp(0.0, 1.0);
                    self.state.session.muted = false;
                    self.player.set_volume(self.state.session.volume as f64)?;
                    self.player.set_muted(false)?;
                    if self.slider_drag.is_none() {
                        self.queue_session()?;
                    }
                    self.view_dirty = true;
                }
            }
            UiAction::ShowAll | UiAction::ShowLibrary | UiAction::ShowBookmarks => self
                .show_library(if action == UiAction::ShowBookmarks {
                    LibraryView::Saved
                } else {
                    LibraryView::All
                })?,
            UiAction::ShowHistory => self.show_library(LibraryView::History)?,
            UiAction::SearchLibrary => self.search_library()?,
            UiAction::ClearLibrarySearch => {
                if self.state.result_keys.is_none() {
                    self.state.set_local_filter("");
                    self.show_library(self.local_view())?;
                }
            }
            UiAction::ClearHistory => {
                if self.state.history_only && self.state.result_keys.is_none() {
                    self.state.session.clear_history();
                    self.queue_session()?;
                    self.show_library(LibraryView::History)?;
                    self.view.status =
                        "Wyczyszczono historię. Biblioteka i lokalne zakładki pozostały.".into();
                }
            }
            UiAction::RemoveLocal => {
                if self.state.result_keys.is_none() && self.state.current().is_some() {
                    self.worker.cancel();
                    self.reset_media()?;
                    self.import_generation = None;
                    self.browse_generation = None;
                    self.play_generation = None;
                    self.cache_generation = None;
                    if let Some(outcome) = self.state.remove_current() {
                        if !self
                            .state
                            .session
                            .videos
                            .iter()
                            .any(|video| video.id == outcome.removed.id)
                        {
                            self.native_data.metadata.remove(&outcome.removed.id);
                        }
                        self.native_data.comments.clear();
                        self.native_data.comment_video_id = None;
                        self.native_data.comment_cursor = None;
                        self.native_data.comments_have_more = false;
                        self.native_data.import_notice.clear();
                        self.native_data.detail_notice.clear();
                        self.view.native.panel = NativePanel::Details;
                        self.view.native.detail_offset = 0;
                        if let Some(index) = outcome.selected {
                            self.select(index)?;
                        } else {
                            self.view.is_loading = false;
                        }
                        self.queue_session()?;
                        self.view.status =
                            "Usunięto wpis z biblioteki. Plik i pobrany cache pozostają na dysku."
                                .into();
                        self.view_dirty = true;
                    }
                }
            }
            UiAction::ShowHelp => {
                let playing = self.active_source && !self.player.is_paused();
                if self.active_source {
                    self.player.pause()?;
                }
                self.update_timer();
                // SAFETY: Constant strings and a live owner window for a modal message.
                unsafe {
                    MessageBoxW(
                        Some(self.hwnd),
                        w!(
                            "Ctrl+T — publiczne posty TikToka\nCtrl+F — szukaj w bibliotece\nCtrl+Shift+F — szukaj na TikToku\nCtrl+H — lokalna historia\nDelete — usuń wpis biblioteki (plik pozostaje)\nCtrl+O — otwórz pliki / playlistę JSON\nCtrl+L — importuj link\nCtrl+V — importuj link ze schowka\nF5 — odśwież bieżący widok\nSpacja / K — odtwarzaj lub pauza\n↑ / ↓ — poprzedni / następny post\n← / → — zdjęcia karuzeli lub przewinięcie filmu o 5 sekund\nM — wyciszenie\nR — prędkość: 0,5× / 1× / 1,5× / 2×\nC — włącz / wyłącz napisy\nF11 — pełny ekran / powrót do okna\nCtrl+, — jakość wideo, napisy i cache\nB — lokalna zakładka\n+ / − — głośność\nTab / Shift+Tab — zmiana kontrolki\nEnter — aktywuj kontrolkę\nEsc — opuść pełny ekran; w oknie anuluj pobieranie\n\nCały interfejs jest natywny. Logowanie QR znajduje się w oknie Konto; odpowiedź serwisu określa jego dostępność. Aktualny zakres funkcji znajduje się w panelu Możliwości."
                        ),
                        w!("Skróty i możliwości — RustTok"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                if playing && self.active_source && self.wants_play && !self.minimized {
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
        if ctrl {
            if repeated {
                return Ok(());
            }
            match key {
                0x4f => self.action(UiAction::OpenFile)?,
                0x46 => self.action(if shift {
                    UiAction::Search
                } else {
                    UiAction::SearchLibrary
                })?,
                0x48 => self.action(UiAction::ShowHistory)?,
                0xbc => self.action(UiAction::PlaybackSettings)?,
                0x54 => self.action(UiAction::Discover)?,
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
                if self.view_dirty {
                    self.refresh_view();
                }
                if let Some(action) = self.view.focused
                    && self
                        .layout()
                        .action_bounds_view(&self.view, action)
                        .is_some()
                {
                    self.action(action)?;
                }
            }
            0x20 | 0x4b if !repeated => self.action(UiAction::TogglePlayback)?,
            0x26 => self.action(UiAction::Previous)?,
            0x28 => self.action(UiAction::Next)?,
            0x25 | 0x27 => {
                if self.view.photo.is_some() {
                    return self.action(if key == 0x25 {
                        UiAction::PhotoPrevious
                    } else {
                        UiAction::PhotoNext
                    });
                }
                let direction = if key == 0x25 { -5.0 } else { 5.0 };
                if self.active_source && self.player.is_ready() {
                    self.history.cancel_seek();
                    self.player
                        .seek((self.player.current_time() + direction).max(0.0))?;
                    self.dirty = true;
                }
            }
            0x4d if !repeated => self.action(UiAction::ToggleMute)?,
            0x43 if !repeated => self.toggle_captions()?,
            0x52 if !repeated => self.action(UiAction::CyclePlaybackRate)?,
            0x08 if !repeated && self.view.native.panel == NativePanel::Replies => {
                self.action(UiAction::BackToComments)?
            }
            0x42 if !repeated => self.action(UiAction::ToggleBookmark)?,
            0x2e if !repeated && self.state.result_keys.is_none() => {
                self.action(UiAction::RemoveLocal)?
            }
            0xbb | 0x6b => self.action(UiAction::Volume(self.state.session.volume + 0.05))?,
            0xbd | 0x6d => self.action(UiAction::Volume(self.state.session.volume - 0.05))?,
            0x70 if !repeated => self.action(UiAction::ShowHelp)?,
            0x74 if !repeated => self.action(UiAction::RefreshFeed)?,
            0x7a if !repeated => self.action(UiAction::ToggleFullscreen)?,
            0x1b if !repeated && self.fullscreen.is_some() => {
                self.action(UiAction::ToggleFullscreen)?
            }
            0x1b if !repeated => {
                if let Some(id) = self.cache_clear.request_id {
                    self.worker.cancel_cache_clear(id);
                    self.view.status = "Anulowanie czyszczenia cache…".into();
                    self.dirty = true;
                    return Ok(());
                }
                if self.captions.pending.is_some() {
                    self.disable_captions();
                    return Ok(());
                }
                let cancelling_command = self.import_generation.is_some()
                    || self.browse_generation.is_some()
                    || self.photo_generation.is_some();
                let stop_current_stream = !cancelling_command
                    && self
                        .active_stream
                        .as_ref()
                        .is_some_and(|source| !source.snapshot().complete);
                let cancel_photo_audio =
                    !cancelling_command && self.photo_audio_generation.is_some();
                if self.play_generation.is_some()
                    || self.cache_generation.is_some()
                    || stop_current_stream
                    || cancel_photo_audio
                {
                    self.worker.cancel_stream();
                }
                if stop_current_stream {
                    if self.active_source {
                        self.player.pause()?;
                    }
                    if let Some(source) = self.active_stream.take() {
                        source.close();
                    }
                    self.active_source = false;
                    self.wants_play = false;
                    self.streaming_generation = None;
                    self.view.has_video = false;
                    self.update_timer();
                }
                if cancel_photo_audio {
                    self.photo_audio_generation = None;
                    self.view.audio_loading = false;
                    self.view.audio_status = "Anulowano pobieranie dźwięku.".into();
                }
                self.worker.cancel();
                self.import_generation = None;
                self.cache_generation = None;
                self.browse_generation = None;
                self.play_generation = None;
                self.photo_generation = None;
                self.cancel_reply_request();
                self.native_data.detail_notice = "Anulowano pobieranie.".into();
                self.view.is_loading = self.active_source && !self.player.is_ready();
                self.view.status = "Anulowano import / pobieranie.".into();
                self.dirty = true;
                self.view_dirty = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle(&mut self, event: Event, accessible: &AccessibleWindow) -> Result<()> {
        match event {
            Event::Paint => self.dirty = true,
            Event::Resize => self.resize()?,
            Event::DisplayChanged => {
                if self.fullscreen.is_some() {
                    fullscreen::fit_to_monitor(self.hwnd, None)?;
                }
                self.resize()?;
            }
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
            Event::Wheel(delta, x, y) => {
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
                    } else if self
                        .layout()
                        .details
                        .is_some_and(|rect| rect.contains(x / self.scale, y / self.scale))
                    {
                        self.action(if forward {
                            UiAction::DetailsDown
                        } else {
                            UiAction::DetailsUp
                        })?;
                    } else {
                        self.action(if forward {
                            UiAction::Next
                        } else {
                            UiAction::Previous
                        })?;
                    }
                }
            }
            Event::Drop(paths) => self.import(paths),
            Event::Media(event) => {
                self.last_media_event = Some(event);
                // Old-source notifications may remain queued while the worker
                // prepares a newly selected clip. They must never restart it.
                if !self.active_source {
                    return Ok(());
                }
                if event == MF_MEDIA_ENGINE_EVENT_SEEKED.0 as u32 {
                    self.observe_resume_seeked();
                }
                if event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32
                    || event == MF_MEDIA_ENGINE_EVENT_LOADEDDATA.0 as u32
                {
                    if self.options.smoke_photo {
                        self.smoke_stage = "photo_audio_ready";
                    }
                    if self.view.photo.is_some()
                        && self.player.is_ready()
                        && (!self.player.has_audio() || self.player.has_video())
                    {
                        self.active_source = false;
                        self.wants_play = false;
                        let _ = self.player.pause();
                        self.view.has_audio = false;
                        self.view.audio_loading = false;
                        self.view.audio_status =
                            "Źródło karuzeli nie zawiera poprawnej ścieżki audio.".into();
                        self.view_dirty = true;
                        self.dirty = true;
                        self.update_timer();
                        if self.options.smoke_photo {
                            return Err(fail(&self.view.audio_status));
                        }
                        return Ok(());
                    }
                    if self.player.is_ready() {
                        self.apply_pending_resume()?;
                        let actual = self.player.playback_rate();
                        if !actual.is_finite()
                            || (actual - self.view.playback_rate).abs() > 0.000_001
                        {
                            self.player.set_playback_rate(self.view.playback_rate)?;
                        }
                        if self.wants_play && !self.minimized && self.player.is_paused() {
                            self.player.play()?;
                        }
                        if self.options.smoke_photo {
                            self.smoke_stage = "photo_audio_progress";
                        }
                    }
                    if self.view.photo.is_some() {
                        self.view.audio_loading = !self.player.is_ready();
                        if self.player.is_ready() {
                            self.view.audio_status.clear();
                        }
                    } else {
                        self.view.is_loading =
                            !self.player.is_ready() || self.history.waiting_for_seek();
                    }
                    self.view.status = if self.player.is_paused() {
                        "Pauza • natywny silnik Windows".into()
                    } else if self.renderer.is_software() {
                        "Odtwarzanie • grafika WARP".into()
                    } else {
                        "Odtwarzanie • natywny silnik Windows".into()
                    };
                    self.prefetch();
                } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
                    self.smoke_stage = "media_engine_error";
                    let Some(error) = self.player.error_description() else {
                        return Ok(());
                    };
                    if self.active_stream.is_some() && self.fallback_to_cached_video()? {
                        return Ok(());
                    }
                    self.cancel_slider_drag();
                    self.wants_play = false;
                    let _ = self.player.pause();
                    if self.view.photo.is_some() {
                        self.active_source = false;
                        self.view.has_audio = false;
                        self.view.audio_loading = false;
                        self.view.audio_status = format!("Dźwięk niedostępny: {error}");
                    } else {
                        self.view.is_loading = false;
                    }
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
                        WorkerEvent::CaptionsReady {
                            request_id,
                            video_key,
                            result,
                        } => {
                            self.accept_captions(request_id, &video_key, result);
                        }
                        WorkerEvent::CacheClearReady { request_id } => {
                            self.cache_clear_ready(request_id)
                        }
                        WorkerEvent::CacheCleared {
                            request_id,
                            outcome,
                        } => {
                            if self.cache_clear.request_id == Some(request_id) {
                                self.observe_interaction_cache(&outcome);
                            }
                            self.cache_cleared(request_id, outcome);
                        }
                        WorkerEvent::Imported { generation, result }
                            if self.import_generation == Some(generation) =>
                        {
                            self.import_generation = None;
                            match result {
                                Ok(videos) => {
                                    let outcome = self.state.append_with_outcome(videos);
                                    self.set_append_notice(outcome);
                                    self.queue_session()?;
                                    if let Some(index) = outcome.selected {
                                        self.select(index)?;
                                    } else {
                                        self.view.status = if outcome.skipped_capacity > 0 {
                                            self.native_data.import_notice.clone()
                                        } else {
                                            "Źródło nie zawiera filmów.".into()
                                        };
                                        self.view.is_loading = false;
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
                        WorkerEvent::Browsed {
                            generation,
                            request,
                            result,
                        } if self.browse_generation == Some(generation) => {
                            self.smoke_stage = "public_post_response";
                            self.browse_generation = None;
                            match result {
                                Ok(page) => self.received_page(request, page)?,
                                Err(error) => {
                                    if self.options.smoke {
                                        return Err(fail(error));
                                    }
                                    if matches!(request, BrowseRequest::Replies { .. }) {
                                        self.cancel_reply_request();
                                    }
                                    self.native_data.detail_notice = error.clone();
                                    self.view.status = error;
                                    self.view.is_loading =
                                        self.active_source && !self.player.is_ready();
                                    self.view_dirty = true;
                                    self.dirty = true;
                                }
                            }
                        }
                        WorkerEvent::PhotoReady {
                            generation,
                            index,
                            result,
                        } if self.photo_generation == Some(generation) => {
                            self.smoke_stage = "photo_download_decode";
                            self.photo_generation = None;
                            match result {
                                Ok(prepared) => {
                                    if self.state.current().is_none_or(|video| {
                                        video.source.as_player_source() != prepared.requested_source
                                            && crate::app::video_key(video)
                                                != crate::app::video_key(&prepared.video)
                                    }) {
                                        continue;
                                    }
                                    let count = prepared
                                        .metadata
                                        .photo
                                        .as_ref()
                                        .map_or(0, |photo| photo.images.len());
                                    if count == 0
                                        || prepared.index >= count
                                        || prepared.index != index
                                    {
                                        return Err(fail(
                                            "Nieprawidłowy indeks zwróconego zdjęcia.",
                                        ));
                                    }
                                    if self.options.smoke_photo && count < 2 {
                                        return Err(fail(
                                            "Próbka karuzeli nie zawiera dwóch dostępnych zdjęć.",
                                        ));
                                    }
                                    if let Some(desired) = self.history.photo_index(count)
                                        && desired != index
                                    {
                                        if let Some(current) = self.state.session.selected {
                                            self.state.session.videos[current] =
                                                prepared.video.clone();
                                        }
                                        self.native_data
                                            .metadata
                                            .insert(prepared.video.id.clone(), prepared.metadata);
                                        self.request_photo(desired);
                                        continue;
                                    }
                                    self.smoke_stage = "photo_upload";
                                    self.renderer.set_photo(&prepared.frame)?;
                                    self.history.photo_selected();
                                    self.photo_fingerprint = self.options.smoke_photo.then(|| {
                                        crate::tiktok::stable_hash(&prepared.frame.pixels)
                                    });
                                    let identity = crate::app::video_key(&prepared.video);
                                    if let Some(video) =
                                        self.state.session.videos.iter_mut().find(|video| {
                                            crate::app::video_key(video) == identity
                                                || video.source.as_player_source()
                                                    == prepared.requested_source
                                        })
                                    {
                                        *video = prepared.video.clone();
                                    }
                                    self.native_data
                                        .metadata
                                        .insert(prepared.video.id.clone(), prepared.metadata);
                                    self.view.photo = Some(PhotoView {
                                        post_identity: identity,
                                        index,
                                        count,
                                        ready: true,
                                    });
                                    self.view.is_loading = false;
                                    self.view.status = format!(
                                        "Zdjęcie {} z {} • ← / →: zdjęcia",
                                        index + 1,
                                        count
                                    );
                                    if !matches!(
                                        self.view.native.panel,
                                        NativePanel::Comments | NativePanel::Replies
                                    ) {
                                        self.native_data.detail_notice.clear();
                                    }
                                    self.start_photo_audio()?;
                                }
                                Err(error) => {
                                    if self.options.smoke {
                                        return Err(fail(error));
                                    }
                                    self.view.is_loading = false;
                                    self.view.status = error.clone();
                                    self.native_data.detail_notice = error;
                                }
                            }
                            self.view_dirty = true;
                            self.dirty = true;
                        }
                        WorkerEvent::PhotoAudioReady {
                            generation,
                            requested_post,
                            result,
                        } if self.photo_audio_generation == Some(generation) => {
                            self.smoke_stage = "photo_audio_download";
                            self.photo_audio_generation = None;
                            if self.photo_audio_post.as_deref() != Some(requested_post.as_str())
                                || self.state.current().is_none_or(|video| {
                                    !matches!(&video.source, MediaSource::Photos(post) if post == &requested_post)
                                }) {
                                continue;
                            }
                            if self.options.smoke_photo {
                                self.state.session.muted = true;
                                self.player.set_muted(true)?;
                            }
                            let loaded = result.and_then(|path| {
                                self.smoke_stage = "photo_audio_set_source";
                                self.media_load_count = self.media_load_count.saturating_add(1);
                                self.player
                                    .load(&MediaSource::Local(path.clone()).as_player_source())
                                    .map_err(|error| error.to_string())?;
                                Ok(path)
                            });
                            match loaded {
                                Ok(path) => {
                                    self.active_cached_path = Some(path);
                                    self.active_source = true;
                                    self.photo_audio_load_count =
                                        self.photo_audio_load_count.saturating_add(1);
                                    self.view.audio_loading = true;
                                    self.view.audio_status =
                                        "Przygotowanie dźwięku w Media Foundation…".into();
                                    self.smoke_stage = "photo_audio_loading";
                                }
                                Err(error) => {
                                    self.active_source = false;
                                    self.wants_play = false;
                                    self.view.has_audio = false;
                                    self.view.audio_loading = false;
                                    self.view.audio_status = format!("Dźwięk niedostępny: {error}");
                                    if self.options.smoke_photo {
                                        return Err(fail(error));
                                    }
                                }
                            }
                            self.view_dirty = true;
                            self.dirty = true;
                            self.update_timer();
                        }
                        WorkerEvent::StreamStarted {
                            generation,
                            video,
                            requested_source,
                            source,
                            metadata,
                        } if self.play_generation == Some(generation) => {
                            self.play_generation = None;
                            let identity = crate::app::video_key(&video);
                            if self.state.current().is_none_or(|current| {
                                crate::app::video_key(current) != identity
                                    && current.source.as_player_source() != requested_source
                            }) {
                                source.close();
                                continue;
                            }
                            if let Some(current) =
                                self.state.session.videos.iter_mut().find(|current| {
                                    crate::app::video_key(current) == identity
                                        || current.source.as_player_source() == requested_source
                                })
                            {
                                *current = video.clone();
                            }
                            if let Some(metadata) = metadata {
                                self.native_data.metadata.insert(video.id.clone(), metadata);
                            }
                            self.streaming_generation = Some(generation);
                            self.active_stream = Some(source.clone());
                            self.media_load_count = self.media_load_count.saturating_add(1);
                            if let Err(error) = self.player.load_stream(source) {
                                if !self.fallback_to_cached_video()? {
                                    return Err(error);
                                }
                                continue;
                            }
                            self.active_cached_path = None;
                            self.active_source = true;
                            self.view.is_loading = true;
                            self.view.status =
                                "Odtwarzanie rozpocznie się w trakcie pobierania…".into();
                            self.view_dirty = true;
                            self.dirty = true;
                        }
                        WorkerEvent::StreamFinished { generation, result }
                            if self.streaming_generation == Some(generation) =>
                        {
                            if let Err(error) = result {
                                self.player.pause()?;
                                self.active_source = false;
                                self.wants_play = false;
                                self.view.has_video = false;
                                self.view.is_loading = false;
                                self.view.status = error.clone();
                                self.native_data.detail_notice = error.clone();
                                if self.options.smoke {
                                    return Err(fail(error));
                                }
                            } else {
                                self.prefetch();
                            }
                            self.view_dirty = true;
                            self.dirty = true;
                            self.update_timer();
                        }
                        WorkerEvent::StreamStarted { source, .. } => source.close(),
                        WorkerEvent::Prepared { generation, result }
                            if self.play_generation == Some(generation)
                                || self.cache_generation == Some(generation) =>
                        {
                            let current = self.play_generation == Some(generation);
                            if current {
                                self.play_generation = None;
                            } else {
                                self.cache_generation = None;
                            }
                            match result {
                                Ok(prepared) => {
                                    let key = crate::app::video_key(&prepared.video);
                                    if let Some(video) =
                                        self.state.session.videos.iter_mut().find(|video| {
                                            crate::app::video_key(video) == key
                                                || video.source.as_player_source()
                                                    == prepared.requested_source
                                        })
                                    {
                                        *video = prepared.video.clone();
                                    }
                                    if let Some(metadata) = prepared.metadata {
                                        self.native_data
                                            .metadata
                                            .insert(prepared.video.id.clone(), metadata);
                                    }
                                    if !current || self.selected_quality == VideoQuality::Auto {
                                        self.cached.insert(
                                            prepared.requested_source,
                                            prepared.path.clone(),
                                        );
                                    }
                                    self.cached.insert(
                                        prepared.video.source.as_player_source(),
                                        prepared.path.clone(),
                                    );
                                    if current {
                                        self.media_load_count =
                                            self.media_load_count.saturating_add(1);
                                        self.player.load(
                                            &MediaSource::Local(prepared.path.clone())
                                                .as_player_source(),
                                        )?;
                                        self.active_cached_path = Some(prepared.path);
                                        self.active_source = true;
                                        self.view.is_loading = true;
                                        self.view.status =
                                            "Dekodowanie filmu przez natywny silnik Windows…"
                                                .into();
                                        self.view_dirty = true;
                                        self.dirty = true;
                                    }
                                }
                                Err(error) if current => {
                                    if self.options.smoke {
                                        return Err(fail(error));
                                    }
                                    self.view.status = error.clone();
                                    self.native_data.detail_notice = error;
                                    self.view.is_loading = false;
                                    self.wants_play = false;
                                    self.view_dirty = true;
                                    self.dirty = true;
                                }
                                Err(_) => {} // A speculative prefetch never hides the current video.
                            }
                        }
                        _ => {}
                    }
                    self.observe_interaction("worker_completion");
                }
            }
            Event::Timer => {
                self.remember_history_progress(false)?;
                if self.options.smoke
                    && self.started.elapsed()
                        > Duration::from_secs(
                            if self.options.smoke_native
                                || self.options.smoke_photo
                                || self.options.smoke_interactive
                            {
                                120
                            } else {
                                30
                            },
                        )
                {
                    return Err(fail(
                        "Test uruchomienia przekroczył limit bez poprawnie wyświetlonego materiału.",
                    ));
                }
                if let Some(finished) = self.smoke_finished_at
                    && finished.elapsed() >= Duration::from_millis(self.options.smoke_hold_ms)
                {
                    self.closing = true;
                }
                if self.active_source
                    && self.player.is_ready()
                    && !self.minimized
                    && self.view.photo.is_none()
                    && self.player.has_video()
                {
                    match self.player.poll_frame() {
                        Ok(true) => {
                            if self.options.smoke_resume {
                                self.fullscreen_smoke.new_frame_ready = true;
                            }
                            if self.options.smoke_native {
                                self.quality_smoke.new_frame_ready = true;
                            }
                            if self.options.smoke_interactive {
                                self.interaction_smoke.new_frame_ready = true;
                            }
                            self.observe_resume_frame();
                            self.dirty = true;
                        }
                        Ok(false) => {}
                        Err(error) => {
                            if self.active_stream.is_some() && self.fallback_to_cached_video()? {
                                return Ok(());
                            }
                            self.wants_play = false;
                            let _ = self.player.pause();
                            self.update_timer();
                            return Err(error);
                        }
                    }
                } else if self.active_source
                    && self.player.is_ready()
                    && !self.minimized
                    && self.player.has_audio()
                    && !self.player.is_paused()
                {
                    // Audio updates its clock at 250 ms. A photo never calls
                    // OnVideoStreamTick/TransferVideoFrame or starts a 60 Hz loop.
                    self.dirty = true;
                }
            }
            Event::Activate(active) => {
                if active {
                    self.dirty = true;
                } else {
                    self.cancel_slider_drag();
                }
            }
            Event::SessionSaved => self.handle_session_saved()?,
            Event::Action(action, revision) => {
                if self.view_dirty {
                    self.refresh_view();
                }
                self.refresh_media_flags();
                accessible.update(&self.view, &self.layout());
                if !accessible.validate_action(action, revision) {
                    return Ok(());
                }
                self.cancel_slider_drag();
                if self.options.smoke_interactive {
                    self.observe_interaction(&format!("uia_before:{action:?}"));
                }
                self.action(action)?;
                if self.options.smoke_interactive {
                    self.observe_interaction(&format!("uia_after:{action:?}"));
                }
            }
            Event::Focus(action, revision) => {
                if self.view_dirty {
                    self.refresh_view();
                }
                self.refresh_media_flags();
                accessible.update(&self.view, &self.layout());
                if !accessible.validate_action(action, revision) {
                    return Ok(());
                }
                self.cancel_slider_drag();
                self.view.focused = Some(action);
                self.dirty = true;
                // SAFETY: Focus belongs to the application window on this thread.
                let _ = unsafe { SetFocus(Some(self.hwnd)) };
            }
            Event::RootFocus => {
                self.cancel_slider_drag();
                self.view.focused = None;
                self.dirty = true;
                // SAFETY: UIA requested focus on this live native root HWND.
                let _ = unsafe { SetFocus(Some(self.hwnd)) };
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
        self.apply_pending_resume()?;
        self.refresh_media_flags();
        if self.view_dirty {
            self.refresh_view();
        }
        let media_clock = if self.active_source {
            self.player.current_time()
        } else {
            0.0
        };
        self.view.current_time = media_clock;
        self.view.duration = if self.active_source {
            self.player.duration()
        } else {
            self.state
                .current()
                .and_then(|video| video.duration)
                .unwrap_or(0.0)
        };
        if let Some(SliderDrag {
            target: SliderTarget::Seek,
            fraction,
        }) = self.slider_drag
        {
            self.view.current_time = self.view.duration * f64::from(fraction);
        }
        self.view.paused = self.player.is_paused();
        let captions_changed = self.refresh_captions(media_clock);
        if metadata_changed
            || captions_changed
            || self.last_accessibility_focus != self.view.focused
            || self.last_accessibility_update.elapsed() >= Duration::from_millis(250)
        {
            accessible.update(&self.view, &self.layout());
            self.last_accessibility_update = Instant::now();
            self.last_accessibility_focus = self.view.focused;
        }
        let photo_ready = self.view.photo.as_ref().is_some_and(|photo| photo.ready);
        let photo_audio_ready = self.options.smoke_photo
            && self.active_source
            && self.view.has_audio
            && !self.player.has_video()
            && self.player.is_ready();
        let photo_audio_continuity = photo_audio_ready
            && self.photo_audio_load_count == 1
            && self.timer_interval_ms == Some(250)
            && self.photo_audio_navigation.is_some_and(|(before, after)| {
                before.is_finite()
                    && after.is_finite()
                    && before > 0.5
                    && after + 0.02 >= before
                    && self.view.current_time >= before + 0.1
                    && self.view.current_time + 0.02 >= after
            });
        let photo_smoke_finished = self.options.smoke_photo
            && photo_audio_continuity
            && self
                .view
                .photo
                .as_ref()
                .is_some_and(|photo| photo.ready && photo.index == 1)
            && self.photo_presented.iter().any(|(index, fingerprint)| {
                *index == 0
                    && self
                        .photo_fingerprint
                        .is_some_and(|current| current != *fingerprint)
            });
        let finished = self.options.smoke
            && !self.options.smoke_interactive
            && self.smoke_finished_at.is_none()
            && (self.options.smoke_ui
                || photo_smoke_finished
                || (self.options.smoke_resume
                    && self.history.smoke.complete
                    && self.fullscreen_smoke.verified)
                || (!self.options.smoke_resume
                    && (!self.options.smoke_native || self.quality_smoke.finished())
                    && self.view.has_video
                    && self.video_frames >= 8
                    && self.view.current_time
                        > if self.options.smoke_native { 2.0 } else { 0.25 }));
        if finished && let Some(path) = self.options.screenshot.take() {
            self.renderer.request_capture(path);
        }
        let capture_first_photo = photo_audio_ready
            && self.view.current_time > 0.5
            && !self.photo_first_capture_done
            && self
                .view
                .photo
                .as_ref()
                .is_some_and(|photo| photo.ready && photo.index == 0);
        if capture_first_photo && let Some(path) = &self.options.screenshot {
            let stem = path
                .file_stem()
                .unwrap_or_else(|| OsStr::new("native-photo"))
                .to_string_lossy();
            self.renderer
                .request_capture(path.with_file_name(format!("{stem}-first.bmp")));
        }
        if !self.options.smoke
            && (self.view.has_video || photo_ready || self.options.inputs.is_empty())
            && let Some(path) = self.options.screenshot.take()
        {
            self.renderer.request_capture(path);
        }
        let player = &self.player;
        let render_result = self.renderer.render(&self.view, |target, dest| {
            player.transfer_frame(target, dest)
        });
        if let Err(error) = render_result {
            self.smoke_stage = if capture_first_photo {
                "photo_first_capture"
            } else if finished && self.options.smoke_photo {
                "photo_final_capture"
            } else {
                "native_render"
            };
            return Err(error);
        }
        if capture_first_photo {
            self.photo_first_capture_done = true;
        }
        self.frames += 1;
        if self.view.has_video {
            self.video_frames += 1;
            if self.first_video_frame_ms.is_none() {
                self.first_frame_media_source_kind = Some(if self.active_stream.is_some() {
                    "progressive_stream"
                } else if self.active_cached_path.is_some() {
                    "disk_cache"
                } else {
                    "direct_media"
                });
                self.first_frame_video_id = self.state.current().map(|video| video.id.clone());
                self.first_frame_stream_fallback_used = Some(self.stream_fallback_used);
            }
            if self.first_video_frame_ms.is_none()
                && let Some(source) = &self.active_stream
            {
                let snapshot = source.snapshot();
                self.first_frame_stream_bytes = Some((
                    snapshot.downloaded_bytes,
                    snapshot.total_bytes,
                    snapshot.complete,
                ));
            }
            self.first_video_frame_ms
                .get_or_insert(self.started.elapsed().as_secs_f64() * 1000.0);
        }
        if self.options.smoke_photo
            && let Some(photo) = self.view.photo.as_ref().filter(|photo| photo.ready)
            && let Some(fingerprint) = self.photo_fingerprint
            && !self
                .photo_presented
                .iter()
                .any(|(index, _)| *index == photo.index)
        {
            self.photo_presented.push((photo.index, fingerprint));
        }
        self.first_present_ms
            .get_or_insert(self.started.elapsed().as_secs_f64() * 1000.0);
        self.dirty = false;
        self.observe_interaction_present();
        self.record_history_after_present()?;
        self.advance_resume_smoke_after_present()?;
        self.advance_fullscreen_smoke_after_present()?;
        self.advance_quality_smoke_after_present()?;
        if finished {
            if self.options.smoke_photo {
                self.smoke_stage = "photo_final_clock";
                // The final audio sample follows the actual Present of image
                // two, rather than the earlier frame-preparation timestamp.
                self.view.current_time = self.player.current_time();
                if !self.view.current_time.is_finite()
                    || self.photo_audio_navigation.is_none_or(|(before, after)| {
                        self.view.current_time < before + 0.1
                            || self.view.current_time + 0.02 < after
                    })
                {
                    return Err(fail(
                        "Zegar dźwięku nie zachował ciągłości po prezentacji zdjęcia.",
                    ));
                }
            }
            if self.options.smoke_resume {
                self.view.current_time = self.player.current_time();
                if !self.history.smoke.complete
                    || !self.fullscreen_smoke.verified
                    || self.player.is_seeking()
                    || self
                        .history
                        .resumed_target
                        .is_none_or(|target| self.view.current_time < target + 0.5)
                {
                    return Err(fail(
                        "Test wznowienia nie potwierdził pozycji po końcowym Present.",
                    ));
                }
            }
            if let Some(path) = &self.options.report {
                self.smoke_stage = "write_success_report";
                let mut report = serde_json::json!({
                    "schema_version": 1,
                    "passed": true,
                    "stage": "complete",
                    "process_id": std::process::id(),
                    "kind": if self.options.smoke_ui { "ui" } else if self.options.smoke_photo { "native_photo" } else if self.options.smoke_native { "native_tiktok" } else if self.options.smoke_resume { "local_resume" } else { "playback" },
                    "rendered_frames": self.frames,
                    "video_frames_transferred": self.video_frames,
                    "playback_seconds": self.view.current_time,
                    "startup_to_first_present_ms": self.first_present_ms,
                    "startup_to_first_video_frame_ms": self.first_video_frame_ms,
                    "graphics_backend": if self.renderer.is_software() { "D3D11 WARP" } else { "D3D11 hardware device" },
                    "hardware_decode_verified": false,
                    "architecture": std::env::consts::ARCH,
                    "browser_engine": false,
                    "native_ui": true,
                    "native_https": self.options.smoke_native || self.options.smoke_photo,
                    "public_video_count": self.state.session.videos.len(),
                    "current_video_id": self.state.current().map(|video| &video.id),
                    "playback_from_cache": self.active_source && self.active_cached_path.is_some(),
                    "media_source_kind": if photo_ready { "native_photo" } else if self.active_stream.is_some() { "progressive_stream" } else if self.active_cached_path.is_some() && self.active_source { "disk_cache" } else if self.active_source { "direct_media" } else { "none" },
                    "first_frame_downloaded_bytes": self.first_frame_stream_bytes.map(|(bytes,_,_)| bytes),
                    "first_frame_total_bytes": self.first_frame_stream_bytes.map(|(_,total,_)| total),
                    "first_frame_before_download_complete": self.first_frame_stream_bytes.map(|(bytes,total,complete)| !complete && bytes < total),
                    "stream_fallback_used": self.stream_fallback_used,
                    "photo_count": self.view.photo.as_ref().map(|photo| photo.count),
                    "photo_index": self.view.photo.as_ref().map(|photo| photo.index),
                    "photo_indices_presented": self.photo_presented.iter().map(|(index,_)| *index).collect::<Vec<_>>(),
                    "photo_pixel_fingerprints": self.photo_presented.iter().map(|(_,fingerprint)| format!("{fingerprint:016x}")).collect::<Vec<_>>(),
                    "photo_navigation_verified": photo_smoke_finished,
                    "photo_audio_verified": photo_smoke_finished && photo_audio_continuity,
                    "photo_audio_has_audio": self.options.smoke_photo && self.active_source && self.player.has_audio(),
                    "photo_audio_has_video": self.options.smoke_photo && self.active_source && self.player.has_video(),
                    "photo_audio_load_count": self.photo_audio_load_count,
                    "photo_audio_seconds_before_navigation": self.photo_audio_navigation.map(|(before,_)| before),
                    "photo_audio_seconds_after_navigation": self.photo_audio_navigation.map(|(_,after)| after),
                    "photo_audio_seconds_after_second_image": photo_smoke_finished.then_some(self.view.current_time),
                    "photo_audio_continuity_verified": photo_audio_continuity,
                    "photo_audio_audibility_verified": false,
                    "photo_audio_muted": self.options.smoke_photo && self.player.is_muted(),
                    "playback_timer_interval_ms": self.timer_interval_ms,
                    "account_features_verified": false,
                });
                let resume_fields = serde_json::json!({
                    "first_frame_media_source_kind": self.first_frame_media_source_kind,
                    "first_frame_video_id": self.first_frame_video_id,
                    "first_frame_stream_fallback_used": self.first_frame_stream_fallback_used,
                    "resume_verified": self.options.smoke_resume && self.history.smoke.complete,
                    "resume_dpapi_round_trip_verified": self.history.smoke.round_trip_verified,
                    "resume_saved_seconds": self.history.smoke.saved_seconds,
                    "resume_target_seconds": self.history.resumed_target,
                    "resume_first_present_seconds": self.history.smoke.first_present_seconds,
                    "resume_final_seconds": self.options.smoke_resume.then_some(self.view.current_time),
                    "resume_duration_seconds": self.options.smoke_resume.then_some(self.player.duration()),
                    "resume_frames_presented": self.history.smoke.frames_after_resume,
                    "resume_seek_completed": self.history.resumed_time.is_some() && !self.history.waiting_for_seek() && !self.player.is_seeking(),
                    "history_initially_empty": self.history.smoke.initial_history_empty,
                    "history_entry_count": self.state.session.history.len(),
                });
                if let (serde_json::Value::Object(report), serde_json::Value::Object(fields)) =
                    (&mut report, resume_fields)
                {
                    report.extend(fields);
                }
                if let (serde_json::Value::Object(report), serde_json::Value::Object(fields)) = (
                    &mut report,
                    self.fullscreen_smoke
                        .report(self.hwnd, self.media_load_count),
                ) {
                    report.extend(fields);
                }
                if let (serde_json::Value::Object(report), serde_json::Value::Object(fields)) = (
                    &mut report,
                    self.quality_smoke
                        .report(self.media_load_count, self.history.resumed_target),
                ) {
                    report.extend(fields);
                }
                save_smoke_report(path, &report)?;
            }
            self.smoke_stage = "complete";
            self.smoke_finished_at = Some(Instant::now());
            self.closing = self.options.smoke_hold_ms == 0;
        } else if self.options.smoke_photo
            && self.smoke_finished_at.is_none()
            && self.photo_first_capture_done
            && self.photo_audio_navigation.is_none()
            && self
                .view
                .photo
                .as_ref()
                .is_some_and(|photo| photo.ready && photo.index == 0)
            && self.photo_presented.iter().any(|(index, _)| *index == 0)
        {
            // Exercise normal navigation only once real audio has advanced.
            // Both the source-load count and immediate clock must stay intact.
            self.smoke_stage = "photo_navigation";
            let before = self.player.current_time();
            self.action(UiAction::PhotoNext)?;
            self.smoke_stage = "photo_navigation_clock";
            let after = self.player.current_time();
            if self.photo_audio_load_count != 1
                || !self.active_source
                || !before.is_finite()
                || !after.is_finite()
                || before <= 0.5
                || after + 0.02 < before
            {
                return Err(fail(
                    "Zmiana zdjęcia przerwała lub ponownie załadowała dźwięk.",
                ));
            }
            self.photo_audio_navigation = Some((before, after));
        }
        Ok(())
    }
}

fn fit_initial_window(hwnd: HWND) -> Result<()> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };

    // SAFETY: The hidden HWND belongs to this thread. Fit only its initial
    // outer rectangle; later resizing and fullscreen keep their own policies.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect)?;
        let work = info.rcWork;
        let width = (rect.right - rect.left).min(work.right - work.left);
        let height = (rect.bottom - rect.top).min(work.bottom - work.top);
        if width <= 0 || height <= 0 {
            return Err(fail("Nieprawidłowy obszar roboczy monitora."));
        }
        let left = rect.left.clamp(work.left, work.right - width);
        let top = rect.top.clamp(work.top, work.bottom - height);
        if left != rect.left
            || top != rect.top
            || width != rect.right - rect.left
            || height != rect.bottom - rect.top
        {
            SetWindowPos(
                hwnd,
                None,
                left,
                top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
        }
    }
    Ok(())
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
            WS_OVERLAPPEDWINDOW,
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
    fit_initial_window(window.0)?;
    let accessible = AccessibleWindow::new(window.0)?;
    let mut app = Application::new(window.0, options, started)?;
    // SAFETY: Live window, owned by this thread; messages are queued by WndProc.
    unsafe {
        DragAcceptFiles(window.0, true);
        let _ = ShowWindow(window.0, SW_SHOW);
    }
    let mut message = MSG::default();
    let mut result = (|| -> Result<()> {
        app.render(&accessible)?;
        while !app.closing {
            while let Some(event) = events.pop() {
                if let Err(error) = app.handle(event, &accessible) {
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
        if app.options.smoke_interactive {
            if let Some(path) = app.options.screenshot.take() {
                app.renderer.request_capture(path);
                app.dirty = true;
                app.render(&accessible)?;
                if app.renderer.capture_pending() {
                    return Err(fail("Nie wykonano końcowego zrzutu interaktywnego okna."));
                }
                app.interaction_smoke.capture_complete = true;
            }
            app.finish_interaction_smoke()?;
        }
        if app.options.smoke && app.smoke_finished_at.is_none() {
            return Err(fail(
                "Test zakończył się przed potwierdzeniem wszystkich wymaganych warunków.",
            ));
        }
        Ok(())
    })();
    if let Err(error) = app.remember_history_progress(true)
        && result.is_ok()
    {
        app.smoke_stage = "final_history_checkpoint";
        result = Err(error);
    }
    if let Err(error) = &result
        && let Err(report_error) = app.write_smoke_failure(error)
    {
        eprintln!("RustTok: failed to save smoke diagnostics: {report_error}");
    }
    app.cancel_slider_drag();
    // SAFETY: Stop native timers before callback owners/window teardown.
    unsafe {
        let _ = KillTimer(Some(window.0), PLAYBACK_TIMER);
        let _ = KillTimer(Some(window.0), SMOKE_TIMER);
    }
    let _ = app.player.pause();
    if let Err(error) = app.session_writer.finish(app.state.session.clone())
        && result.is_ok()
    {
        app.smoke_stage = "final_session_flush";
        let error = fail(error);
        let _ = app.write_smoke_failure(&error);
        result = Err(error);
    }
    let smoke_root = app.options.smoke.then(|| app.data_root.clone());
    drop(app);
    if let Some(path) = smoke_root {
        let _ = std::fs::remove_dir_all(path);
    }
    result
}

pub fn report_error(message: &str) {
    let args: Vec<_> = std::env::args_os().collect();
    if args.iter().any(|arg| smoke_kind(arg).is_some()) {
        if let Some((kind, path)) = smoke_report_target(&args)
            && let Err(error) = save_startup_smoke_failure(&path, kind, message)
        {
            eprintln!("RustTok: failed to save startup smoke diagnostics: {error}");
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

#[cfg(test)]
mod smoke_report_tests {
    use super::*;

    #[test]
    fn every_smoke_mode_reports_failure_and_preserves_live_diagnostics() -> Result<()> {
        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let directory = TestDirectory(std::env::temp_dir().join(format!(
            "RustTok-report-test-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        let path = directory.0.join("raport-zdjęć.json");
        for (switch, expected_kind) in [
            ("--smoke-test", "playback"),
            ("--smoke-ui", "ui"),
            ("--smoke-native", "native_tiktok"),
            ("--smoke-photo", "native_photo"),
            ("--smoke-resume", "local_resume"),
            ("--smoke-interactive", "native_interactive"),
        ] {
            let args = vec![
                OsString::from("rusttok"),
                OsString::from(switch),
                OsString::from("--report"),
                path.as_os_str().to_owned(),
            ];
            let (kind, target) =
                smoke_report_target(&args).expect("each smoke switch has a report target");
            assert_eq!(kind, expected_kind);
            assert_eq!(target, path);
            save_startup_smoke_failure(&target, kind, "Failure before engine creation")?;
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
            assert_eq!(saved["passed"], false);
            assert_eq!(saved["kind"], expected_kind);
        }
        assert!(smoke_kind(OsStr::new("--smoke-photo-extra")).is_none());
        assert!(
            smoke_report_target(&[OsString::from("--report"), path.as_os_str().to_owned()])
                .is_none()
        );
        let live = serde_json::json!({
            "passed": false, "kind": "native_photo", "process_id": std::process::id(),
            "stage": "photo_audio_set_source", "error": "Original failure",
            "media_state": {"has_audio": false, "ready_state": 0},
        });
        save_smoke_report(&path, &live)?;
        save_startup_smoke_failure(&path, "native_photo", "Original failure")?;
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved, live,
            "fallback must retain state captured before engine teardown"
        );
        save_smoke_report(
            &path,
            &serde_json::json!({"passed": true, "process_id": std::process::id()}),
        )?;
        save_startup_smoke_failure(&path, "native_photo", "Later failure")?;
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved["passed"], false,
            "an existing pass must not hide a later failure"
        );
        Ok(())
    }
}
