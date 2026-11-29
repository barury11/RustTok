//! Borderless fullscreen keeps the same HWND, swap chain and media source.
//! WINDOWPLACEMENT coordinates are restored through SetWindowPlacement, never
//! reused as screen coordinates (which would shift windows around the taskbar).

use super::*;
use windows::Win32::{
    Foundation::{ERROR_SUCCESS, SetLastError},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow,
    },
};

#[derive(Clone, Copy)]
pub(super) struct WindowedState {
    placement: WINDOWPLACEMENT,
    style: isize,
    ex_style: isize,
    rect: RECT,
    dpi: u32,
}

fn set_style(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX, value: isize) -> Result<()> {
    // SAFETY: The live HWND belongs to this UI thread. Clear LastError because
    // zero can mean either a previous zero style or an actual API failure.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        if SetWindowLongPtrW(hwnd, index, value) == 0 && GetLastError() != ERROR_SUCCESS {
            return Err(Error::from_thread());
        }
    }
    Ok(())
}

pub(super) fn has_fullscreen_style(hwnd: HWND) -> bool {
    // SAFETY: This read-only query is also used by our own window procedure.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    style & WS_POPUP.0 != 0 && style & WS_OVERLAPPEDWINDOW.0 == 0
}

fn monitor_rect(hwnd: HWND, suggested: Option<&RECT>) -> Result<RECT> {
    // SAFETY: Both queries copy Windows-owned monitor data into stack values.
    // On WM_DPICHANGED the suggested rectangle identifies the destination
    // monitor even before Windows has moved the old window rectangle there.
    unsafe {
        let monitor = if let Some(rect) = suggested {
            MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        Ok(info.rcMonitor)
    }
}

pub(super) fn fit_to_monitor(hwnd: HWND, suggested: Option<&RECT>) -> Result<()> {
    let rect = monitor_rect(hwnd, suggested)?;
    // SAFETY: Physical monitor coordinates match the per-monitor-v2 HWND.
    // There is no exclusive display-mode switch or topmost-window change.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
        )
    }
}

impl WindowedState {
    fn capture(hwnd: HWND) -> Result<Self> {
        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let mut rect = RECT::default();
        // SAFETY: Read-only queries of the live application window.
        unsafe {
            GetWindowPlacement(hwnd, &mut placement)?;
            GetWindowRect(hwnd, &mut rect)?;
            Ok(Self {
                placement,
                style: GetWindowLongPtrW(hwnd, GWL_STYLE),
                ex_style: GetWindowLongPtrW(hwnd, GWL_EXSTYLE),
                rect,
                dpi: GetDpiForWindow(hwnd),
            })
        }
    }

    fn enter(&self, hwnd: HWND) -> Result<()> {
        let style =
            (self.style as u32 & !(WS_OVERLAPPEDWINDOW | WS_MINIMIZE | WS_MAXIMIZE).0) | WS_POPUP.0;
        let ex_style = self.ex_style as u32
            & !(WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE).0;
        set_style(hwnd, GWL_STYLE, style as isize)?;
        set_style(hwnd, GWL_EXSTYLE, ex_style as isize)?;
        fit_to_monitor(hwnd, None)
    }

    fn restore(&self, hwnd: HWND) -> Result<()> {
        set_style(hwnd, GWL_STYLE, self.style)?;
        set_style(hwnd, GWL_EXSTYLE, self.ex_style)?;
        // SAFETY: Only WINDOWPLACEMENT consumes its workspace coordinates.
        // It also preserves the original maximized state and lets Windows move
        // the window to a remaining monitor if its old monitor was removed.
        unsafe {
            SetWindowPlacement(hwnd, &self.placement)?;
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
            )
        }
    }

    fn matches(&self, hwnd: HWND) -> Result<bool> {
        let current = Self::capture(hwnd)?;
        Ok(current.style == self.style
            && current.ex_style == self.ex_style
            && current.rect == self.rect
            && current.dpi == self.dpi
            && current.placement.showCmd == self.placement.showCmd
            && current.placement.rcNormalPosition == self.placement.rcNormalPosition)
    }
}

