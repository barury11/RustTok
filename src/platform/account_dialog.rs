//! A native modal account surface. Its window procedure queues values only;
//! secrets and HTTP never enter HWND state or the UI message loop.

use crate::{
    network::{
        account::{AccountService, AccountStage, AccountUpdate, QrMatrix},
        cookies::CookieSession,
    },
    tiktok::auth::{AccountIdentity, AuthErrorKind},
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::OsStr,
    path::Path,
    sync::mpsc::TryRecvError,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BLACK_BRUSH, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW,
            DEFAULT_CHARSET, DEFAULT_GUI_FONT, DEFAULT_PITCH, DT_CENTER, DT_WORDBREAK,
            DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, GetStockObject, HBRUSH,
            HFONT, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
            OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectObject, WHITE_BRUSH,
        },
        System::{LibraryLoader::GetModuleHandleW, SystemServices::SS_NOPREFIX},
        UI::{
            Controls::{BST_CHECKED, BST_UNCHECKED},
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

const ID_START: usize = 100;
const ID_CANCEL_FLOW: usize = 101;
const ID_LOGOUT: usize = 102;
const ID_REMEMBER: usize = 103;
const ID_CLOSE: usize = 2;
const EVENT_TIMER: usize = 1;

#[derive(Clone, Copy)]
enum DialogEvent {
    Action(usize),
    Tick,
    Paint,
    Close,
}

#[derive(Default)]
struct DialogEvents {
    pending: RefCell<VecDeque<DialogEvent>>,
    done: Cell<bool>,
}

impl DialogEvents {
    fn push(&self, event: DialogEvent) {
        let mut pending = self.pending.borrow_mut();
        let duplicate = |old: &DialogEvent| {
            matches!(
                (old, event),
                (DialogEvent::Tick, DialogEvent::Tick) | (DialogEvent::Paint, DialogEvent::Paint)
            )
        };
        if !pending.iter().any(duplicate) && pending.len() < 64 {
            pending.push_back(event);
        }
    }
    fn pop(&self) -> Option<DialogEvent> {
        self.pending.borrow_mut().pop_front()
    }
}

unsafe extern "system" fn account_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the stable boxed queue outlives HWND and is cleared at NCDESTROY.
    // No reference to the worker/controller or mutable dialog state is lent to
    // callbacks, including when a native child control pumps a nested loop.
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const DialogEvents;
        if !pointer.is_null() {
            let queue = &*pointer;
            match message {
                WM_COMMAND => {
                    queue.push(DialogEvent::Action(wparam.0 & 0xffff));
                    return LRESULT(0);
                }
                WM_TIMER if wparam.0 == EVENT_TIMER => {
                    queue.push(DialogEvent::Tick);
                    return LRESULT(0);
                }
                WM_PAINT => {
                    queue.push(DialogEvent::Paint);
                    return LRESULT(0);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_CLOSE => {
                    queue.push(DialogEvent::Close);
                    return LRESULT(0);
                }
                WM_DESTROY => queue.done.set(true),
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

struct ModalWindow {
    hwnd: HWND,
    owner: HWND,
    owner_enabled: bool,
    fonts: Vec<HFONT>,
}

impl Drop for ModalWindow {
    fn drop(&mut self) {
        // SAFETY: all handles were created on this UI thread. Children are
        // destroyed before their owned fonts; the state queue still exists.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), EVENT_TIMER);
            let _ = DestroyWindow(self.hwnd);
            for font in &self.fonts {
                let _ = DeleteObject((*font).into());
            }
            if self.owner_enabled {
                let _ = EnableWindow(self.owner, true);
            }
            if IsWindow(Some(self.owner)).as_bool() {
                let _ = SetFocus(Some(self.owner));
            }
        }
    }
}

struct Controls {
    start: HWND,
    cancel: HWND,
    logout: HWND,
    remember: HWND,
}

impl Controls {
    fn checked(&self) -> bool {
        // SAFETY: a live native auto-checkbox owned by the modal window.
        unsafe { SendMessageW(self.remember, BM_GETCHECK, None, None).0 == BST_CHECKED.0 as isize }
    }
    fn set_checked(&self, checked: bool) {
        // SAFETY: the state is one of the control's documented constants.
        unsafe {
            SendMessageW(
                self.remember,
                BM_SETCHECK,
                Some(WPARAM(if checked {
                    BST_CHECKED.0
                } else {
                    BST_UNCHECKED.0
                } as usize)),
                None,
            );
        }
    }
    fn enable(&self, busy: bool, authenticated: bool, blocked: bool) {
        // SAFETY: these are live child controls, and no worker handle is passed.
        unsafe {
            let _ = EnableWindow(self.start, !busy && !authenticated && !blocked);
            let _ = EnableWindow(self.cancel, busy);
            let _ = EnableWindow(self.logout, !busy);
        }
    }
}

fn set_text(hwnd: HWND, text: &str) {
    let text = super::wide(OsStr::new(text));
    // SAFETY: the null-terminated buffer lives for the synchronous call.
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
    }
}

fn create_control(
    parent: (HWND, HINSTANCE),
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    id: usize,
    bounds: [i32; 4],
    font: HFONT,
) -> Result<HWND> {
    let (window, instance) = parent;
    let text = super::wide(OsStr::new(text));
    // SAFETY: strings remain valid during creation, the parent owns the child,
    // and font ownership remains with ModalWindow until children are destroyed.
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            bounds[0],
            bounds[1],
            bounds[2],
            bounds[3],
            Some(window),
            (id != 0).then_some(HMENU(std::ptr::without_provenance_mut(id))),
            Some(instance),
            None,
        )?;
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        Ok(hwnd)
    }
}

