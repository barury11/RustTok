//! UI Automation providers for the custom-drawn controls.
//!
//! Provider callbacks only read an owned snapshot and post integer actions. They
//! never borrow application state or call the renderer from a COM worker thread.
// COM method names and matched SDK constants retain their Windows spellings.
#![allow(non_snake_case, non_upper_case_globals)]

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    marker::PhantomData,
    ptr,
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard},
};

use windows::{
    Win32::{
        Foundation::{
            E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HWND, LPARAM, LRESULT, POINT, S_OK,
            WPARAM,
        },
        Graphics::Gdi::ClientToScreen,
        System::{
            Com::SAFEARRAY,
            Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
            Variant::{VARIANT, VT_I4},
        },
        UI::{
            Accessibility::*,
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
                IsIconic, PostMessageW, WM_APP,
            },
        },
    },
    core::{
        BOOL, Error, HRESULT, IUnknown, IUnknown_Vtbl, IUnknownImpl, Interface, Result, implement,
        interface,
    },
};

use crate::ui::{Layout, NativePanel, Rect, UiAction, UiSnapshot};

pub const ACCESSIBILITY_ACTION_MESSAGE: u32 = WM_APP + 4;
pub const ACCESSIBILITY_FOCUS_MESSAGE: u32 = WM_APP + 5;
const ROW_BASE: usize = 1000;
const SEEK_BASE: usize = 1_000_000;
const VOLUME_BASE: usize = 2_000_000;
const SEEK_ID: usize = 11;
const VOLUME_ID: usize = 12;
const TEXT_BASE: usize = 3_000_000;
const REPLY_BASE: usize = 4_000_000;
const REPLY_LAST: usize = REPLY_BASE + 2047;

/// Decodes the integer-only messages sent by the providers. Sliders encode a
/// fraction in thousandths; no allocation or pointer crosses the message queue.
pub fn action_from_id(id: usize) -> Option<UiAction> {
    match id {
        1 => Some(UiAction::ShowAll),
        2 => Some(UiAction::ShowBookmarks),
        3 => Some(UiAction::OpenFile),
        4 => Some(UiAction::ImportUrl),
        5 => Some(UiAction::Previous),
        6 => Some(UiAction::Next),
        7 => Some(UiAction::ToggleBookmark),
        8 => Some(UiAction::TogglePlayback),
        9 => Some(UiAction::ToggleMute),
        10 => Some(UiAction::ShowHelp),
        SEEK_ID => Some(UiAction::Seek(0.0)),
        VOLUME_ID => Some(UiAction::Volume(0.0)),
        100 => Some(UiAction::Discover),
        101 => Some(UiAction::Search),
        102 => Some(UiAction::OpenProfile),
        103 => Some(UiAction::RefreshFeed),
        104 => Some(UiAction::ShowLibrary),
        105 => Some(UiAction::ShowDetails),
        106 => Some(UiAction::ShowComments),
        107 => Some(UiAction::CopyLink),
        108 => Some(UiAction::ShowCapabilities),
        109 => Some(UiAction::DetailsUp),
        110 => Some(UiAction::DetailsDown),
        111 => Some(UiAction::MoreComments),
        112 => Some(UiAction::Account),
        113 => Some(UiAction::PhotoPrevious),
        114 => Some(UiAction::PhotoNext),
        115 => Some(UiAction::CyclePlaybackRate),
        116 => Some(UiAction::BackToComments),
        117 => Some(UiAction::MoreReplies),
        118 => Some(UiAction::ShowHistory),
        119 => Some(UiAction::SearchLibrary),
        120 => Some(UiAction::ClearLibrarySearch),
        121 => Some(UiAction::ClearHistory),
        122 => Some(UiAction::RemoveLocal),
        123 => Some(UiAction::ToggleFullscreen),
        124 => Some(UiAction::PlaybackSettings),
        ROW_BASE..SEEK_BASE => Some(UiAction::Select(id - ROW_BASE)),
        SEEK_BASE..=1_001_000 => Some(UiAction::Seek((id - SEEK_BASE) as f32 / 1000.0)),
        VOLUME_BASE..=2_001_000 => Some(UiAction::Volume((id - VOLUME_BASE) as f32 / 1000.0)),
        REPLY_BASE..=REPLY_LAST => Some(UiAction::OpenReplies(id - REPLY_BASE)),
        _ => None,
    }
}

fn id_from_action(action: UiAction) -> usize {
    match action {
        UiAction::ShowAll => 1,
        UiAction::ShowBookmarks => 2,
        UiAction::OpenFile => 3,
        UiAction::ImportUrl => 4,
        UiAction::Previous => 5,
        UiAction::Next => 6,
        UiAction::ToggleBookmark => 7,
        UiAction::TogglePlayback => 8,
        UiAction::ToggleMute => 9,
        UiAction::ShowHelp => 10,
        UiAction::Seek(_) => SEEK_ID,
        UiAction::Volume(_) => VOLUME_ID,
        UiAction::Select(index) => ROW_BASE + index,
        UiAction::Discover => 100,
        UiAction::Search => 101,
        UiAction::OpenProfile => 102,
        UiAction::RefreshFeed => 103,
        UiAction::ShowLibrary => 104,
        UiAction::ShowDetails => 105,
        UiAction::ShowComments => 106,
        UiAction::CopyLink => 107,
        UiAction::ShowCapabilities => 108,
        UiAction::DetailsUp => 109,
        UiAction::DetailsDown => 110,
        UiAction::MoreComments => 111,
        UiAction::Account => 112,
        UiAction::PhotoPrevious => 113,
        UiAction::PhotoNext => 114,
        UiAction::CyclePlaybackRate => 115,
        UiAction::BackToComments => 116,
        UiAction::MoreReplies => 117,
        UiAction::ShowHistory => 118,
        UiAction::SearchLibrary => 119,
        UiAction::ClearLibrarySearch => 120,
        UiAction::ClearHistory => 121,
        UiAction::RemoveLocal => 122,
        UiAction::ToggleFullscreen => 123,
        UiAction::PlaybackSettings => 124,
        UiAction::OpenReplies(index) if index <= REPLY_LAST - REPLY_BASE => REPLY_BASE + index,
        UiAction::OpenReplies(_) => usize::MAX,
    }
}

fn action_name(action: UiAction, view: &UiSnapshot) -> String {
    match action {
        UiAction::Account => "Konto TikTok",
        UiAction::PhotoPrevious => "Poprzednie zdjęcie",
        UiAction::PhotoNext => "Następne zdjęcie",
        UiAction::Discover => "Odkrywaj filmy",
        UiAction::Search => "Szukaj na TikToku",
        UiAction::ShowHistory => "Lokalna historia oglądania",
        UiAction::SearchLibrary => "Szukaj w bibliotece",
        UiAction::ClearLibrarySearch => "Usuń lokalny filtr biblioteki",
        UiAction::ClearHistory => "Wyczyść lokalną historię; biblioteka i zapisane pozostaną",
        UiAction::RemoveLocal => "Usuń wybrany wpis z biblioteki; plik pozostanie na dysku",
        UiAction::ToggleFullscreen => {
            if view.is_fullscreen {
                "Wyłącz pełny ekran (F11 lub Esc)"
            } else {
                "Pełny ekran (F11)"
            }
        }
        UiAction::PlaybackSettings => {
            return format!(
                "Ustawienia odtwarzania i cache. Jakość wideo: {}. Napisy: {}",
                view.quality_label,
                if view.captions_loading {
                    "wczytywanie"
                } else if view.captions_enabled {
                    &view.caption_track_label
                } else {
                    "wyłączone"
                }
            );
        }
        UiAction::OpenProfile => "Otwórz profil",
        UiAction::RefreshFeed => "Odśwież widok",
        UiAction::ShowAll | UiAction::ShowLibrary => "Biblioteka",
        UiAction::ShowBookmarks => "Zapisane lokalnie",
        UiAction::ShowDetails => "Opis filmu",
        UiAction::ShowComments => "Komentarze",
        UiAction::CopyLink => "Kopiuj link do filmu",
        UiAction::ShowCapabilities => "Możliwości źródła",
        UiAction::DetailsUp => "Przewiń szczegóły w górę",
        UiAction::DetailsDown => "Przewiń szczegóły w dół",
        UiAction::MoreComments => "Załaduj więcej komentarzy",
        UiAction::BackToComments => "Powrót do komentarzy",
        UiAction::MoreReplies => "Załaduj więcej odpowiedzi",
        UiAction::OpenReplies(index) => {
            return view
                .native
                .detail_reply_links
                .get(index)
                .and_then(Option::as_ref)
                .map_or_else(String::new, |link| {
                    format!("Otwórz odpowiedzi do komentarza @{}", link.author)
                });
        }
        UiAction::OpenFile => "Otwórz plik",
        UiAction::ImportUrl => "Importuj link",
        UiAction::Previous => "Poprzedni film",
        UiAction::Next => "Następny film",
        UiAction::TogglePlayback => {
            if view.paused {
                "Odtwarzaj"
            } else {
                "Pauza"
            }
        }
        UiAction::ToggleMute => {
            if view.muted {
                "Włącz dźwięk"
            } else {
                "Wycisz"
            }
        }
        UiAction::CyclePlaybackRate => {
            return format!(
                "Prędkość odtwarzania: {}. Zmień na {}",
                crate::ui::format_playback_rate(view.playback_rate),
                crate::ui::format_playback_rate(crate::ui::next_playback_rate(view.playback_rate))
            );
        }
        UiAction::ToggleBookmark => {
            if view.bookmarked {
                "Usuń z lokalnych zapisanych"
            } else {
                "Zapisz film lokalnie"
            }
        }
        UiAction::ShowHelp => "Pomoc i skróty klawiaturowe",
        UiAction::Seek(_) => "Pozycja odtwarzania w procentach",
        UiAction::Volume(_) => "Głośność w procentach",
        UiAction::Select(index) => {
            return view.entries.get(index).map_or_else(String::new, |entry| {
                format!(
                    "{} — {}{}",
                    entry.author,
                    entry.title,
                    if entry.resume_label.is_empty() {
                        String::new()
                    } else {
                        format!(". {}", entry.resume_label)
                    }
                )
            });
        }
    }
    .to_owned()
}

