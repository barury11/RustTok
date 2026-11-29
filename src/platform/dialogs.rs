use std::{cell::Cell, path::PathBuf};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, HBRUSH},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
        UI::{
            Controls::{EM_SETLIMITTEXT, EM_SETSEL},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            Shell::{
                Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_DONTADDTORECENT,
                FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FileOpenDialog,
                IFileOpenDialog, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, Result, w},
};

pub fn open_files(owner: HWND) -> Result<Vec<PathBuf>> {
    // SAFETY: Called on the initialized STA UI thread. The COM dialog owns its
    // modal loop, and all returned shell string allocations are freed below.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_FORCEFILESYSTEM
                | FOS_FILEMUSTEXIST
                | FOS_ALLOWMULTISELECT
                | FOS_NOCHANGEDIR
                | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(w!("Otwórz filmy lub playlistę JSON"))?;
        dialog.SetFileTypes(&[
            COMDLG_FILTERSPEC {
                pszName: w!("Filmy i playlisty"),
                pszSpec: w!("*.mp4;*.m4v;*.mov;*.wmv;*.webm;*.mkv;*.avi;*.json"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("Wszystkie pliki"),
                pszSpec: w!("*.*"),
            },
        ])?;
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(Vec::new());
            }
            return Err(error);
        }
        let selected = dialog.GetResults()?;
        let mut result = Vec::new();
        for i in 0..selected.GetCount()?.min(1024) {
            let path = selected.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = path.to_string();
            CoTaskMemFree(Some(path.0.cast()));
            result.push(PathBuf::from(text?));
        }
        Ok(result)
    }
}

pub fn open_caption_file(owner: HWND) -> Result<Option<PathBuf>> {
    // SAFETY: This modal shell dialog stays on the application's STA thread;
    // the returned shell allocation is copied then released exactly once.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(w!("Otwórz napisy VTT lub SRT"))?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Napisy VTT i SRT"),
            pszSpec: w!("*.vtt;*.srt"),
        }])?;
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error);
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let text = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(PathBuf::from(text?)))
    }
}

pub fn clipboard_text(owner: HWND) -> Option<String> {
    // SAFETY: Clipboard and global-memory locks are balanced on every path.
    // Clipboard-owned memory is read within GlobalSize and never freed by us.
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
            let global = HGLOBAL(handle.0);
            let bytes = GlobalSize(global);
            if !(2..=262_144).contains(&bytes) {
                return None;
            }
            let pointer = GlobalLock(global).cast::<u16>();
            if pointer.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(pointer, bytes / 2);
            let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..end]);
            let _ = GlobalUnlock(global);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

struct InputState {
    done: Cell<bool>,
    accepted: Cell<bool>,
}