fn paint(window: HWND, matrix: Option<&QrMatrix>, qr_rect: RECT, font: HFONT) {
    // SAFETY: BeginPaint/EndPaint are paired and only borrowed stock brushes
    // are selected. Integer module rectangles prevent blurred QR boundaries.
    unsafe {
        let mut info = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut info);
        let white = HBRUSH(GetStockObject(WHITE_BRUSH).0);
        let black = HBRUSH(GetStockObject(BLACK_BRUSH).0);
        let mut client = RECT::default();
        let _ = GetClientRect(window, &mut client);
        FillRect(dc, &client, white);
        if let Some(matrix) = matrix {
            let extent = (qr_rect.right - qr_rect.left).min(qr_rect.bottom - qr_rect.top);
            let module = extent / matrix.full_side() as i32;
            if module > 0 {
                let size = module * matrix.full_side() as i32;
                let x = qr_rect.left + (qr_rect.right - qr_rect.left - size) / 2 + 4 * module;
                let y = qr_rect.top + (qr_rect.bottom - qr_rect.top - size) / 2 + 4 * module;
                for row in 0..matrix.side() {
                    let mut column = 0;
                    while column < matrix.side() {
                        if !matrix.is_dark(column, row) {
                            column += 1;
                            continue;
                        }
                        let start = column;
                        while column < matrix.side() && matrix.is_dark(column, row) {
                            column += 1;
                        }
                        let run = RECT {
                            left: x + start as i32 * module,
                            top: y + row as i32 * module,
                            right: x + column as i32 * module,
                            bottom: y + (row + 1) as i32 * module,
                        };
                        FillRect(dc, &run, black);
                    }
                }
            }
        } else {
            let old = SelectObject(dc, font.into());
            let mut text: Vec<u16> = "Kod pojawi się po wybraniu\n„Utwórz kod QR”."
                .encode_utf16()
                .collect();
            let mut bounds = qr_rect;
            bounds.top += (bounds.bottom - bounds.top) / 2 - 24;
            DrawTextW(dc, &mut text, &mut bounds, DT_CENTER | DT_WORDBREAK);
            SelectObject(dc, old);
        }
        let _ = EndPaint(window, &info);
    }
}