#[derive(Default)]
pub(super) struct SmokeState {
    phase: u8,
    original: Option<WindowedState>,
    maximized: Option<WindowedState>,
    source_key: Option<String>,
    source_load_count: Option<u64>,
    pub new_frame_ready: bool,
    new_frames_presented: u64,
    first_frame_count: u64,
    phase_frame_count: u64,
    seconds: Vec<f64>,
    last_seconds: Option<f64>,
    monitor: Option<RECT>,
    normal_restored: bool,
    maximized_restored: bool,
    pub verified: bool,
}

impl SmokeState {
    pub fn report(&self, hwnd: HWND, load_count: u64) -> serde_json::Value {
        let final_state = WindowedState::capture(hwnd).ok();
        let rect = |value: RECT| [value.left, value.top, value.right, value.bottom];
        serde_json::json!({
            "fullscreen_verified": self.verified,
            "fullscreen_phase": self.phase,
            "fullscreen_windowed_restore_verified": self.normal_restored,
            "fullscreen_maximized_restore_verified": self.maximized_restored,
            "fullscreen_source_unchanged": self.verified && self.source_load_count == Some(load_count),
            "fullscreen_source_load_count_before": self.source_load_count,
            "fullscreen_source_load_count_after": load_count,
            "fullscreen_new_frames_presented": self.new_frames_presented.saturating_sub(self.first_frame_count),
            "fullscreen_seconds_samples": self.seconds,
            "fullscreen_window_rect_before": self.original.map(|state| rect(state.rect)),
            "fullscreen_window_rect_after": final_state.map(|state| rect(state.rect)),
            "fullscreen_monitor_rect": self.monitor.map(rect),
            "fullscreen_dpi_before": self.original.map(|state| state.dpi),
            "fullscreen_dpi_after": final_state.map(|state| state.dpi),
        })
    }
}

impl Application {
    pub(super) fn toggle_fullscreen(&mut self) -> Result<()> {
        if let Some(saved) = self.fullscreen {
            saved.restore(self.hwnd)?;
            self.fullscreen = None;
        } else {
            let saved = WindowedState::capture(self.hwnd)?;
            // Keep the snapshot until restoration succeeds, including recovery
            // from a rare partial SetWindowLongPtr/SetWindowPos failure.
            self.fullscreen = Some(saved);
            if let Err(error) = saved.enter(self.hwnd) {
                if saved.restore(self.hwnd).is_ok() {
                    self.fullscreen = None;
                }
                self.view.is_fullscreen = self.fullscreen.is_some();
                self.view_dirty = true;
                self.dirty = true;
                return Err(error);
            }
        }
        self.view.is_fullscreen = self.fullscreen.is_some();
        self.view.hovered = None;
        self.view_dirty = true;
        self.dirty = true;
        self.resize()
    }

