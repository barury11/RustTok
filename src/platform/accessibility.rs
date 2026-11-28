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

use crate::{
    online::OnlinePage,
    ui::{Layout, Rect, UiAction, UiSnapshot},
};

pub const ACCESSIBILITY_ACTION_MESSAGE: u32 = WM_APP + 4;
pub const ACCESSIBILITY_FOCUS_MESSAGE: u32 = WM_APP + 5;
const ROW_BASE: usize = 1000;
const SEEK_BASE: usize = 1_000_000;
const VOLUME_BASE: usize = 2_000_000;
const SEEK_ID: usize = 11;
const VOLUME_ID: usize = 12;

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
        100 => Some(UiAction::OpenOnline(OnlinePage::ForYou)),
        101 => Some(UiAction::OpenOnline(OnlinePage::Following)),
        102 => Some(UiAction::OpenOnline(OnlinePage::Explore)),
        103 => Some(UiAction::OpenOnline(OnlinePage::Live)),
        104 => Some(UiAction::OpenOnline(OnlinePage::Messages)),
        105 => Some(UiAction::OpenOnline(OnlinePage::Studio)),
        106 => Some(UiAction::OpenOnline(OnlinePage::Login)),
        107 => Some(UiAction::OnlineSearch),
        108 => Some(UiAction::OnlineBack),
        109 => Some(UiAction::OnlineForward),
        110 => Some(UiAction::OnlineReload),
        111 => Some(UiAction::OnlineExternal),
        112 => Some(UiAction::OnlineRetry),
        113 => Some(UiAction::OnlineInstallRuntime),
        114 => Some(UiAction::ShowLocal),
        115 => Some(UiAction::OnlineFocus),
        ROW_BASE..SEEK_BASE => Some(UiAction::Select(id - ROW_BASE)),
        SEEK_BASE..=1_001_000 => Some(UiAction::Seek((id - SEEK_BASE) as f32 / 1000.0)),
        VOLUME_BASE..=2_001_000 => Some(UiAction::Volume((id - VOLUME_BASE) as f32 / 1000.0)),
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
        UiAction::OpenOnline(page) => match page {
            OnlinePage::ForYou => 100,
            OnlinePage::Following => 101,
            OnlinePage::Explore => 102,
            OnlinePage::Live => 103,
            OnlinePage::Messages => 104,
            OnlinePage::Studio => 105,
            OnlinePage::Login => 106,
        },
        UiAction::OnlineSearch => 107,
        UiAction::OnlineBack => 108,
        UiAction::OnlineForward => 109,
        UiAction::OnlineReload => 110,
        UiAction::OnlineExternal => 111,
        UiAction::OnlineRetry => 112,
        UiAction::OnlineInstallRuntime => 113,
        UiAction::ShowLocal => 114,
        UiAction::OnlineFocus => 115,
    }
}

fn online_action_name(action: UiAction) -> &'static str {
    match action {
        UiAction::OpenOnline(page) => page.label(),
        UiAction::OnlineSearch => "Szukaj w TikToku",
        UiAction::OnlineBack => "Wstecz",
        UiAction::OnlineForward => "Dalej",
        UiAction::OnlineReload => "Odśwież stronę",
        UiAction::OnlineExternal => "Otwórz aktualną stronę w przeglądarce",
        UiAction::OnlineRetry => "Spróbuj ponownie uruchomić TikToka",
        UiAction::OnlineInstallRuntime => "Pobierz WebView2 z witryny Microsoftu",
        UiAction::ShowLocal => "Wróć do odtwarzacza lokalnego",
        UiAction::OnlineFocus => "Przejdź do strony TikTok",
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
    name: String,
    accelerator: &'static str,
    bounds: Rect,
    value: Option<f64>,
}

struct Tree {
    hwnd: isize,
    alive: bool,
    bounds: Rect,
    description: String,
    focus: Option<usize>,
    children: Vec<Element>,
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
    // A WebView2 child or modal control can own keyboard focus while the native
    // root remains foreground. In that case its own provider reports focus.
    foreground == hwnd && thread_keyboard_focus(hwnd) == Some(hwnd)
}

#[derive(Clone)]
struct Node {
    tree: SharedTree,
    id: usize,
}