fn accelerator(action: UiAction) -> &'static str {
    match action {
        UiAction::Search => "Ctrl+Shift+F",
        UiAction::SearchLibrary => "Ctrl+F",
        UiAction::ShowHistory => "Ctrl+H",
        UiAction::RemoveLocal => "Delete",
        UiAction::OpenFile => "Ctrl+O",
        UiAction::ImportUrl => "Ctrl+L",
        UiAction::Previous => "Up",
        UiAction::Next => "Down",
        UiAction::TogglePlayback => "Space",
        UiAction::ToggleMute => "M",
        UiAction::CyclePlaybackRate => "R",
        UiAction::ToggleFullscreen => "F11",
        UiAction::PlaybackSettings => "Ctrl+,",
        UiAction::ToggleBookmark => "B",
        UiAction::ShowHelp => "F1",
        UiAction::Seek(_) => "Left;Right",
        UiAction::Volume(_) => "+;-",
        UiAction::PhotoPrevious => "Left",
        UiAction::PhotoNext => "Right",
        UiAction::BackToComments => "Backspace",
        _ => "",
    }
}

// The windows crate's high-level implementation traits represent nullable COM
// out-interfaces as Result<Interface>. UIA explicitly requires S_OK plus NULL
// for absent siblings, host providers and patterns, and passes uninitialized
// output pointers. These ABI-exact declarations preserve that contract without
// constructing invalid Rust interfaces or returning success through an error.
#[interface("d6dd68d1-86fd-4332-8666-9abedea2d24c")]
unsafe trait RawSimple: IUnknown {
    fn ProviderOptions(&self, out: *mut ProviderOptions) -> HRESULT;
    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID, out: *mut *mut c_void) -> HRESULT;
    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID, out: *mut VARIANT) -> HRESULT;
    fn HostRawElementProvider(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("f7063da8-8359-439c-9297-bbc5299a7d87")]