    pub(super) fn advance_fullscreen_smoke_after_present(&mut self) -> Result<()> {
        if !self.options.smoke_resume || !self.view.has_video || self.renderer.is_occluded() {
            return Ok(());
        }
        if self.fullscreen_smoke.new_frame_ready {
            self.fullscreen_smoke.new_frame_ready = false;
            self.fullscreen_smoke.new_frames_presented += 1;
        }
        if !self.history.smoke.complete || self.fullscreen_smoke.verified {
            return Ok(());
        }
        let now = self.player.current_time();
        let key = self.state.current().map(crate::app::video_key);
        if !now.is_finite() || self.player.is_paused() || self.player.is_seeking() {
            return Err(fail(
                "Test pełnego ekranu wymaga ciągłego odtwarzania filmu.",
            ));
        }
        if self.fullscreen_smoke.phase == 0 {
            self.smoke_stage = "fullscreen_enter_windowed";
            self.fullscreen_smoke.original = Some(WindowedState::capture(self.hwnd)?);
            self.fullscreen_smoke.source_key = key;
            self.fullscreen_smoke.source_load_count = Some(self.media_load_count);
            self.fullscreen_smoke.first_frame_count = self.fullscreen_smoke.new_frames_presented;
            self.key(0x7a, false, false, false)?; // Actual F11 path.
        } else {
            if !self.active_source
                || key != self.fullscreen_smoke.source_key
                || self.fullscreen_smoke.source_load_count != Some(self.media_load_count)
                || self
                    .fullscreen_smoke
                    .last_seconds
                    .is_some_and(|last| now + 0.02 < last)
            {
                return Err(fail(
                    "Pełny ekran zresetował źródło lub pozycję filmu.",
                ));
            }
            self.fullscreen_smoke.last_seconds = Some(now);
            if self.fullscreen_smoke.new_frames_presented
                < self.fullscreen_smoke.phase_frame_count + 3
                || self
                    .fullscreen_smoke
                    .seconds
                    .last()
                    .is_none_or(|last| now < last + 0.15)
            {
                return Ok(());
            }
            match self.fullscreen_smoke.phase {
                1 | 3 => {
                    self.smoke_stage = "fullscreen_verify_monitor_and_exit";
                    let current = WindowedState::capture(self.hwnd)?;
                    let monitor = monitor_rect(self.hwnd, None)?;
                    if self.fullscreen.is_none()
                        || !has_fullscreen_style(self.hwnd)
                        || current.rect != monitor
                    {
                        return Err(fail(
                            "Pełny ekran nie pokrywa rzeczywistego monitora.",
                        ));
                    }
                    self.fullscreen_smoke.monitor = Some(monitor);
                    self.key(0x1b, false, false, false)?; // Actual Escape path.
                }
                2 => {
                    self.smoke_stage = "fullscreen_verify_windowed_and_maximize";
                    let original = self
                        .fullscreen_smoke
                        .original
                        .ok_or_else(|| fail("Brak zapisu okna."))?;
                    if self.fullscreen.is_some() || !original.matches(self.hwnd)? {
                        return Err(fail(
                            "Powrót z pełnego ekranu zmienił położenie, styl lub DPI okna.",
                        ));
                    }
                    self.fullscreen_smoke.normal_restored = true;
                    // SAFETY: A normal window command on the same live HWND;
                    // source and playback intent are deliberately untouched.
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_MAXIMIZE);
                    }
                    self.resize()?;
                    // SAFETY: Read-only maximized-state query of our live HWND.
                    if !unsafe { IsZoomed(self.hwnd).as_bool() } {
                        return Err(fail(
                            "Test nie uzyskał zmaksymalizowanego okna.",
                        ));
                    }
                    self.fullscreen_smoke.maximized = Some(WindowedState::capture(self.hwnd)?);
                    self.key(0x7a, false, false, false)?;
                }
                4 => {
                    self.smoke_stage = "fullscreen_verify_maximized_restore";
                    let maximized = self
                        .fullscreen_smoke
                        .maximized
                        .ok_or_else(|| fail("Brak zapisu maksymalizacji."))?;
                    if self.fullscreen.is_some() || !maximized.matches(self.hwnd)? {
                        return Err(fail(
                            "Powrót z pełnego ekranu nie przywrócił maksymalizacji.",
                        ));
                    }
                    self.fullscreen_smoke.maximized_restored = true;
                    self.fullscreen_smoke
                        .original
                        .ok_or_else(|| fail("Brak zapisu okna."))?
                        .restore(self.hwnd)?;
                    self.resize()?;
                }
                5 => {
                    self.smoke_stage = "fullscreen_verify_final_playback";
                    if !self
                        .fullscreen_smoke
                        .original
                        .ok_or_else(|| fail("Brak zapisu okna."))?
                        .matches(self.hwnd)?
                    {
                        return Err(fail(
                            "Test pełnego ekranu nie zakończył się w pierwotnym oknie.",
                        ));
                    }
                    self.fullscreen_smoke.verified = true;
                }
                _ => return Err(fail("Nieprawidłowa faza testu pełnego ekranu.")),
            }
        }
        self.fullscreen_smoke.seconds.push(now);
        self.fullscreen_smoke.last_seconds = Some(now);
        self.fullscreen_smoke.phase_frame_count = self.fullscreen_smoke.new_frames_presented;
        self.fullscreen_smoke.phase += 1;
        Ok(())
    }
}