fn redraw(window: HWND) {
    // SAFETY: this only marks a live owned window dirty; drawing stays in loop.
    unsafe {
        let _ = InvalidateRect(Some(window), None, false);
    }
}

/// The caller supplies the same owned session used for native browsing. The
/// returned identity is present only after a fresh successful account-info
/// response. Closing cancels work without joining WinHTTP on the UI thread.
pub fn open_account(
    owner: HWND,
    session: CookieSession,
    data_root: &Path,
) -> Result<Option<AccountIdentity>> {
    let queue = Box::<DialogEvents>::default();
    let mut service = AccountService::new(session, data_root.to_path_buf())
        .map_err(|error| Error::new(E_FAIL, error.message))?;
    // SAFETY: all HWNDs, GDI resources and the modal loop are confined to the
    // calling UI thread. ModalWindow handles cleanup on every return path.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("RustTok.AccountDialog");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(account_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let dpi = GetDpiForWindow(owner).max(96);
        let mut work = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(monitor, &mut work).as_bool() {
            return Err(Error::from_thread());
        }
        let work_width = work.rcWork.right - work.rcWork.left;
        let work_height = work.rcWork.bottom - work.rcWork.top;
        let scale = (dpi as f32 / 96.0)
            .min((work_width - 40).max(300) as f32 / 600.0)
            .min((work_height - 80).max(400) as f32 / 680.0);
        let px = |value: i32| (value as f32 * scale).round() as i32;
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP | WS_CLIPCHILDREN;
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: px(600),
            bottom: px(680),
        };
        AdjustWindowRectExForDpi(&mut bounds, style, false, WS_EX_DLGMODALFRAME, dpi)?;
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        let mut owner_rect = RECT::default();
        GetWindowRect(owner, &mut owner_rect)?;
        let x = ((owner_rect.left + owner_rect.right - width) / 2).clamp(
            work.rcWork.left,
            (work.rcWork.right - width).max(work.rcWork.left),
        );
        let y = ((owner_rect.top + owner_rect.bottom - height) / 2).clamp(
            work.rcWork.top,
            (work.rcWork.bottom - height).max(work.rcWork.top),
        );
        let window = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class,
            w!("Konto TikTok — RustTok"),
            style,
            x,
            y,
            width,
            height,
            Some(owner),
            None,
            Some(instance.into()),
            Some((&*queue as *const DialogEvents).cast()),
        )?;
        let mut modal = ModalWindow {
            hwnd: window,
            owner,
            owner_enabled: IsWindowEnabled(owner).as_bool(),
            fonts: Vec::new(),
        };
        let font = CreateFontW(
            -px(16),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32,
            w!("Segoe UI"),
        );
        let font = if font.0.is_null() {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        } else {
            modal.fonts.push(font);
            font
        };
        let rectangle =
            |x: i32, y: i32, width: i32, height: i32| [px(x), px(y), px(width), px(height)];
        let label = |text: &str, bounds| {
            create_control(
                (window, instance.into()),
                w!("STATIC"),
                text,
                WINDOW_STYLE(SS_NOPREFIX.0),
                0,
                bounds,
                font,
            )
        };
        label(
            "Zaloguj się na własne konto TikTok",
            rectangle(22, 18, 556, 26),
        )?;
        label(
            "Kod odczytasz w aplikacji TikTok na telefonie.\nPotwierdź logowanie dopiero po sprawdzeniu nazwy klienta.",
            rectangle(22, 48, 556, 42),
        )?;
        let expiry = label("", rectangle(22, 492, 556, 22))?;
        let status = label("Sprawdzanie bieżącej sesji…", rectangle(22, 520, 556, 64))?;
        let remember = create_control(
            (window, instance.into()),
            w!("BUTTON"),
            "&Zapamiętaj własną sesję na tym komputerze (Windows DPAPI)",
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            ID_REMEMBER,
            rectangle(22, 590, 556, 24),
            font,
        )?;
        let start = create_control(
            (window, instance.into()),
            w!("BUTTON"),
            "&Utwórz kod QR",
            WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            ID_START,
            rectangle(22, 630, 144, 32),
            font,
        )?;
        let cancel = create_control(
            (window, instance.into()),
            w!("BUTTON"),
            "&Przerwij",
            WS_TABSTOP,
            ID_CANCEL_FLOW,
            rectangle(176, 630, 112, 32),
            font,
        )?;
        let logout = create_control(
            (window, instance.into()),
            w!("BUTTON"),
            "&Wyloguj",
            WS_TABSTOP,
            ID_LOGOUT,
            rectangle(298, 630, 132, 32),
            font,
        )?;
        let close = create_control(
            (window, instance.into()),
            w!("BUTTON"),
            "Z&amknij",
            WS_TABSTOP,
            ID_CLOSE,
            rectangle(440, 630, 138, 32),
            font,
        )?;
        let controls = Controls {
            start,
            cancel,
            logout,
            remember,
        };
        controls.set_checked(data_root.join("account.dpapi").is_file());
        let mut identity = None;
        let mut matrix: Option<QrMatrix> = None;
        let mut expires_at = 0;
        let mut shown_remaining = u64::MAX;
        let mut busy = true;
        let mut blocked = false;
        let mut operation = match service.verify(controls.checked()) {
            Ok(operation) => operation,
            Err(error) => {
                set_text(status, &error.message);
                busy = false;
                0
            }
        };
        controls.enable(busy, false, blocked);
        if SetTimer(Some(window), EVENT_TIMER, 100, None) == 0 {
            return Err(Error::from_thread());
        }
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetFocus(Some(close));
        let qr_rect = RECT {
            left: px(105),
            top: px(95),
            right: px(495),
            bottom: px(485),
        };
        let mut message = MSG::default();
        while !queue.done.get() {
            let code = GetMessageW(&mut message, None, 0, 0).0;
            if code == -1 {
                return Err(Error::from_thread());
            }
            if code == 0 {
                PostQuitMessage(message.wParam.0 as i32);
                break;
            }
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            while let Some(event) = queue.pop() {
                match event {
                    DialogEvent::Close | DialogEvent::Action(ID_CLOSE) => {
                        queue.done.set(true);
                        break;
                    }
                    DialogEvent::Paint => paint(window, matrix.as_ref(), qr_rect, font),
                    DialogEvent::Action(ID_REMEMBER) => {
                        if let Err(error) = service.remember(controls.checked()) {
                            set_text(status, &error.message);
                        }
                    }
                    DialogEvent::Action(id @ (ID_START | ID_CANCEL_FLOW | ID_LOGOUT)) => {
                        let result = match id {
                            ID_START => service.begin(controls.checked()),
                            ID_CANCEL_FLOW => service.cancel(),
                            _ => service.logout(),
                        };
                        match result {
                            Ok(next) => {
                                operation = next;
                                busy = id != ID_CANCEL_FLOW;
                                matrix = None;
                                expires_at = 0;
                                set_text(expiry, "");
                                set_text(
                                    status,
                                    match id {
                                        ID_START => "Pobieranie kodu QR…",
                                        ID_CANCEL_FLOW => "Przerywanie oczekiwania…",
                                        _ => "Wylogowywanie i usuwanie lokalnej sesji…",
                                    },
                                );
                                controls.enable(busy, identity.is_some(), blocked);
                                redraw(window);
                            }
                            Err(error) => set_text(status, &error.message),
                        }
                    }
                    DialogEvent::Tick => {
                        loop {
                            let event = match service.try_event() {
                                Ok(event) if event.operation == operation => event,
                                Ok(_) => continue,
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    busy = false;
                                    blocked = true;
                                    matrix = None;
                                    expires_at = 0;
                                    set_text(expiry, "");
                                    set_text(
                                        status,
                                        "Obsługa konta zakończyła się. Zamknij to okno.",
                                    );
                                    controls.enable(busy, identity.is_some(), blocked);
                                    redraw(window);
                                    break;
                                }
                            };
                            match event.update {
                                AccountUpdate::Status { stage, message } => {
                                    busy = matches!(
                                        stage,
                                        AccountStage::Starting
                                            | AccountStage::AwaitingScan
                                            | AccountStage::Scanned
                                            | AccountStage::Verifying
                                    );
                                    if !matches!(
                                        stage,
                                        AccountStage::AwaitingScan | AccountStage::Scanned
                                    ) {
                                        matrix = None;
                                        expires_at = 0;
                                        set_text(expiry, "");
                                    }
                                    set_text(status, &message);
                                }
                                AccountUpdate::Qr {
                                    matrix: new_matrix,
                                    expires_at_unix,
                                } => {
                                    matrix = Some(new_matrix);
                                    expires_at = expires_at_unix;
                                    shown_remaining = u64::MAX;
                                    busy = true;
                                }
                                AccountUpdate::Authenticated {
                                    identity: account,
                                    remembered,
                                    persistence_error,
                                } => {
                                    let name = account
                                        .username
                                        .as_ref()
                                        .map(|value| format!("@{value}"))
                                        .or_else(|| account.display_name.clone())
                                        .unwrap_or_else(|| account.id.clone());
                                    let mut text =
                                        format!("TikTok potwierdził aktywną sesję: {name}.");
                                    if let Some(error) = persistence_error {
                                        text.push(' ');
                                        text.push_str(&error);
                                    } else if remembered {
                                        text.push_str(" Sesja została zaszyfrowana dla tego użytkownika Windows.");
                                    }
                                    controls.set_checked(remembered);
                                    identity = Some(account);
                                    busy = false;
                                    matrix = None;
                                    expires_at = 0;
                                    set_text(expiry, "");
                                    set_text(status, &text);
                                }
                                AccountUpdate::LoggedOut { message, .. } => {
                                    identity = None;
                                    matrix = None;
                                    expires_at = 0;
                                    busy = false;
                                    controls.set_checked(false);
                                    set_text(expiry, "");
                                    set_text(status, &message);
                                }
                                AccountUpdate::Problem(error) => {
                                    busy = false;
                                    matrix = None;
                                    expires_at = 0;
                                    set_text(expiry, "");
                                    blocked |= matches!(
                                        error.kind,
                                        Some(
                                            AuthErrorKind::RateLimited
                                                | AuthErrorKind::VerificationRequired
                                                | AuthErrorKind::Denied
                                                | AuthErrorKind::DomainRedirect
                                        )
                                    );
                                    set_text(status, &error.message);
                                }
                            }
                            controls.enable(busy, identity.is_some(), blocked);
                            redraw(window);
                        }
                        if expires_at != 0 {
                            let now = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs();
                            let remaining = expires_at.saturating_sub(now);
                            if remaining != shown_remaining {
                                shown_remaining = remaining;
                                set_text(
                                    expiry,
                                    &format!(
                                        "Kod QR ważny jeszcze: {} min {:02} s",
                                        remaining / 60,
                                        remaining % 60
                                    ),
                                );
                            }
                            if remaining == 0 {
                                matrix = None;
                                expires_at = 0;
                                busy = false;
                                set_text(status, "Kod QR wygasł. Nowy kod utworzysz przyciskiem.");
                                controls.enable(busy, identity.is_some(), blocked);
                                redraw(window);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // Stop before HWND cleanup. Drop never waits for WinHTTP and the worker
        // owns no window pointer, so a late HTTP return cannot touch this UI.
        drop(service);
        drop(modal);
        Ok(identity)
    }
}