unsafe trait RawFragment: IUnknown {
    fn Navigate(&self, direction: NavigateDirection, out: *mut *mut c_void) -> HRESULT;
    fn GetRuntimeId(&self, out: *mut *mut SAFEARRAY) -> HRESULT;
    fn BoundingRectangle(&self, out: *mut UiaRect) -> HRESULT;
    fn GetEmbeddedFragmentRoots(&self, out: *mut *mut SAFEARRAY) -> HRESULT;
    fn SetFocus(&self) -> HRESULT;
    fn FragmentRoot(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("620ce2a5-ab8f-40a9-86cb-de3c75599b58")]
unsafe trait RawRoot: IUnknown {
    fn ElementProviderFromPoint(&self, x: f64, y: f64, out: *mut *mut c_void) -> HRESULT;
    fn GetFocus(&self, out: *mut *mut c_void) -> HRESULT;
}

const _: () = {
    assert!(
        std::mem::size_of::<RawSimple_Vtbl>()
            == std::mem::size_of::<IRawElementProviderSimple_Vtbl>()
    );
    assert!(
        std::mem::size_of::<RawFragment_Vtbl>()
            == std::mem::size_of::<IRawElementProviderFragment_Vtbl>()
    );
    assert!(
        std::mem::size_of::<RawRoot_Vtbl>()
            == std::mem::size_of::<IRawElementProviderFragmentRoot_Vtbl>()
    );
    assert!(
        std::mem::offset_of!(RawSimple_Vtbl, HostRawElementProvider)
            == std::mem::offset_of!(IRawElementProviderSimple_Vtbl, HostRawElementProvider)
    );
    assert!(
        std::mem::offset_of!(RawFragment_Vtbl, FragmentRoot)
            == std::mem::offset_of!(IRawElementProviderFragment_Vtbl, FragmentRoot)
    );
    assert!(
        std::mem::offset_of!(RawRoot_Vtbl, GetFocus)
            == std::mem::offset_of!(IRawElementProviderFragmentRoot_Vtbl, GetFocus)
    );
};

#[derive(Clone)]
struct Element {
    id: usize,
    revision: usize,
    /// Only collection rows carry a media identity. Labels and numeric values
    /// can change without replacing the semantic identity of a normal control.
    identity: Option<String>,
    name: String,
    accelerator: &'static str,
    bounds: Rect,
    value: Option<f64>,
    interactive: bool,
}

struct Tree {
    hwnd: isize,
    alive: bool,
    bounds: Rect,
    description: String,
    focus: Option<usize>,
    children: Vec<Element>,
    last_revision: usize,
}

type SharedTree = Arc<Mutex<Tree>>;

/// UIA may query us on a COM/RPC worker. GetFocus would inspect that worker's
/// input queue, so explicitly ask for the input queue belonging to our HWND.
fn thread_keyboard_focus(hwnd: isize) -> Option<isize> {
    if hwnd == 0 {
        return None;
    }
    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: These read-only OS queries accept an HWND without dereferencing
    // application memory. No snapshot lock is held across the calls.
    unsafe {
        let thread = GetWindowThreadProcessId(hwnd, None);
        if thread == 0 {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(thread, &mut info).ok()?;
        (!info.hwndFocus.0.is_null()).then_some(info.hwndFocus.0 as isize)
    }
}

fn native_window_has_keyboard_focus(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    // SAFETY: Read-only system state; this runs outside the snapshot lock.
    let foreground = unsafe { GetForegroundWindow() }.0 as isize;
    // A child control or modal dialog can own keyboard focus while the native
    // root remains foreground. In that case its own provider reports focus.
    foreground == hwnd && thread_keyboard_focus(hwnd) == Some(hwnd)
}

#[derive(Clone)]
struct Node {
    tree: SharedTree,
    id: usize,
    revision: usize,
}

impl Node {
    fn state(&self) -> Result<MutexGuard<'_, Tree>> {
        let tree = self.tree.lock().map_err(|_| Error::from_hresult(E_FAIL))?;
        if !tree.alive
            || (self.id != 0
                && !tree
                    .children
                    .iter()
                    .any(|element| element.id == self.id && element.revision == self.revision))
        {
            return Err(unavailable());
        }
        Ok(tree)
    }

    fn post(&self, message: u32, action: usize) -> Result<()> {
        let hwnd = {
            // Recheck identity on every invocation, including a retained
            // interface whose list-row ID now belongs to a different film.
            let tree = self.state()?;
            let root_focus = self.id == 0 && action == 0 && message == ACCESSIBILITY_FOCUS_MESSAGE;
            let same_control = action_from_id(action).map(id_from_action) == Some(self.id);
            if !matches!(
                message,
                ACCESSIBILITY_ACTION_MESSAGE | ACCESSIBILITY_FOCUS_MESSAGE
            ) || (!root_focus && !same_control)
            {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            HWND(tree.hwnd as *mut _)
        };
        // SAFETY: The live tree is registered for this HWND; only integer action
        // data is posted after releasing the lock. The UI thread owns actual
        // application mutations and revalidates the token after receiving it.
        // An update between this check and message dispatch cannot retarget it.
        unsafe {
            PostMessageW(
                Some(hwnd),
                message,
                WPARAM(action),
                LPARAM(self.revision as isize),
            )
        }
    }

    fn focused_native_id(&self) -> Result<Option<usize>> {
        let hwnd = { self.state()?.hwnd };
        if !native_window_has_keyboard_focus(hwnd) {
            return Ok(None);
        }
        // Revalidate lifetime/membership after the unlocked Windows queries.
        let tree = self.state()?;
        let id = tree
            .focus
            .filter(|id| tree.children.iter().any(|child| child.id == *id));
        Ok(Some(id.unwrap_or(0)))
    }

    fn property(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if property == UIA_HasKeyboardFocusPropertyId {
            return Ok(VARIANT::from(self.focused_native_id()? == Some(self.id)));
        }
        if property == UIA_IsOffscreenPropertyId {
            let hwnd = { HWND(self.state()?.hwnd as *mut _) };
            // SAFETY: Read-only OS query after releasing the snapshot lock.
            return Ok(VARIANT::from(unsafe { IsIconic(hwnd).as_bool() }));
        }
        let tree = self.state()?;
        let child = tree.children.iter().find(|element| element.id == self.id);
        let value = match property {
            UIA_NamePropertyId => {
                VARIANT::from(child.map_or("RustTok", |element| element.name.as_str()))
            }
            UIA_HelpTextPropertyId => {
                if self.id == 0 {
                    VARIANT::from(tree.description.as_str())
                } else if self.id == TEXT_BASE + 65_538 {
                    VARIANT::from("Napisy")
                } else if (REPLY_BASE..=REPLY_LAST).contains(&self.id)
                    || matches!(self.id, 116 | 117)
                {
                    VARIANT::from(
                        child
                            .and_then(|element| element.identity.as_deref())
                            .unwrap_or(""),
                    )
                } else {
                    VARIANT::from("")
                }
            }
            UIA_AutomationIdPropertyId => VARIANT::from(format!("rusttok-{}", self.id).as_str()),
            UIA_ClassNamePropertyId => VARIANT::from("RustTokNativeControl"),
            UIA_FrameworkIdPropertyId => VARIANT::from("RustTok"),
            UIA_ControlTypePropertyId => VARIANT::from(if self.id == 0 {
                UIA_PaneControlTypeId.0
            } else if child.is_some_and(|element| !element.interactive) {
                UIA_TextControlTypeId.0
            } else if child.is_some_and(|element| element.value.is_some()) {
                UIA_SliderControlTypeId.0
            } else {
                UIA_ButtonControlTypeId.0
            }),
            UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId
            | UIA_IsEnabledPropertyId => VARIANT::from(true),
            UIA_IsKeyboardFocusablePropertyId => {
                VARIANT::from(child.is_none_or(|element| element.interactive))
            }
            UIA_IsPasswordPropertyId => VARIANT::from(false),
            UIA_AcceleratorKeyPropertyId => {
                VARIANT::from(child.map_or("", |element| element.accelerator))
            }
            UIA_IsInvokePatternAvailablePropertyId => VARIANT::from(
                child.is_some_and(|element| element.interactive && element.value.is_none()),
            ),
            UIA_IsRangeValuePatternAvailablePropertyId => {
                VARIANT::from(child.is_some_and(|element| element.value.is_some()))
            }
            _ => VARIANT::default(),
        };
        Ok(value)
    }

    fn bounding_rect(&self) -> Result<UiaRect> {
        let tree = self.state()?;
        let rect = if self.id == 0 {
            tree.bounds
        } else {
            tree.children
                .iter()
                .find(|element| element.id == self.id)
                .ok_or_else(unavailable)?
                .bounds
        };
        let hwnd = tree.hwnd;
        drop(tree);
        screen_rect(hwnd, rect)
    }

    fn navigate(&self, direction: NavigateDirection) -> Result<Option<RawFragment>> {
        let tree = self.state()?;
        let id = if self.id == 0 {
            match direction {
                NavigateDirection_FirstChild => tree.children.first().map(|element| element.id),
                NavigateDirection_LastChild => tree.children.last().map(|element| element.id),
                _ => None,
            }
        } else {
            let index = tree
                .children
                .iter()
                .position(|element| element.id == self.id)
                .ok_or_else(unavailable)?;
            match direction {
                NavigateDirection_Parent => Some(0),
                NavigateDirection_NextSibling => {
                    tree.children.get(index + 1).map(|element| element.id)
                }
                NavigateDirection_PreviousSibling => index
                    .checked_sub(1)
                    .and_then(|index| tree.children.get(index))
                    .map(|element| element.id),
                _ => None,
            }
        };
        Ok(id.map(|id| {
            let revision = tree
                .children
                .iter()
                .find(|element| element.id == id)
                .map_or(0, |element| element.revision);
            fragment(&self.tree, id, revision)
        }))
    }

    fn range_value(&self) -> Result<f64> {
        self.state()?
            .children
            .iter()
            .find(|element| element.id == self.id)
            .and_then(|element| element.value)
            .ok_or_else(|| Error::from_hresult(E_INVALIDARG))
    }
}

#[implement(RawSimple, RawFragment, RawRoot)]
struct RootProvider {
    node: Node,
}

#[implement(RawSimple, RawFragment, IInvokeProvider, IRangeValueProvider)]
struct ChildProvider {
    node: Node,
}

fn fragment(tree: &SharedTree, id: usize, revision: usize) -> RawFragment {
    let node = Node {
        tree: Arc::clone(tree),
        id,
        revision,
    };
    if id == 0 {
        RootProvider { node }.into()
    } else {
        ChildProvider { node }.into()
    }
}

fn root(tree: &SharedTree) -> RawRoot {
    RootProvider {
        node: Node {
            tree: Arc::clone(tree),
            id: 0,
            revision: 0,
        },
    }
    .into()
}

fn current_fragment(tree: &SharedTree, id: usize) -> Result<RawFragment> {
    let state = tree.lock().map_err(|_| Error::from_hresult(E_FAIL))?;
    if !state.alive {
        return Err(unavailable());
    }
    let revision = if id == 0 {
        0
    } else {
        state
            .children
            .iter()
            .find(|element| element.id == id)
            .ok_or_else(unavailable)?
            .revision
    };
    drop(state);
    Ok(fragment(tree, id, revision))
}

fn simple(tree: &SharedTree, id: usize) -> Result<IRawElementProviderSimple> {
    current_fragment(tree, id)?.cast()
}

fn unavailable() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn screen_rect(hwnd: isize, rect: Rect) -> Result<UiaRect> {
    let hwnd = HWND(hwnd as *mut _);
    let mut origin = POINT::default();
    // SAFETY: The initialized POINT is a valid out-parameter. Window queries
    // are independent of the application's mutable UI/render state.
    unsafe { ClientToScreen(hwnd, &mut origin).ok()? };
    // SAFETY: GetDpiForWindow takes a live HWND and returns zero on failure.
    let scale = f64::from(unsafe { GetDpiForWindow(hwnd) }.max(96)) / 96.0;
    Ok(UiaRect {
        left: f64::from(origin.x) + f64::from(rect.left) * scale,
        top: f64::from(origin.y) + f64::from(rect.top) * scale,
        width: f64::from(rect.width()) * scale,
        height: f64::from(rect.height()) * scale,
    })
}

/// Writes a nullable owned COM interface, including NULL on successful absence.
unsafe fn write_interface<T: Interface>(
    out: *mut *mut c_void,
    value: Result<Option<T>>,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: The COM caller supplies writable output storage; ownership of any
    // returned interface reference transfers to that caller exactly once.
    unsafe { out.write(ptr::null_mut()) };
    match value {
        Ok(value) => {
            // SAFETY: Checked non-null output; into_raw transfers one reference.
            unsafe { out.write(value.map_or(ptr::null_mut(), Interface::into_raw)) };
            S_OK
        }
        Err(error) => error.code(),
    }
}

unsafe fn write_value<T: Default>(out: *mut T, value: Result<T>) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match value {
        Ok(value) => {
            // SAFETY: The COM caller supplies uninitialized writable T storage.
            unsafe { out.write(value) };
            S_OK
        }
        Err(error) => {
            // SAFETY: Initialize outputs even on failure; no old value is owned.
            unsafe { out.write(T::default()) };
            error.code()
        }
    }
}

fn runtime_id(id: usize, revision: usize) -> Result<*mut SAFEARRAY> {
    if id == 0 {
        return Ok(ptr::null_mut());
    }
    // Include the full generation, so a recycled row has a distinct UIA ID.
    let revision = revision as u64;
    let values = [
        UiaAppendRuntimeId as i32,
        id as i32,
        revision as u32 as i32,
        (revision >> 32) as u32 as i32,
    ];
    // SAFETY: The array has one VT_I4 element for each runtime-ID component.
    let array = unsafe { SafeArrayCreateVector(VT_I4, 0, values.len() as u32) };
    if array.is_null() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    for (index, value) in values.iter().enumerate() {
        // SAFETY: Each index is in the allocated array and value is an i32.
        let result =
            unsafe { SafeArrayPutElement(array, &(index as i32), ptr::from_ref(value).cast()) };
        if let Err(error) = result {
            // SAFETY: UIA has not received the array; this function still owns it.
            let _ = unsafe { SafeArrayDestroy(array) };
            return Err(error);
        }
    }
    Ok(array)
}

macro_rules! common_provider {
    ($provider:ident) => {
        impl RawSimple_Impl for $provider {
            unsafe fn ProviderOptions(&self, out: *mut ProviderOptions) -> HRESULT {
                // SAFETY: Forwarding the COM caller's output pointer unchanged.
                unsafe {
                    write_value(
                        out,
                        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading),
                    )
                }
            }
            unsafe fn GetPatternProvider(
                &self,
                pattern: UIA_PATTERN_ID,
                out: *mut *mut c_void,
            ) -> HRESULT {
                let value = self.node.state().map(|tree| {
                    let child = tree
                        .children
                        .iter()
                        .find(|element| element.id == self.node.id);
                    let supported = child.is_some_and(|element| {
                        element.interactive
                            && ((pattern == UIA_InvokePatternId && element.value.is_none())
                                || (pattern == UIA_RangeValuePatternId && element.value.is_some()))
                    });
                    supported.then(|| self.to_interface::<RawSimple>().into())
                });
                // SAFETY: The nullable pointer contract is handled by the helper.
                unsafe { write_interface::<IUnknown>(out, value) }
            }
            unsafe fn GetPropertyValue(
                &self,
                property: UIA_PROPERTY_ID,
                out: *mut VARIANT,
            ) -> HRESULT {
                // SAFETY: Forwarding a writable VARIANT supplied by the COM caller.
                unsafe { write_value(out, self.node.property(property)) }
            }
            unsafe fn HostRawElementProvider(&self, out: *mut *mut c_void) -> HRESULT {
                let value = self.node.state().map(|tree| tree.hwnd).and_then(|hwnd| {
                    if self.node.id == 0 {
                        // SAFETY: The root is attached to this live native window.
                        // The snapshot lock was released before entering UIA.
                        unsafe { UiaHostProviderFromHwnd(HWND(hwnd as *mut _)).map(Some) }
                    } else {
                        Ok(None)
                    }
                });
                // SAFETY: Non-root nodes must explicitly return S_OK plus NULL.
                unsafe { write_interface(out, value) }
            }
        }
        impl RawFragment_Impl for $provider {
            unsafe fn Navigate(
                &self,
                direction: NavigateDirection,
                out: *mut *mut c_void,
            ) -> HRESULT {
                // SAFETY: Missing relatives produce an initialized NULL output.
                unsafe { write_interface(out, self.node.navigate(direction)) }
            }
            unsafe fn GetRuntimeId(&self, out: *mut *mut SAFEARRAY) -> HRESULT {
                // SAFETY: The SAFEARRAY allocation transfers to the COM caller.
                unsafe {
                    write_value(
                        out,
                        self.node
                            .state()
                            .map(drop)
                            .and_then(|()| runtime_id(self.node.id, self.node.revision)),
                    )
                }
            }
            unsafe fn BoundingRectangle(&self, out: *mut UiaRect) -> HRESULT {
                // SAFETY: Forwarding the caller's writable rectangle storage.
                unsafe { write_value(out, self.node.bounding_rect()) }
            }
            unsafe fn GetEmbeddedFragmentRoots(&self, out: *mut *mut SAFEARRAY) -> HRESULT {
                // SAFETY: There are no embedded fragments; initialize a NULL output.
                unsafe { write_value(out, Ok(ptr::null_mut())) }
            }
            unsafe fn SetFocus(&self) -> HRESULT {
                self.node
                    .post(ACCESSIBILITY_FOCUS_MESSAGE, self.node.id)
                    .into()
            }
            unsafe fn FragmentRoot(&self, out: *mut *mut c_void) -> HRESULT {
                let value = self.node.state().map(|_| Some(root(&self.node.tree)));
                // SAFETY: The returned root owns a reference to its snapshot.
                unsafe { write_interface(out, value) }
            }
        }
    };
}