unsafe extern "system" fn input_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: The boxed InputState outlives this window and its modal loop. The
    // procedure only uses Cell; it never lends a mutable application reference.
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const InputState;
        if !pointer.is_null() {
            let state = &*pointer;
            if msg == WM_COMMAND {
                match wparam.0 & 0xffff {
                    1 => {
                        state.accepted.set(true);
                        state.done.set(true);
                        return LRESULT(0);
                    }
                    2 => {
                        state.done.set(true);
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            if msg == WM_CLOSE {
                state.done.set(true);
                return LRESULT(0);
            }
            if msg == WM_NCDESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// The native EDIT control supplies IME, selection, clipboard and screen-reader
/// behavior; the rest of the application remains fully custom drawn.
pub fn import_url(owner: HWND) -> Result<Option<String>> {
    let initial = clipboard_text(owner)
        .filter(|s| s.trim().starts_with("https://"))
        .unwrap_or_default();
    text_input(
        owner,
        "Importuj link — RustTok",
        "Publiczny link TikToka albo bezpośredni adres wideo HTTPS:",
        "Importuj",
        initial.trim(),
        8192,
        false,
    )
}

pub fn search(owner: HWND) -> Result<Option<String>> {
    text_input(
        owner,
        "Szukaj na TikToku — RustTok",
        "Szukaj publicznych filmów i tematów:",
        "Szukaj",
        "",
        256,
        false,
    )
}

pub fn search_library(owner: HWND, initial: &str) -> Result<Option<String>> {
    text_input(
        owner,
        "Szukaj w bibliotece — RustTok",
        "Autor lub opis w lokalnej bibliotece. Puste pole usuwa filtr:",
        "Zastosuj",
        initial,
        crate::app::MAX_LOCAL_QUERY_CHARS * 2,
        true,
    )
}

pub fn profile(owner: HWND, initial: &str) -> Result<Option<String>> {
    text_input(
        owner,
        "Profil — RustTok",
        "Nazwa użytkownika TikToka (bez @):",
        "Otwórz profil",
        initial.trim_start_matches('@'),
        48,
        false,
    )
}

pub fn copy_text(owner: HWND, text: &str) -> Result<()> {
    let units: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    // SAFETY: The movable allocation is filled while locked. Ownership passes
    // to the clipboard only after SetClipboardData succeeds; failures free it.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)?;
        let destination = GlobalLock(memory).cast::<u16>();
        if destination.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(windows::core::Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), destination, units.len());
        let _ = GlobalUnlock(memory);
        if let Err(error) = OpenClipboard(Some(owner)) {
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
        let result = EmptyClipboard().and_then(|()| {
            SetClipboardData(
                CF_UNICODETEXT.0 as u32,
                Some(windows::Win32::Foundation::HANDLE(memory.0)),
            )
            .map(|_| ())
        });
        let _ = CloseClipboard();
        if result.is_err() {
            let _ = GlobalFree(Some(memory));
        }
        result
    }
}

fn text_input(
    owner: HWND,
    title: &str,
    prompt: &str,
    accept_text: &str,
    initial: &str,
    max_units: usize,
    allow_empty: bool,
) -> Result<Option<String>> {
    // SAFETY: All windows and strings belong to the STA UI thread. Dialog state
    // stays boxed until DestroyWindow; controls are owned by the dialog window.
    unsafe {
        let title = super::wide(std::ffi::OsStr::new(title));
        let prompt = super::wide(std::ffi::OsStr::new(prompt));
        let accept_text = super::wide(std::ffi::OsStr::new(accept_text));
        let instance = GetModuleHandleW(None)?;
        let class = w!("RustTok.UrlDialog");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(input_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(std::ptr::without_provenance_mut(
                (COLOR_WINDOW.0 + 1) as usize,
            )),
            ..Default::default()
        });
        let state = Box::new(InputState {
            done: Cell::new(false),
            accepted: Cell::new(false),
        });
        let scale = GetDpiForWindow(owner).max(96) as f32 / 96.0;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let mut owner_rect = windows::Win32::Foundation::RECT::default();
        GetWindowRect(owner, &mut owner_rect)?;
        let window = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class,
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_POPUP,
            owner_rect.left + ((owner_rect.right - owner_rect.left - px(560)) / 2).max(0),
            owner_rect.top + ((owner_rect.bottom - owner_rect.top - px(205)) / 2).max(0),
            px(560),
            px(205),
            Some(owner),
            None,
            Some(instance.into()),
            Some((&*state as *const InputState).cast()),
        )?;
        let result = (|| -> Result<Option<String>> {
            let label = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR(prompt.as_ptr()),
                WS_CHILD | WS_VISIBLE,
                px(20),
                px(20),
                px(510),
                px(22),
                Some(window),
                None,
                Some(instance.into()),
                None,
            )?;
            let initial = super::wide(std::ffi::OsStr::new(initial));
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                w!("EDIT"),
                PCWSTR(initial.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                px(20),
                px(50),
                px(510),
                px(30),
                Some(window),
                Some(HMENU(std::ptr::without_provenance_mut(101))),
                Some(instance.into()),
                None,
            )?;
            SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(max_units)), None);
            let accept = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                PCWSTR(accept_text.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                px(318),
                px(103),
                px(100),
                px(32),
                Some(window),
                Some(HMENU(std::ptr::without_provenance_mut(1))),
                Some(instance.into()),
                None,
            )?;
            let cancel = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                w!("Anuluj"),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                px(430),
                px(103),
                px(100),
                px(32),
                Some(window),
                Some(HMENU(std::ptr::without_provenance_mut(2))),
                Some(instance.into()),
                None,
            )?;
            let font = GetStockObject(DEFAULT_GUI_FONT);
            for child in [label, edit, accept, cancel] {
                SendMessageW(
                    child,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            let _ = EnableWindow(owner, false);
            let _ = ShowWindow(window, SW_SHOW);
            let _ = SetFocus(Some(edit));
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let mut message = MSG::default();
            while !state.done.get() {
                let code = GetMessageW(&mut message, None, 0, 0).0;
                if code == -1 {
                    return Err(windows::core::Error::from_thread());
                }
                if code == 0 {
                    PostQuitMessage(message.wParam.0 as i32);
                    break;
                }
                if !IsDialogMessageW(window, &message).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            if !state.accepted.get() {
                return Ok(None);
            }
            let length = GetWindowTextLengthW(edit).clamp(0, max_units as i32) as usize;
            let mut text = vec![0u16; length + 1];
            let read = GetWindowTextW(edit, &mut text) as usize;
            let text = String::from_utf16_lossy(&text[..read]).trim().to_owned();
            Ok((allow_empty || !text.is_empty()).then_some(text))
        })();
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(window);
        let _ = SetFocus(Some(owner));
        result
    }
}