impl Node {
    fn state(&self) -> Result<MutexGuard<'_, Tree>> {
        let tree = self.tree.lock().map_err(|_| Error::from_hresult(E_FAIL))?;
        if !tree.alive
            || (self.id != 0 && !tree.children.iter().any(|element| element.id == self.id))
        {
            return Err(unavailable());
        }
        Ok(tree)
    }

    fn post(&self, message: u32, action: usize) -> Result<()> {
        let hwnd = {
            // Recheck membership on every invocation, not just when the client
            // first obtained its retained IInvokeProvider/RangeValue interface.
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
        // application mutations and validates the action against current mode.
        unsafe { PostMessageW(Some(hwnd), message, WPARAM(action), LPARAM(0)) }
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
            UIA_HelpTextPropertyId => VARIANT::from(if self.id == 0 {
                tree.description.as_str()
            } else {
                ""
            }),
            UIA_AutomationIdPropertyId => VARIANT::from(format!("rusttok-{}", self.id).as_str()),
            UIA_ClassNamePropertyId => VARIANT::from("RustTokNativeControl"),
            UIA_FrameworkIdPropertyId => VARIANT::from("RustTok"),
            UIA_ControlTypePropertyId => VARIANT::from(if self.id == 0 {
                UIA_PaneControlTypeId.0
            } else if child.is_some_and(|element| element.value.is_some()) {
                UIA_SliderControlTypeId.0
            } else {
                UIA_ButtonControlTypeId.0
            }),
            UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId
            | UIA_IsEnabledPropertyId => VARIANT::from(true),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(true),
            UIA_IsPasswordPropertyId => VARIANT::from(false),
            UIA_AcceleratorKeyPropertyId => {
                VARIANT::from(child.map_or("", |element| element.accelerator))
            }
            UIA_IsInvokePatternAvailablePropertyId => {
                VARIANT::from(child.is_some_and(|element| element.value.is_none()))
            }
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
        screen_rect(tree.hwnd, rect)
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
        Ok(id.map(|id| fragment(&self.tree, id)))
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

fn fragment(tree: &SharedTree, id: usize) -> RawFragment {
    let node = Node {
        tree: Arc::clone(tree),
        id,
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
        },
    }
    .into()
}

fn simple(tree: &SharedTree, id: usize) -> Result<IRawElementProviderSimple> {
    fragment(tree, id).cast()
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

fn runtime_id(id: usize) -> Result<*mut SAFEARRAY> {
    if id == 0 {
        return Ok(ptr::null_mut());
    }
    // SAFETY: A two-element VT_I4 SAFEARRAY is allocated for UIA runtime IDs.
    let array = unsafe { SafeArrayCreateVector(VT_I4, 0, 2) };
    if array.is_null() {
        return Err(Error::from_hresult(E_OUTOFMEMORY));
    }
    for (index, value) in [UiaAppendRuntimeId as i32, id as i32].iter().enumerate() {
        // SAFETY: Both indices are in the allocated array and value is an i32.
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
                        (pattern == UIA_InvokePatternId && element.value.is_none())
                            || (pattern == UIA_RangeValuePatternId && element.value.is_some())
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
                        self.node.state().and_then(|_| runtime_id(self.node.id)),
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
        let value = self.node.state().and_then(|tree| {
            for element in &tree.children {
                let rect = screen_rect(tree.hwnd, element.bounds)?;
                if x >= rect.left
                    && y >= rect.top
                    && x < rect.left + rect.width
                    && y < rect.top + rect.height
                {
                    return Ok(Some(fragment(&self.node.tree, element.id)));
                }
            }
            Ok(Some(fragment(&self.node.tree, 0)))
        });
        // SAFETY: The helper transfers a valid provider reference or an error.
        unsafe { write_interface(out, value) }
    }

    unsafe fn GetFocus(&self, out: *mut *mut c_void) -> HRESULT {
        let value = self
            .node
            .focused_native_id()
            .map(|id| id.map(|id| fragment(&self.node.tree, id)));
        // SAFETY: Focus in another HWND, including our WebView child, is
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

    pub fn update(&self, view: &UiSnapshot, layout: &Layout) {
        let mut children = Vec::new();
        let mut add = |id, name: &str, bounds, accelerator, value| {
            children.push(Element {
                id,
                name: name.to_owned(),
                accelerator,
                bounds,
                value,
            })
        };
        if view.online.is_some() {
            for action in layout.focusable_actions_view(view) {
                if action == UiAction::ShowHelp {
                    continue;
                }
                if let Some(bounds) = layout.action_bounds_view(view, action) {
                    add(
                        id_from_action(action),
                        online_action_name(action),
                        bounds,
                        "",
                        None,
                    );
                }
            }
        } else {
            add(1, "Wszystkie filmy", layout.all, "", None);
            add(2, "Zapisane filmy", layout.bookmarks, "", None);
            add(100, "TikTok online", layout.online_entry, "", None);
            for (index, (entry, bounds)) in view.entries.iter().zip(&layout.rows).enumerate() {
                add(
                    ROW_BASE + index,
                    &format!("{} — {}", entry.author, entry.title),
                    *bounds,
                    "",
                    None,
                );
            }
            add(3, "Otwórz plik", layout.open_file, "Ctrl+O", None);
            add(4, "Importuj link", layout.import_url, "Ctrl+L", None);
            if view.has_video {
                add(5, "Poprzedni film", layout.previous, "Up", None);
                add(6, "Następny film", layout.next, "Down", None);
                add(
                    7,
                    if view.bookmarked {
                        "Usuń z zapisanych"
                    } else {
                        "Zapisz film"
                    },
                    layout.bookmark,
                    "B",
                    None,
                );
                add(
                    8,
                    if view.paused { "Odtwarzaj" } else { "Pauza" },
                    layout.playback,
                    "Space",
                    None,
                );
                add(
                    9,
                    if view.muted {
                        "Włącz dźwięk"
                    } else {
                        "Wycisz"
                    },
                    layout.mute,
                    "M",
                    None,
                );
                let progress = if view.duration.is_finite()
                    && view.duration > 0.0
                    && view.current_time.is_finite()
                {
                    (view.current_time / view.duration * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                add(
                    SEEK_ID,
                    "Pozycja odtwarzania w procentach",
                    layout.progress,
                    "Left;Right",
                    Some(progress),
                );
                add(
                    VOLUME_ID,
                    "Głośność w procentach",
                    layout.volume,
                    "+;-",
                    Some(f64::from(view.volume.clamp(0.0, 1.0)) * 100.0),
                );
            }
        }
        add(10, "Pomoc i skróty klawiaturowe", layout.help, "F1", None);

        let mut tree = self
            .tree
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = tree
            .children
            .iter()
            .map(|element| element.id)
            .ne(children.iter().map(|element| element.id));
        let focus = view
            .focused
            .map(id_from_action)
            .filter(|id| children.iter().any(|element| element.id == *id));
        let focus_changed = tree.focus != focus;
        tree.bounds = Rect::new(0.0, 0.0, layout.width, layout.height);
        tree.description = if let Some(online) = &view.online {
            format!(
                "{}. {}. Adres strony: {}",
                online.page.label(),
                view.status,
                online.url
            )
        } else {
            format!("{}. {}", view.title, view.status)
        };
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
        assert_eq!(action_from_id(usize::MAX), None);
        for action in OnlinePage::ALL
            .into_iter()
            .map(UiAction::OpenOnline)
            .chain([
                UiAction::OnlineSearch,
                UiAction::OnlineBack,
                UiAction::OnlineForward,
                UiAction::OnlineReload,
                UiAction::OnlineExternal,
                UiAction::OnlineRetry,
                UiAction::OnlineInstallRuntime,
                UiAction::ShowLocal,
                UiAction::OnlineFocus,
            ])
        {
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
                    name: "Library".into(),
                    accelerator: "",
                    bounds: Rect::default(),
                    value: None,
                },
                Element {
                    id: VOLUME_ID,
                    name: "Volume".into(),
                    accelerator: "",
                    bounds: Rect::default(),
                    value: Some(50.0),
                },
            ],
        }));
        let root: IRawElementProviderFragment = fragment(&tree, 0).cast()?;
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
                name: "Volume".into(),
                accelerator: "",
                bounds: Rect::default(),
                value: Some(50.0),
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

        // SAFETY: Switch keyboard focus to a child as WebView2 does, leaving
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
                name: "Retained native playback button".into(),
                accelerator: "",
                bounds: Rect::default(),
                value: None,
            }],
        }));
        let observer_tree = tree.clone();
        let native_has_focus = std::thread::spawn(move || {
            let node = Node {
                tree: observer_tree,
                id: 8,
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