common_provider!(RootProvider_Impl);
common_provider!(ChildProvider_Impl);

impl RawRoot_Impl for RootProvider_Impl {
    unsafe fn ElementProviderFromPoint(&self, x: f64, y: f64, out: *mut *mut c_void) -> HRESULT {
        let value = self
            .node
            .state()
            .map(|tree| {
                (
                    tree.hwnd,
                    tree.children
                        .iter()
                        .map(|element| (element.id, element.revision, element.bounds))
                        .collect::<Vec<_>>(),
                )
            })
            .and_then(|(hwnd, children)| {
                for (id, revision, bounds) in children {
                    // Windows queries run after releasing the snapshot lock.
                    let rect = screen_rect(hwnd, bounds)?;
                    if x >= rect.left
                        && y >= rect.top
                        && x < rect.left + rect.width
                        && y < rect.top + rect.height
                    {
                        return Ok(Some(fragment(&self.node.tree, id, revision)));
                    }
                }
                Ok(Some(fragment(&self.node.tree, 0, 0)))
            });
        // SAFETY: The helper transfers a valid provider reference or an error.
        unsafe { write_interface(out, value) }
    }

    unsafe fn GetFocus(&self, out: *mut *mut c_void) -> HRESULT {
        let value = self.node.focused_native_id().and_then(|id| {
            id.map(|id| current_fragment(&self.node.tree, id))
                .transpose()
        });
        // SAFETY: Focus in another HWND, including a native input control, is
        // represented as S_OK plus NULL instead of stale native-control focus.
        unsafe { write_interface(out, value) }
    }
}

impl IInvokeProvider_Impl for ChildProvider_Impl {
    fn Invoke(&self) -> Result<()> {
        if self.node.id == SEEK_ID || self.node.id == VOLUME_ID {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        self.node.post(ACCESSIBILITY_ACTION_MESSAGE, self.node.id)
    }
}

impl IRangeValueProvider_Impl for ChildProvider_Impl {
    fn SetValue(&self, value: f64) -> Result<()> {
        self.node.range_value()?;
        if !value.is_finite() || !(0.0..=100.0).contains(&value) {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let base = if self.node.id == SEEK_ID {
            SEEK_BASE
        } else {
            VOLUME_BASE
        };
        self.node.post(
            ACCESSIBILITY_ACTION_MESSAGE,
            base + (value * 10.0).round() as usize,
        )
    }
    fn Value(&self) -> Result<f64> {
        self.node.range_value()
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
    fn Maximum(&self) -> Result<f64> {
        Ok(100.0)
    }
    fn Minimum(&self) -> Result<f64> {
        Ok(0.0)
    }
    fn LargeChange(&self) -> Result<f64> {
        Ok(10.0)
    }
    fn SmallChange(&self) -> Result<f64> {
        Ok(1.0)
    }
}

thread_local! {
    static PROVIDERS: RefCell<HashMap<isize, IRawElementProviderSimple>> = RefCell::new(HashMap::new());
}

/// Own this on the UI thread and drop before destroying the HWND.
pub struct AccessibleWindow {
    tree: SharedTree,
    provider: IRawElementProviderSimple,
    _same_thread: PhantomData<Rc<()>>,
}

impl AccessibleWindow {
    pub fn new(hwnd: HWND) -> Result<Self> {
        let tree = Arc::new(Mutex::new(Tree {
            hwnd: hwnd.0 as isize,
            alive: true,
            bounds: Rect::default(),
            description: String::new(),
            focus: None,
            children: Vec::new(),
            last_revision: 0,
        }));
        let provider = simple(&tree, 0)?;
        PROVIDERS.with(|providers| {
            providers
                .borrow_mut()
                .insert(hwnd.0 as isize, provider.clone());
        });
        Ok(Self {
            tree,
            provider,
            _same_thread: PhantomData,
        })
    }

    /// Revalidate an integer-only action/focus message against the current
    /// snapshot on the owning UI thread, after applying pending view changes.
    pub fn validate_action(&self, action: UiAction, revision: usize) -> bool {
        if revision == 0 {
            return false;
        }
        if let UiAction::Seek(value) | UiAction::Volume(value) = action
            && (!value.is_finite() || !(0.0..=1.0).contains(&value))
        {
            return false;
        }
        let Ok(tree) = self.tree.lock() else {
            return false;
        };
        let id = id_from_action(action);
        tree.alive
            && tree.children.iter().any(|element| {
                element.id == id && element.revision == revision && element.interactive
            })
    }

    pub fn update(&self, view: &UiSnapshot, layout: &Layout) {
        let mut children = Vec::new();
        for action in layout.focusable_actions_view(view) {
            if let Some(bounds) = layout.action_bounds_view(view, action) {
                children.push(Element {
                    id: id_from_action(action),
                    revision: 0,
                    identity: match action {
                        UiAction::RemoveLocal => view.native.post_identity.clone(),
                        UiAction::Select(index) => {
                            view.entries.get(index).map(|entry| entry.identity.clone())
                        }
                        UiAction::OpenReplies(index) => view
                            .native
                            .detail_reply_links
                            .get(index)
                            .and_then(Option::as_ref)
                            .map(|link| format!("{}:{}", link.video_id, link.parent_id)),
                        UiAction::BackToComments | UiAction::MoreReplies => view
                            .native
                            .reply_context
                            .as_ref()
                            .map(|link| format!("{}:{}", link.video_id, link.parent_id)),
                        UiAction::PhotoPrevious
                        | UiAction::PhotoNext
                        | UiAction::TogglePlayback
                        | UiAction::CyclePlaybackRate
                        | UiAction::ToggleMute => {
                            view.photo.as_ref().map(|photo| photo.post_identity.clone())
                        }
                        _ => None,
                    },
                    name: action_name(action, view),
                    accelerator: if view.photo.is_some() && matches!(action, UiAction::Seek(_)) {
                        ""
                    } else {
                        accelerator(action)
                    },
                    bounds,
                    value: None,
                    interactive: true,
                });
            }
        }
        if view.has_video || view.has_audio {
            let progress = if view.duration.is_finite()
                && view.duration > 0.0
                && view.current_time.is_finite()
            {
                (view.current_time / view.duration * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            for (action, bounds, value) in [
                (UiAction::Seek(0.0), layout.progress, progress),
                (
                    UiAction::Volume(0.0),
                    layout.volume,
                    f64::from(view.volume.clamp(0.0, 1.0)) * 100.0,
                ),
            ] {
                children.push(Element {
                    id: id_from_action(action),
                    revision: 0,
                    identity: view.photo.as_ref().map(|photo| photo.post_identity.clone()),
                    name: action_name(action, view),
                    accelerator: if view.photo.is_some() && matches!(action, UiAction::Seek(_)) {
                        ""
                    } else {
                        accelerator(action)
                    },
                    bounds,
                    value: Some(value),
                    interactive: true,
                });
            }
        }
        if let Some(photo) = &view.photo {
            children.push(Element {
                id: TEXT_BASE + 65_536,
                revision: 0,
                identity: Some(photo.post_identity.clone()),
                name: if photo.count == 0 {
                    "Wczytywanie zdjęć".into()
                } else {
                    format!("Zdjęcie {} z {}", photo.index + 1, photo.count)
                },
                accelerator: "",
                bounds: layout.photo_counter,
                value: None,
                interactive: false,
            });
            if !view.audio_status.is_empty() {
                children.push(Element {
                    id: TEXT_BASE + 65_537,
                    revision: 0,
                    identity: Some(photo.post_identity.clone()),
                    name: view.audio_status.clone(),
                    accelerator: "",
                    bounds: Rect::new(
                        layout.progress.left,
                        layout.progress.top,
                        layout.progress.right,
                        layout.playback.bottom,
                    ),
                    value: None,
                    interactive: false,
                });
            }
        }
        if !view.timed_caption.is_empty() {
            children.push(Element {
                id: TEXT_BASE + 65_538,
                revision: 0,
                identity: Some(format!(
                    "{:?}",
                    (
                        view.native.post_identity.as_deref(),
                        view.caption_track_label.as_str(),
                        view.timed_caption.as_str(),
                    )
                )),
                name: view.timed_caption.clone(),
                accelerator: "",
                bounds: Rect::new(
                    layout.video.left,
                    layout.video.top + layout.video.height() * 0.7,
                    layout.video.right,
                    layout.video.bottom,
                ),
                value: None,
                interactive: false,
            });
        }
        // Real displayed metadata is readable text, never an invented action.
        if let Some(panel) = layout.details {
            let count = |value: Option<u64>| {
                value.map_or_else(|| "brak danych".to_owned(), |n| n.to_string())
            };
            for (id, name, bounds) in [
                (
                    TEXT_BASE,
                    format!(
                        "Autor: {}",
                        if view.author.is_empty() {
                            "brak danych"
                        } else {
                            &view.author
                        }
                    ),
                    layout.detail_author,
                ),
                (
                    TEXT_BASE + 1,
                    format!(
                        "Polubienia: {}. Wyświetlenia: {}. Komentarze: {}. Zapisy: {}.",
                        count(view.native.likes),
                        count(view.native.views),
                        count(view.native.comments),
                        count(view.native.saves)
                    ),
                    Rect::new(
                        panel.left + 16.0,
                        panel.top + 98.0,
                        panel.right - 16.0,
                        panel.top + 166.0,
                    ),
                ),
                (
                    TEXT_BASE + 2,
                    view.native.detail_title.clone(),
                    Rect::new(
                        panel.left + 16.0,
                        panel.top + 177.0,
                        panel.right - 16.0,
                        panel.top + 198.0,
                    ),
                ),
            ] {
                if id == TEXT_BASE && view.native.panel == NativePanel::Replies {
                    // The author rectangle contains the native Back button in
                    // a thread; do not expose text that is no longer drawn.
                    continue;
                }
                children.push(Element {
                    id,
                    revision: 0,
                    identity: None,
                    name,
                    accelerator: "",
                    bounds,
                    value: None,
                    interactive: false,
                });
            }
            let offset = layout.detail_offset(view);
            for (index, (bounds, line)) in layout
                .detail_rows
                .iter()
                .zip(view.native.detail_lines.iter().skip(offset))
                .enumerate()
            {
                if view.native.panel == NativePanel::Comments
                    && view
                        .native
                        .detail_reply_links
                        .get(offset + index)
                        .is_some_and(Option::is_some)
                {
                    // The fragment is already exposed as a named native
                    // button, with the actual comment's semantic identity.
                    continue;
                }
                children.push(Element {
                    id: TEXT_BASE + 3 + offset + index,
                    revision: 0,
                    identity: None,
                    name: line.clone(),
                    accelerator: "",
                    bounds: *bounds,
                    value: None,
                    interactive: false,
                });
            }
        }

        let mut tree = self
            .tree
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !tree.alive {
            return;
        }
        for child in &mut children {
            if let Some(previous) = tree.children.iter().find(|previous| {
                previous.id == child.id
                    && previous.identity == child.identity
                    && previous.interactive == child.interactive
                    && previous.value.is_some() == child.value.is_some()
            }) {
                child.revision = previous.revision;
            } else {
                // Never wrap and accidentally resurrect a retained token. A
                // positive isize also round-trips through LPARAM on all targets.
                let Some(next) = tree
                    .last_revision
                    .checked_add(1)
                    .filter(|revision| *revision <= isize::MAX as usize)
                else {
                    tree.alive = false;
                    return;
                };
                tree.last_revision = next;
                child.revision = next;
            }
        }
        let changed = tree
            .children
            .iter()
            .map(|element| (element.id, element.revision, element.name.as_str()))
            .ne(children
                .iter()
                .map(|element| (element.id, element.revision, element.name.as_str())));
        let focus = view
            .focused
            .map(id_from_action)
            .filter(|id| children.iter().any(|element| element.id == *id));
        let focus_changed = tree.focus != focus;
        tree.bounds = Rect::new(0.0, 0.0, layout.width, layout.height);
        tree.description = format!(
            "{}. {}. {}. {}",
            view.native.heading, view.native.subtitle, view.title, view.status
        );
        tree.focus = focus;
        tree.children = children;
        drop(tree); // UIA event callbacks may immediately query the snapshot.

        // SAFETY: The provider is live. No snapshot lock is held during UIA calls.
        if unsafe { UiaClientsAreListening().as_bool() } {
            if changed {
                // SAFETY: ChildrenInvalidated does not require a runtime-ID array.
                let _ = unsafe {
                    UiaRaiseStructureChangedEvent(
                        &self.provider,
                        StructureChangeType_ChildrenInvalidated,
                        ptr::null_mut(),
                        0,
                    )
                };
            }
            if focus_changed
                && let Some(id) = focus
                && let Ok(provider) = simple(&self.tree, id)
            {
                // SAFETY: The node is a live member of the current tree.
                let _ = unsafe {
                    UiaRaiseAutomationEvent(&provider, UIA_AutomationFocusChangedEventId)
                };
            }
        }
    }
}

impl Drop for AccessibleWindow {
    fn drop(&mut self) {
        let hwnd = {
            let mut tree = self
                .tree
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tree.alive = false;
            tree.hwnd
        };
        PROVIDERS.with(|providers| {
            providers.borrow_mut().remove(&hwnd);
        });
        // SAFETY: Disconnect releases UIA references after the provider was marked
        // unavailable. The native window still exists until the owner drops it.
        let _ = unsafe { UiaDisconnectProvider(&self.provider) };
    }
}

/// Call directly from WM_GETOBJECT; this does not borrow the application's App.
pub fn handle_get_object(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if lparam.0 as i32 != UiaRootObjectId {
        return None;
    }
    let provider =
        PROVIDERS.with(|providers| providers.borrow().get(&(hwnd.0 as isize)).cloned())?;
    // SAFETY: The provider is registered for this HWND and is retained throughout
    // the call. The thread-local RefCell borrow has already been released.
    Some(unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &provider) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_wire_format_keeps_rows_and_sliders_disjoint() {
        assert_eq!(action_from_id(ROW_BASE + 8), Some(UiAction::Select(8)));
        assert_eq!(action_from_id(SEEK_BASE + 500), Some(UiAction::Seek(0.5)));
        assert_eq!(
            action_from_id(VOLUME_BASE + 1000),
            Some(UiAction::Volume(1.0))
        );
        assert_eq!(action_from_id(SEEK_BASE + 1001), None);
        assert_eq!(
            action_from_id(REPLY_BASE + 2047),
            Some(UiAction::OpenReplies(2047))
        );
        assert_eq!(action_from_id(REPLY_LAST + 1), None);
        assert_eq!(
            id_from_action(UiAction::OpenReplies(usize::MAX)),
            usize::MAX
        );
        assert_eq!(action_from_id(usize::MAX), None);
        for action in [
            UiAction::Discover,
            UiAction::Search,
            UiAction::OpenProfile,
            UiAction::RefreshFeed,
            UiAction::ShowLibrary,
            UiAction::ShowDetails,
            UiAction::ShowComments,
            UiAction::CopyLink,
            UiAction::ShowCapabilities,
            UiAction::DetailsUp,
            UiAction::DetailsDown,
            UiAction::MoreComments,
            UiAction::Account,
            UiAction::PhotoPrevious,
            UiAction::PhotoNext,
            UiAction::CyclePlaybackRate,
            UiAction::ToggleFullscreen,
            UiAction::PlaybackSettings,
            UiAction::BackToComments,
            UiAction::MoreReplies,
            UiAction::ShowHistory,
            UiAction::SearchLibrary,
            UiAction::ClearLibrarySearch,
            UiAction::ClearHistory,
            UiAction::RemoveLocal,
        ] {
            let id = id_from_action(action);
            assert!(id < ROW_BASE);
            assert_eq!(action_from_id(id), Some(action));
        }
    }

    #[test]
    fn nullable_com_outputs_are_initialized_even_when_no_interface_exists() {
        let mut out = std::ptr::dangling_mut::<c_void>();
        // SAFETY: out is writable pointer storage; absence must overwrite it.
        let result = unsafe { write_interface::<IUnknown>(&mut out, Ok(None)) };
        assert_eq!(result, S_OK);
        assert!(out.is_null());
        // SAFETY: The helper must reject a null output without dereferencing it.
        let null_output_result = unsafe { write_interface::<IUnknown>(ptr::null_mut(), Ok(None)) };
        assert_eq!(null_output_result, E_POINTER);
    }

    #[test]
    fn retained_row_providers_and_queued_tokens_cannot_select_a_recycled_row() -> Result<()> {
        use crate::ui::UiEntry;
        use windows::{
            Win32::{
                System::Ole::SafeArrayGetElement,
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, MSG, PM_REMOVE, PeekMessageW, WS_POPUP,
                },
            },
            core::w,
        };

        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                // SAFETY: The hidden test HWND is destroyed on its owning thread.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
        fn take_action(hwnd: HWND) -> MSG {
            let mut message = MSG::default();
            // SAFETY: Read one of our integer-only messages from this thread's
            // queue. No application callback is invoked or dispatched here.
            assert!(unsafe {
                PeekMessageW(
                    &mut message,
                    Some(hwnd),
                    ACCESSIBILITY_ACTION_MESSAGE,
                    ACCESSIBILITY_ACTION_MESSAGE,
                    PM_REMOVE,
                )
                .as_bool()
            });
            message
        }
        fn runtime_components(provider: &IRawElementProviderFragment) -> Result<[i32; 4]> {
            // SAFETY: The provider transfers an owned VT_I4 SAFEARRAY to us.
            let array = unsafe { provider.GetRuntimeId()? };
            assert!(!array.is_null());
            let mut values = [0; 4];
            let result = values
                .iter_mut()
                .enumerate()
                .try_for_each(|(index, value)| {
                    // SAFETY: Our provider returns these four initialized elements.
                    unsafe {
                        SafeArrayGetElement(array, &(index as i32), ptr::from_mut(value).cast())
                    }
                });
            // SAFETY: The array belongs to this helper and is released even if
            // reading a component fails; no UIA client retains this copy.
            let _ = unsafe { SafeArrayDestroy(array) };
            result?;
            Ok(values)
        }

        // SAFETY: Built-in STATIC creates a hidden HWND with no App callbacks.
        let window = TestWindow(unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("RustTok UIA identity test"),
                WS_POPUP,
                -30000,
                -30000,
                32,
                32,
                None,
                None,
                None,
                None,
            )?
        });
        let accessible = AccessibleWindow::new(window.0)?;
        let layout = Layout::new(1100.0, 760.0);
        let mut view = UiSnapshot {
            has_video: true,
            duration: 100.0,
            entries: vec![UiEntry {
                identity: "post-a".into(),
                title: "The same visible caption".into(),
                author: "The same creator".into(),
                ..UiEntry::default()
            }],
            ..UiSnapshot::default()
        };
        view.native.has_post = true;
        accessible.update(&view, &layout);
        let token = |id| {
            accessible
                .tree
                .lock()
                .expect("test tree lock")
                .children
                .iter()
                .find(|element| element.id == id)
                .expect("visible test element")
                .revision
        };
        let row_a: IRawElementProviderFragment =
            current_fragment(&accessible.tree, ROW_BASE)?.cast()?;
        let invoke_a: IInvokeProvider = row_a.cast()?;
        let runtime_a = runtime_components(&row_a)?;
        let revision_a = token(ROW_BASE);
        let seek_revision = token(SEEK_ID);
        let volume_revision = token(VOLUME_ID);
        assert!(accessible.validate_action(UiAction::Select(0), revision_a));
        // SAFETY: This current Invoke posts to our hidden HWND. Delay consuming
        // it until after row0 changes to model an already-queued stale action.
        unsafe { invoke_a.Invoke()? };

        // The caption and creator deliberately stay identical: only the stable
        // media identity distinguishes these two films occupying the same row.
        view.entries[0].identity = "post-b".into();
        accessible.update(&view, &layout);
        let queued = take_action(window.0);
        assert_eq!(queued.wParam.0, ROW_BASE);
        assert_eq!(queued.lParam.0 as usize, revision_a);
        assert!(!accessible.validate_action(
            action_from_id(queued.wParam.0).expect("encoded row action"),
            queued.lParam.0 as usize,
        ));
        // SAFETY: Retaining the old COM reference must not retarget it to B.
        let stale_invoke = unsafe { invoke_a.Invoke() };
        assert_eq!(
            stale_invoke.expect_err("recycled row invoke").code(),
            unavailable().code()
        );
        // SAFETY: A stale row cannot move native keyboard focus either.
        let stale_focus = unsafe { row_a.SetFocus() };
        assert_eq!(
            stale_focus.expect_err("recycled row focus").code(),
            unavailable().code()
        );

        let row_b: IRawElementProviderFragment =
            current_fragment(&accessible.tree, ROW_BASE)?.cast()?;
        let invoke_b: IInvokeProvider = row_b.cast()?;
        let revision_b = token(ROW_BASE);
        assert_ne!(revision_a, revision_b);
        assert_ne!(runtime_a, runtime_components(&row_b)?);
        // SAFETY: The new provider has B's token and can post to this live HWND.
        unsafe { invoke_b.Invoke()? };
        let queued = take_action(window.0);
        assert_eq!(queued.lParam.0 as usize, revision_b);
        assert!(accessible.validate_action(UiAction::Select(0), queued.lParam.0 as usize));

        view.entries[0].title = "Updated caption for the same film".into();
        view.current_time = 25.0;
        view.volume = 0.45;
        view.native.likes = Some(987);
        accessible.update(&view, &layout);
        assert_eq!(token(ROW_BASE), revision_b);
        assert_eq!(token(SEEK_ID), seek_revision);
        assert_eq!(token(VOLUME_ID), volume_revision);
        assert!(accessible.validate_action(UiAction::Seek(0.5), seek_revision));
        assert!(accessible.validate_action(UiAction::Volume(0.25), volume_revision));
        assert!(!accessible.validate_action(UiAction::Seek(f32::NAN), seek_revision));
        assert!(!accessible.validate_action(UiAction::Volume(1.01), volume_revision));
        assert!(!accessible.validate_action(UiAction::Select(0), 0));

        let entry = view.entries.pop().expect("one row");
        accessible.update(&view, &layout);
        view.entries.push(entry);
        accessible.update(&view, &layout);
        assert_ne!(token(ROW_BASE), revision_b);
        assert!(!accessible.validate_action(UiAction::Select(0), revision_b));
        // SAFETY: Removing and reintroducing the same film still invalidates the
        // old fragment, whose lifetime ended when that row left the UIA tree.
        let stale_reintroduced = unsafe { invoke_b.Invoke() };
        assert_eq!(
            stale_reintroduced.expect_err("reintroduced row").code(),
            unavailable().code()
        );
        Ok(())
    }

    #[test]
    fn photo_audio_controls_exist_without_video_and_keep_identity_across_slides() -> Result<()> {
        let accessible = AccessibleWindow::new(HWND::default())?;
        let mut view = UiSnapshot {
            photo: Some(crate::ui::PhotoView {
                post_identity: "photo-a".into(),
                index: 0,
                count: 2,
                ready: true,
            }),
            ..UiSnapshot::default()
        };
        let layout = Layout::new(760.0, 560.0).with_view(&view);
        accessible.update(&view, &layout);
        assert!(
            !accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .any(|element| element.id == SEEK_ID)
        );
        view.has_audio = true;
        view.duration = 29.0;
        view.current_time = 0.75;
        accessible.update(&view, &layout);
        let revision = |id| {
            accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .find(|element| element.id == id)
                .expect("audio control")
                .revision
        };
        let seek = revision(SEEK_ID);
        let play = revision(id_from_action(UiAction::TogglePlayback));
        let rate = revision(id_from_action(UiAction::CyclePlaybackRate));
        view.photo.as_mut().unwrap().index = 1;
        view.current_time = 1.2;
        view.playback_rate = 1.5;
        accessible.update(&view, &layout);
        assert!(accessible.validate_action(UiAction::Seek(0.5), seek));
        assert!(accessible.validate_action(UiAction::TogglePlayback, play));
        assert!(accessible.validate_action(UiAction::CyclePlaybackRate, rate));
        assert!(action_name(UiAction::CyclePlaybackRate, &view).contains("1,5×"));
        view.photo.as_mut().unwrap().post_identity = "photo-b".into();
        accessible.update(&view, &layout);
        assert!(!accessible.validate_action(UiAction::Seek(0.5), seek));
        assert!(!accessible.validate_action(UiAction::TogglePlayback, play));
        assert!(!accessible.validate_action(UiAction::CyclePlaybackRate, rate));
        Ok(())
    }

    #[test]
    fn reply_controls_reject_recycled_parent_identity_and_hidden_rows() -> Result<()> {
        use crate::ui::ReplyLink;
        let accessible = AccessibleWindow::new(HWND::default())?;
        let layout = Layout::new(1100.0, 760.0);
        let mut view = UiSnapshot::default();
        view.native.has_post = true;
        view.native.panel = NativePanel::Comments;
        view.native.detail_lines = vec!["Odpowiedzi: 2".into(), "Komentarz".into()];
        view.native.detail_reply_links = vec![
            Some(ReplyLink {
                video_id: "video-a".into(),
                parent_id: "parent-a".into(),
                author: "author".into(),
            }),
            None,
        ];
        accessible.update(&view, &layout);
        let revision = |id| {
            accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .find(|element| element.id == id)
                .expect("visible reply control")
                .revision
        };
        let old_revision = revision(REPLY_BASE);
        let old_node = Node {
            tree: Arc::clone(&accessible.tree),
            id: REPLY_BASE,
            revision: old_revision,
        };
        assert_eq!(
            old_node.property(UIA_HelpTextPropertyId)?.to_string(),
            "video-a:parent-a"
        );
        let old_provider: IInvokeProvider =
            current_fragment(&accessible.tree, REPLY_BASE)?.cast()?;
        assert!(accessible.validate_action(UiAction::OpenReplies(0), old_revision));
        assert!(
            !accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .any(|element| element.id == TEXT_BASE + 3)
        );

        view.native.detail_reply_links[0].as_mut().unwrap().author = "renamed".into();
        accessible.update(&view, &layout);
        assert_eq!(revision(REPLY_BASE), old_revision);
        view.native.detail_reply_links[0]
            .as_mut()
            .unwrap()
            .parent_id = "parent-b".into();
        accessible.update(&view, &layout);
        let parent_b_revision = revision(REPLY_BASE);
        assert!(!accessible.validate_action(UiAction::OpenReplies(0), old_revision));
        // SAFETY: The retained fragment must fail its identity check before
        // attempting to post anything; no live window is required for this.
        let stale_invoke = unsafe { old_provider.Invoke() };
        assert_eq!(stale_invoke.unwrap_err().code(), unavailable().code());

        view.native.panel = NativePanel::Replies;
        view.native.reply_context = view.native.detail_reply_links[0].clone();
        view.native.can_more_replies = true;
        accessible.update(&view, &layout);
        assert!(!accessible.validate_action(UiAction::OpenReplies(0), parent_b_revision));
        let more = revision(id_from_action(UiAction::MoreReplies));
        let back = revision(id_from_action(UiAction::BackToComments));
        assert!(
            !accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .any(|element| element.id == TEXT_BASE)
        );
        view.native.reply_context.as_mut().unwrap().video_id = "video-b".into();
        accessible.update(&view, &layout);
        assert!(!accessible.validate_action(UiAction::MoreReplies, more));
        assert!(!accessible.validate_action(UiAction::BackToComments, back));
        Ok(())
    }

    #[test]
    fn local_remove_provider_cannot_delete_a_different_selected_post() -> Result<()> {
        let accessible = AccessibleWindow::new(HWND::default())?;
        let layout = Layout::new(1100.0, 760.0);
        let mut view = UiSnapshot::default();
        view.native.has_post = true;
        view.native.post_identity = Some("post-a".into());
        view.native.can_remove_local = true;
        accessible.update(&view, &layout);
        let id = id_from_action(UiAction::RemoveLocal);
        let revision = accessible
            .tree
            .lock()
            .unwrap()
            .children
            .iter()
            .find(|element| element.id == id)
            .unwrap()
            .revision;
        let old: IInvokeProvider = current_fragment(&accessible.tree, id)?.cast()?;
        assert!(accessible.validate_action(UiAction::RemoveLocal, revision));
        view.native.post_identity = Some("post-b".into());
        accessible.update(&view, &layout);
        assert!(!accessible.validate_action(UiAction::RemoveLocal, revision));
        // SAFETY: The stale semantic identity fails before posting to a HWND.
        let result = unsafe { old.Invoke() };
        assert_eq!(result.unwrap_err().code(), unavailable().code());
        view.native.can_remove_local = false;
        accessible.update(&view, &layout);
        assert!(
            !accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .any(|element| element.id == id)
        );
        Ok(())
    }

    #[test]
    fn caption_text_is_read_only_and_retained_cues_do_not_change_identity() -> Result<()> {
        let accessible = AccessibleWindow::new(HWND::default())?;
        let mut view = UiSnapshot::default();
        view.native.post_identity = Some("post-a".into());
        view.caption_track_label = "Polski".into();
        view.captions_enabled = true;
        view.timed_caption = "Pierwsza linia\nDruga linia 🎬".into();
        let layout = Layout::new(1100.0, 760.0).with_view(&view);
        accessible.update(&view, &layout);
        let caption = || {
            accessible
                .tree
                .lock()
                .unwrap()
                .children
                .iter()
                .find(|element| element.id == TEXT_BASE + 65_538)
                .cloned()
        };
        let element = caption().expect("visible caption text");
        let node = Node {
            tree: Arc::clone(&accessible.tree),
            id: element.id,
            revision: element.revision,
        };
        assert_eq!(
            node.property(UIA_NamePropertyId)?.to_string(),
            view.timed_caption
        );
        assert_eq!(node.property(UIA_HelpTextPropertyId)?.to_string(), "Napisy");
        assert_eq!(
            i32::try_from(&node.property(UIA_ControlTypePropertyId)?)?,
            UIA_TextControlTypeId.0
        );
        assert!(!bool::try_from(
            &node.property(UIA_IsInvokePatternAvailablePropertyId)?
        )?);
        assert!(element.bounds.top >= layout.video.top);
        assert!(element.bounds.bottom <= layout.video.bottom);
        view.current_time = 1.5;
        accessible.update(&view, &layout);
        assert_eq!(caption().unwrap().revision, element.revision);
        view.timed_caption = "Następny rzeczywisty napis".into();
        accessible.update(&view, &layout);
        assert_ne!(caption().unwrap().revision, element.revision);
        assert_eq!(
            node.property(UIA_NamePropertyId).unwrap_err().code(),
            unavailable().code()
        );
        view.timed_caption.clear();
        accessible.update(&view, &layout);
        assert!(
            caption().is_none(),
            "gaps and disabled captions expose no text"
        );
        Ok(())
    }

    #[test]
    fn metadata_text_is_readable_without_advertising_an_invoke_action() -> Result<()> {
        let tree = Arc::new(Mutex::new(Tree {
            hwnd: 0,
            alive: true,
            bounds: Rect::default(),
            description: String::new(),
            focus: None,
            children: vec![Element {
                id: TEXT_BASE,
                revision: 1,
                identity: None,
                name: "Prawdziwy komentarz z dostawcy".into(),
                accelerator: "",
                bounds: Rect::default(),
                value: None,
                interactive: false,
            }],
            last_revision: 1,
        }));
        let node = Node {
            tree: tree.clone(),
            id: TEXT_BASE,
            revision: 1,
        };
        assert_eq!(
            i32::try_from(&node.property(UIA_ControlTypePropertyId)?)?,
            UIA_TextControlTypeId.0
        );
        assert!(!bool::try_from(
            &node.property(UIA_IsKeyboardFocusablePropertyId)?
        )?);
        assert!(!bool::try_from(
            &node.property(UIA_IsInvokePatternAvailablePropertyId)?
        )?);
        let provider = simple(&tree, TEXT_BASE)?;
        let mut pattern = std::ptr::dangling_mut::<c_void>();
        // SAFETY: Querying an unsupported pattern must initialize a NULL output
        // even though the shared provider type also implements button patterns.
        let result = unsafe {
            (provider.vtable().GetPatternProvider)(
                provider.as_raw(),
                UIA_InvokePatternId,
                &mut pattern,
            )
        };
        assert_eq!(result, S_OK);
        assert!(pattern.is_null());
        let invoke: IInvokeProvider = provider.cast()?;
        // SAFETY: A client casting directly must still never trigger an action
        // for read-only text. No valid action ID exists for the metadata node.
        let rejected = unsafe { invoke.Invoke() };
        assert_eq!(
            rejected.expect_err("text is not actionable").code(),
            E_INVALIDARG
        );
        Ok(())
    }

    #[test]
    fn native_uia_vtables_navigate_and_return_nullable_patterns() -> Result<()> {
        assert_eq!(RawSimple::IID, IRawElementProviderSimple::IID);
        assert_eq!(RawFragment::IID, IRawElementProviderFragment::IID);
        assert_eq!(RawRoot::IID, IRawElementProviderFragmentRoot::IID);
        let tree = Arc::new(Mutex::new(Tree {
            hwnd: 0,
            alive: true,
            bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
            description: String::new(),
            focus: None,
            children: vec![
                Element {
                    id: 1,
                    revision: 1,
                    identity: None,
                    name: "Library".into(),
                    accelerator: "",
                    bounds: Rect::default(),
                    value: None,
                    interactive: true,
                },
                Element {
                    id: VOLUME_ID,
                    revision: 2,
                    identity: None,
                    name: "Volume".into(),
                    accelerator: "",
                    bounds: Rect::default(),
                    value: Some(50.0),
                    interactive: true,
                },
            ],
            last_revision: 2,
        }));
        let root: IRawElementProviderFragment = fragment(&tree, 0, 0).cast()?;
        let mut absent = std::ptr::dangling_mut::<c_void>();
        // SAFETY: This calls our custom provider through the SDK's official
        // vtable type, with a live interface and valid writable output storage.
        let status = unsafe {
            (root.vtable().Navigate)(root.as_raw(), NavigateDirection_Parent, &mut absent)
        };
        assert_eq!(status, S_OK);
        assert!(absent.is_null());

        // SAFETY: Both queried providers are owned by live COM references.
        let child = unsafe { root.Navigate(NavigateDirection_FirstChild)? };
        let simple: IRawElementProviderSimple = child.cast()?;
        // SAFETY: The button exposes an Invoke pattern through a live interface.
        let invoke = unsafe { simple.GetPatternProvider(UIA_InvokePatternId)? };
        let invoke: IInvokeProvider = invoke.cast()?;
        absent = std::ptr::dangling_mut();
        // SAFETY: Unsupported patterns must write NULL despite S_OK. The output
        // pointer starts non-null to detect missing initialization.
        let status = unsafe {
            (simple.vtable().GetPatternProvider)(simple.as_raw(), UIA_TextPatternId, &mut absent)
        };
        assert_eq!(status, S_OK);
        assert!(absent.is_null());

        // SAFETY: The second child exists and supports RangeValue, not Invoke.
        let slider = unsafe { child.Navigate(NavigateDirection_NextSibling)? };
        let slider_simple: IRawElementProviderSimple = slider.cast()?;
        // SAFETY: This provider advertises and owns the range pattern.
        let range: IRangeValueProvider =
            unsafe { slider_simple.GetPatternProvider(UIA_RangeValuePatternId)? }.cast()?;
        // SAFETY: Querying a live range provider reads its owned snapshot.
        assert_eq!(unsafe { range.Value()? }, 50.0);
        tree.lock().expect("test tree lock").children.clear();
        // SAFETY: These retained interfaces were valid before the UI switched
        // mode. Hidden controls must fail before posting any action to HWND.
        let stale_invoke = unsafe { invoke.Invoke() };
        assert_eq!(
            stale_invoke.expect_err("removed button").code(),
            unavailable().code()
        );
        // SAFETY: A removed slider must reject writes as well as reads.
        let stale_slider = unsafe { range.SetValue(75.0) };
        assert_eq!(
            stale_slider.expect_err("removed slider").code(),
            unavailable().code()
        );
        // SAFETY: Old fragment references must not move focus to hidden nodes.
        let stale_focus = unsafe { child.SetFocus() };
        assert_eq!(
            stale_focus.expect_err("removed focus target").code(),
            unavailable().code()
        );
        {
            let mut state = tree.lock().expect("test tree lock");
            // Restore a valid member before disconnecting, so the lifetime
            // assertion below is independent of stale-node membership checks.
            state.children.push(Element {
                id: VOLUME_ID,
                revision: 2,
                identity: None,
                name: "Volume".into(),
                accelerator: "",
                bounds: Rect::default(),
                value: Some(50.0),
                interactive: true,
            });
            state.alive = false;
        }
        // SAFETY: A disconnected object must return unavailable while retained
        // external COM references still exist; it must never access an App.
        let disconnected = unsafe { range.Value() };
        assert_eq!(
            disconnected.expect_err("disconnected provider").code(),
            unavailable().code()
        );
        Ok(())
    }

    #[test]
    fn keyboard_focus_uses_the_owner_queue_and_does_not_claim_child_focus() -> Result<()> {
        use windows::{
            Win32::UI::{
                Input::KeyboardAndMouse::SetFocus,
                WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, WS_CHILD, WS_EX_TOOLWINDOW, WS_POPUP,
                    WS_VISIBLE,
                },
            },
            core::w,
        };

        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                // SAFETY: The test creates and destroys this parent on one
                // thread; destroying it also destroys its owned child HWND.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        // SAFETY: Built-in STATIC windows have no application callbacks. The
        // offscreen tool window keeps this focus test out of the user's layout.
        let owner = TestWindow(unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("RustTok UIA focus test"),
                WS_POPUP | WS_VISIBLE,
                -30000,
                -30000,
                32,
                32,
                None,
                None,
                None,
                None,
            )?
        });
        // SAFETY: This child belongs to the live test parent on the same thread.
        let child = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("Embedded focus owner"),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                16,
                16,
                Some(owner.0),
                None,
                None,
                None,
            )?
        };
        let owner_handle = owner.0.0 as isize;
        // SAFETY: SetFocus runs on the window-owning thread. Its return value
        // represents the *previous* focus and can be NULL on successful focus.
        let _ = unsafe { SetFocus(Some(owner.0)) };
        let root_focus = std::thread::spawn(move || thread_keyboard_focus(owner_handle))
            .join()
            .expect("focus observer did not panic");
        assert_eq!(root_focus, Some(owner_handle));

        // SAFETY: Switch keyboard focus to a native child control, leaving
        // the custom-drawn parent's retained selected control unchanged.
        let _ = unsafe { SetFocus(Some(child)) };
        let child_focus = std::thread::spawn(move || thread_keyboard_focus(owner_handle))
            .join()
            .expect("focus observer did not panic");
        assert_eq!(child_focus, Some(child.0 as isize));
        let tree = Arc::new(Mutex::new(Tree {
            hwnd: owner_handle,
            alive: true,
            bounds: Rect::default(),
            description: String::new(),
            focus: Some(8),
            children: vec![Element {
                id: 8,
                revision: 1,
                identity: None,
                name: "Retained native playback button".into(),
                accelerator: "",
                bounds: Rect::default(),
                value: None,
                interactive: true,
            }],
            last_revision: 1,
        }));
        let observer_tree = tree.clone();
        let native_has_focus = std::thread::spawn(move || {
            let node = Node {
                tree: observer_tree,
                id: 8,
                revision: 1,
            };
            bool::try_from(&node.property(UIA_HasKeyboardFocusPropertyId)?)
        })
        .join()
        .expect("UIA property observer did not panic")?;
        assert!(!native_has_focus);

        let provider: IRawElementProviderFragmentRoot = root(&tree).cast()?;
        let mut focused = std::ptr::dangling_mut::<c_void>();
        // SAFETY: The official UIA vtable sees a live provider and writable
        // output storage; child focus must return S_OK and initialize NULL.
        let status = unsafe { (provider.vtable().GetFocus)(provider.as_raw(), &mut focused) };
        assert_eq!(status, S_OK);
        assert!(focused.is_null());
        assert_eq!(thread_keyboard_focus(0), None);
        Ok(())
    }
}
