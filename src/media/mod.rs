//! Windows Media Foundation frame-server playback.
//!
//! The Media Engine decodes and presents audio through Windows. Video stays in
//! D3D11 textures: `transfer_frame` performs a GPU blit into the renderer's surface
//! without mapping decoded frames into CPU memory. Actual hardware decoding still
//! depends on the codec, installed decoder, driver, and device.

use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    os::windows::ffi::OsStrExt,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HANDLE, HWND, LPARAM, RECT, S_FALSE, S_OK, WPARAM},
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        },
        Media::MediaFoundation::{
            CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
            IMFMediaEngineClassFactory, IMFMediaEngineEx, IMFMediaEngineNotify,
            IMFMediaEngineNotify_Impl, MF_E_AUDIO_PLAYBACK_DEVICE_IN_USE,
            MF_E_AUDIO_PLAYBACK_DEVICE_INVALIDATED, MF_E_AUDIO_SERVICE_NOT_RUNNING,
            MF_E_CANNOT_CREATE_SINK, MF_E_NO_AUDIO_PLAYBACK_DEVICE, MF_MEDIA_ENGINE_CALLBACK,
            MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_NOTIFYSTABLESTATE,
            MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC, MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA,
            MF_MEDIA_ENGINE_REAL_TIME_MODE, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
            MFARGB, MFCreateAttributes, MFCreateDXGIDeviceManager, MFSTARTUP_FULL, MFShutdown,
            MFStartup, MFVideoNormalizedRect,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            Threading::SetEvent,
        },
        UI::WindowsAndMessaging::{PostMessageW, WM_APP},
    },
    core::{BSTR, Error, HRESULT, Interface, Result, implement},
};

pub mod byte_stream;
use byte_stream::SourceHandle;

/// Posted to the application window with `WPARAM = MF_MEDIA_ENGINE_EVENT` and
/// `LPARAM = param2` (the extended HRESULT for an error event).
pub const MEDIA_EVENT_MESSAGE: u32 = WM_APP + 1;

/// Balances Media Foundation startup and shutdown on the creating thread.
///
/// Create after initializing COM, before any player. Drop every player before
/// dropping this guard, and drop the guard before calling `CoUninitialize`.
pub struct MediaFoundationGuard {
    _same_thread: PhantomData<Rc<()>>,
}

impl MediaFoundationGuard {
    pub fn startup() -> Result<Self> {
        // SAFETY: Called on the application's COM-initialized UI thread, not on
        // a Media Foundation work queue. Every success is balanced in Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(Self {
            _same_thread: PhantomData,
        })
    }
}

impl Drop for MediaFoundationGuard {
    fn drop(&mut self) {
        // SAFETY: The caller owns the documented lifetime ordering; the marker
        // prevents moving the guard to a work-queue thread.
        let _ = unsafe { MFShutdown() };
    }
}

#[implement(IMFMediaEngineNotify)]
struct MediaEvents {
    /// HWND is carried as an integer rather than lending any application data
    /// to a callback running on a Media Foundation worker thread.
    target: Arc<AtomicIsize>,
}

impl IMFMediaEngineNotify_Impl for MediaEvents_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_NOTIFYSTABLESTATE.0 as u32 {
            // This event owns a borrowed wait handle which must be signalled
            // during the callback; never enqueue it as a pointer in a message.
            if param1 != 0 {
                // SAFETY: MF supplies a live waitable event for this event code.
                unsafe { SetEvent(HANDLE(param1 as *mut _))? };
            }
            return Ok(());
        }

        let target = self.target.load(Ordering::Acquire);
        if target != 0 {
            // SAFETY: PostMessage only copies integer parameters. The window
            // outlives MediaPlayer; Drop disables delivery before Shutdown.
            // A failed post during application shutdown requires no retry.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(target as *mut _)),
                    MEDIA_EVENT_MESSAGE,
                    WPARAM(event as usize),
                    LPARAM(param2 as isize),
                )
            };
        }
        Ok(())
    }
}

/// A single active media pipeline. All control and rendering calls belong to
/// the UI thread. Native decode/audio workers are owned by Media Foundation.
pub struct MediaPlayer {
    engine: IMFMediaEngine,
    _device_manager: IMFDXGIDeviceManager,
    callback_target: Arc<AtomicIsize>,
    frame_error: Cell<Option<HRESULT>>,
    stream: RefCell<Option<SourceHandle>>,
    _same_thread: PhantomData<Rc<()>>,
}

impl MediaPlayer {
    /// Creates a frame server using the renderer's D3D11 device.
    ///
    /// The device must support BGRA and video and must not use the
    /// `D3D11_CREATE_DEVICE_SINGLETHREADED` flag. Keep the supplied window alive
    /// until this player has been dropped.
    pub fn new(device: &ID3D11Device, hwnd: HWND) -> Result<Self> {
        // SAFETY: Every COM out-parameter starts at None, all inputs are live
        // interfaces, and Media Foundation has been started by the owner.
        unsafe {
            let context = device.GetImmediateContext()?;
            let multithread: ID3D11Multithread = context.cast()?;
            // MF video processing shares the immediate context with D2D/D3D.
            // This setting lasts for the lifetime of the shared device.
            let _ = multithread.SetMultithreadProtected(true);

            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            manager.ResetDevice(device, token)?;

            let callback_target = Arc::new(AtomicIsize::new(hwnd.0 as isize));
            let callback: IMFMediaEngineNotify = MediaEvents {
                target: Arc::clone(&callback_target),
            }
            .into();

            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &callback)?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
            attributes.SetUINT32(
                &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            )?;

            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine =
                factory.CreateInstance(MF_MEDIA_ENGINE_REAL_TIME_MODE.0 as u32, &attributes)?;
            // Construct the owner immediately, so even failure in the following
            // setters calls Shutdown rather than only releasing the COM object.
            let player = Self {
                engine,
                _device_manager: manager,
                callback_target,
                frame_error: Cell::new(None),
                stream: RefCell::new(None),
                _same_thread: PhantomData,
            };
            player
                .engine
                .SetPreload(MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC)?;
            player.engine.SetAutoPlay(false)?;
            player.engine.SetLoop(false)?;
            Ok(player)
        }
    }

    /// Starts loading an absolute local path or HTTPS media URL asynchronously.
    /// Loading does not start playback; the application decides when to play.
    pub fn load(&self, source: &str) -> Result<()> {
        if source.trim().is_empty() || source.contains('\0') {
            return Err(Error::new(
                E_INVALIDARG,
                "The media source is empty or contains NUL.",
            ));
        }
        let source = media_source_bstr(source)?;
        self.close_stream();
        self.frame_error.set(None);
        // SAFETY: BSTR owns the UTF-16 input for the duration of SetSource;
        // SetSource copies it and starts MF's asynchronous load algorithm.
        unsafe {
            self.engine.Pause()?;
            self.engine.SetSource(&source)
        }
    }

    /// Opens a producer-backed byte stream. The source handle owns the spool
    /// until MF releases its reader, including pending asynchronous operations.
    pub fn load_stream(&self, source: SourceHandle) -> Result<()> {
        self.close_stream();
        self.frame_error.set(None);
        let result = (|| {
            let stream = source.byte_stream()?;
            let engine: IMFMediaEngineEx = self.engine.cast()?;
            // SAFETY: MF owns the byte-stream reference after SetSourceFromByteStream;
            // this owned BSTR selects the MP4 handler without an external URL fetch.
            unsafe {
                self.engine.Pause()?;
                engine.SetSourceFromByteStream(&stream, &BSTR::from("rusttok-stream.mp4"))
            }
        })();
        if let Err(error) = result {
            source.close();
            return Err(error);
        }
        *self.stream.borrow_mut() = Some(source);
        Ok(())
    }

    fn close_stream(&self) {
        let source = self.stream.borrow_mut().take();
        if let Some(source) = source {
            source.close();
        }
    }

    pub fn play(&self) -> Result<()> {
        // SAFETY: The engine remains live until this object's Drop.
        unsafe { self.engine.Play() }
    }

    pub fn pause(&self) -> Result<()> {
        // SAFETY: The engine remains live until this object's Drop.
        unsafe { self.engine.Pause() }
    }

    pub fn toggle(&self) -> Result<()> {
        if self.is_paused() || self.is_ended() {
            if self.is_ended() {
                self.seek(0.0)?;
            }
            self.play()
        } else {
            self.pause()
        }
    }

    /// Toggles mute without changing the remembered volume.
    pub fn mute(&self) -> Result<()> {
        self.set_muted(!self.is_muted())
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        // SAFETY: The engine remains live until this object's Drop.
        unsafe { self.engine.SetMuted(muted) }
    }

    pub fn set_loop(&self, repeat: bool) -> Result<()> {
        // SAFETY: The engine remains live until this object's Drop.
        unsafe { self.engine.SetLoop(repeat) }
    }

    pub fn set_volume(&self, volume: f64) -> Result<()> {
        if !volume.is_finite() {
            return Err(Error::new(E_INVALIDARG, "Volume must be finite."));
        }
        // SAFETY: Volume is normalized to the engine's documented [0, 1] range.
        unsafe { self.engine.SetVolume(volume.clamp(0.0, 1.0)) }
    }

    /// Changes the current and default playback rate. The UI reapplies its
    /// chosen rate after a newly loaded source becomes ready.
    pub fn set_playback_rate(&self, rate: f64) -> Result<()> {
        if !rate.is_finite() || !(0.5..=2.0).contains(&rate) {
            return Err(Error::new(
                E_INVALIDARG,
                "Playback rate must be finite and between 0.5 and 2.0.",
            ));
        }
        // The Windows playback smoke observed a current-rate reset during
        // asynchronous Play. Updating the default as well preserves the chosen
        // rate while the engine finishes preparing its playback pipeline.
        // SAFETY: The engine is live and the requested rate is finite and
        // positive. On failure, previously returned engine values are restored
        // best-effort, and the original rejection remains visible to the caller.
        unsafe {
            let previous_default = self.engine.GetDefaultPlaybackRate();
            let previous_current = self.engine.GetPlaybackRate();
            let result = self
                .engine
                .SetDefaultPlaybackRate(rate)
                .and_then(|()| self.engine.SetPlaybackRate(rate));
            if result.is_err() {
                let _ = self.engine.SetDefaultPlaybackRate(previous_default);
                let _ = self.engine.SetPlaybackRate(previous_current);
            }
            result
        }
    }

    pub fn playback_rate(&self) -> f64 {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.GetPlaybackRate() }
    }

    pub fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Err(Error::new(E_INVALIDARG, "Seek position must be finite."));
        }
        let duration = self.duration();
        let position = if duration > 0.0 {
            seconds.clamp(0.0, duration)
        } else {
            seconds.max(0.0)
        };
        // SAFETY: A finite nonnegative time is passed to a live engine.
        unsafe { self.engine.SetCurrentTime(position) }
    }

    pub fn duration(&self) -> f64 {
        // MF returns NaN while metadata is absent, and infinity for live streams.
        // A finite value keeps UI arithmetic safe during asynchronous loading.
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        finite_nonnegative(unsafe { self.engine.GetDuration() })
    }

    pub fn current_time(&self) -> f64 {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        finite_nonnegative(unsafe { self.engine.GetCurrentTime() })
    }

    pub fn volume(&self) -> f64 {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        finite_nonnegative(unsafe { self.engine.GetVolume() }).min(1.0)
    }

    pub fn is_paused(&self) -> bool {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.IsPaused().as_bool() }
    }

    pub fn is_muted(&self) -> bool {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.GetMuted().as_bool() }
    }

    pub fn has_video(&self) -> bool {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.HasVideo().as_bool() }
    }

    pub fn has_audio(&self) -> bool {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.HasAudio().as_bool() }
    }

    pub fn is_seeking(&self) -> bool {
        // SAFETY: The live engine owns the asynchronous seek state.
        unsafe { self.engine.IsSeeking().as_bool() }
    }

    pub fn is_ended(&self) -> bool {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.IsEnded().as_bool() }
    }

    pub fn is_ready(&self) -> bool {
        // SAFETY: The engine is live; this getter has no borrowed out-parameters.
        unsafe { self.engine.GetReadyState() >= MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16 }
    }

    pub fn video_size(&self) -> (u32, u32) {
        let (mut width, mut height) = (0, 0);
        // SAFETY: Both out-parameters point to initialized stack values.
        if unsafe {
            self.engine
                .GetNativeVideoSize(Some(&mut width), Some(&mut height))
        }
        .is_ok()
        {
            (width, height)
        } else {
            (0, 0)
        }
    }

    /// Poll at display cadence only while playing. A false return means the
    /// renderer should sleep rather than present an unchanged frame.
    pub fn has_new_frame(&self) -> bool {
        match self.poll_frame() {
            Ok(ready) => {
                self.frame_error.set(None);
                ready
            }
            Err(error) => {
                self.frame_error.set(Some(error.code()));
                false
            }
        }
    }

    pub fn poll_frame(&self) -> Result<bool> {
        let mut timestamp = 0_i64;
        // SAFETY: `engine` is a live IMFMediaEngine, and timestamp is a valid
        // writable out-parameter. The raw call is deliberate: the generated
        // wrapper maps both S_OK and S_FALSE to Ok(timestamp), losing whether a
        // new frame actually exists.
        let result = unsafe {
            (Interface::vtable(&self.engine).OnVideoStreamTick)(
                Interface::as_raw(&self.engine),
                &mut timestamp,
            )
        };
        if result == S_OK {
            Ok(true)
        } else if result == S_FALSE {
            Ok(false)
        } else {
            result.ok().map(|()| false)
        }
    }

    /// Blits/scales the current decoded frame into a D3D11 target using the
    /// shared device. Also valid while paused (e.g. after resize or UI changes).
    pub fn transfer_frame(&self, target: &ID3D11Texture2D, dest: RECT) -> Result<()> {
        if dest.right <= dest.left || dest.bottom <= dest.top {
            return Ok(());
        }
        let source = MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        let border = MFARGB {
            rgbAlpha: 255,
            rgbRed: 0,
            rgbGreen: 0,
            rgbBlue: 0,
        };
        // SAFETY: The target and engine share one live D3D11 device. MF owns
        // decoded frames and performs GPU scaling/letterboxing into dest.
        unsafe {
            self.engine
                .TransferVideoFrame(target, Some(&source), &dest, Some(&border))
        }
    }

    /// Read-only diagnostic state for an explicit smoke report. It contains no
    /// source URL, local path, cookies or other request data. Engine properties
    /// may advance between getters; this is an observation, not a transaction.
    pub fn diagnostic_state(&self) -> serde_json::Value {
        // SAFETY: The caller owns the live engine for every synchronous getter.
        // Returned error interfaces are owned and released by the projection.
        unsafe {
            let error = self.engine.GetError().ok();
            let error_code = error.as_ref().map(|error| error.GetErrorCode());
            let error_hresult = error
                .as_ref()
                .and_then(|error| error.GetExtendedErrorCode().err())
                .map(|error| format!("0x{:08X}", error.code().0 as u32));
            let finite = |value: f64| value.is_finite().then_some(value);
            serde_json::json!({
                "ready_state": self.engine.GetReadyState(),
                "network_state": self.engine.GetNetworkState(),
                "has_audio": self.engine.HasAudio().as_bool(),
                "has_video": self.engine.HasVideo().as_bool(),
                "paused": self.engine.IsPaused().as_bool(),
                "seeking": self.engine.IsSeeking().as_bool(),
                "ended": self.engine.IsEnded().as_bool(),
                "current_time_seconds": finite(self.engine.GetCurrentTime()),
                "duration_seconds": finite(self.engine.GetDuration()),
                "playback_rate": finite(self.engine.GetPlaybackRate()),
                "default_playback_rate": finite(self.engine.GetDefaultPlaybackRate()),
                "media_error_code": error_code,
                "media_error_hresult": error_hresult,
                "frame_error_hresult": self.frame_error.get().map(|error| format!("0x{:08X}", error.0 as u32))
            })
        }
    }

    /// Human-readable failure without exposing the current URL or credentials.
    pub fn error_description(&self) -> Option<String> {
        // GetError returns a null interface when no error exists, which the
        // projection reports as an error; treat that as absence of media error.
        // SAFETY: The engine is live and the projection owns any returned COM interface.
        let media_error = unsafe { self.engine.GetError() }.ok();
        if let Some(error) = media_error {
            // SAFETY: `error` owns a live IMFMediaError interface.
            let code = unsafe { error.GetErrorCode() };
            if code != 0 {
                // SAFETY: `error` owns a live IMFMediaError interface.
                let detail = unsafe { error.GetExtendedErrorCode() }.err();
                let description = match detail.as_ref().map(Error::code) {
                    Some(MF_E_CANNOT_CREATE_SINK) => {
                        "Windows could not initialize the media output; check the audio device and Windows Audio service"
                    }
                    Some(MF_E_NO_AUDIO_PLAYBACK_DEVICE) => {
                        "Windows has no available audio playback device"
                    }
                    Some(MF_E_AUDIO_SERVICE_NOT_RUNNING) => {
                        "The Windows Audio service is not running"
                    }
                    Some(MF_E_AUDIO_PLAYBACK_DEVICE_IN_USE) => {
                        "The audio playback device is in use by another application"
                    }
                    Some(MF_E_AUDIO_PLAYBACK_DEVICE_INVALIDATED) => {
                        "The audio playback device was disconnected or changed"
                    }
                    _ => match code {
                        1 => "Playback was cancelled",
                        2 => "The media could not be downloaded; the link may have expired",
                        3 => "The media decoder could not decode this source",
                        4 => {
                            "This media format is unsupported or the URL does not point to supported media"
                        }
                        5 => "Encrypted media cannot be played by this client",
                        _ => "Media playback failed",
                    },
                };
                return Some(match detail {
                    Some(detail) => format!("{description} (0x{:08X})", detail.code().0 as u32),
                    None => description.to_owned(),
                });
            }
        }
        self.frame_error
            .get()
            .map(|error| format!("Video presentation failed (0x{:08X})", error.0 as u32))
    }
}

impl Drop for MediaPlayer {
    fn drop(&mut self) {
        self.callback_target.store(0, Ordering::Release);
        let source = self.stream.get_mut().take();
        if let Some(source) = &source {
            source.close();
        }
        // SAFETY: Shutdown disconnects the engine's work queues and releases
        // decode/audio resources before the COM interface and DXGI manager drop.
        let _ = unsafe { self.engine.Shutdown() };
        if let Some(source) = source {
            source.wait_for_idle(std::time::Duration::from_secs(2));
        }
    }
}

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Media Foundation accepts native file names, but its file URL resolver does
/// not reliably decode percent-escaped Unicode paths. Decode only file URLs at
/// the API boundary; remote URLs (including their signatures) remain unchanged.
fn media_source_bstr(source: &str) -> Result<BSTR> {
    if source
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        let invalid = || Error::new(E_INVALIDARG, "The local media URL is invalid.");
        let url = url::Url::parse(source).map_err(|_| invalid())?;
        let path = url.to_file_path().map_err(|()| invalid())?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(invalid());
        }
        Ok(BSTR::from_wide(&wide))
    } else {
        Ok(BSTR::from(source))
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn local_file_url_becomes_unicode_native_path() -> Result<()> {
        let encoded = "file:///C:/RustTok%20cache%20%C5%BC%C3%B3%C5%82%C4%87/100%25%20%23video.mp4";
        assert_eq!(
            media_source_bstr(encoded)?.to_string(),
            r"C:\RustTok cache żółć\100% #video.mp4"
        );
        Ok(())
    }

    #[test]
    fn signed_https_and_native_paths_remain_unchanged() -> Result<()> {
        for source in [
            "https://cdn.example.com/video.mp4?signature=%2F%2B%25&path=%C5%BC",
            r"C:\Video 100% #\żółć.mp4",
            r"\\?\C:\Video 100% #\żółć.mp4",
        ] {
            assert_eq!(media_source_bstr(source)?.to_string(), source);
        }
        Ok(())
    }

    #[test]
    fn file_url_restores_unc_path_and_rejects_encoded_nul() -> Result<()> {
        assert_eq!(
            media_source_bstr("file://server/share/Video%20clip.mp4")?.to_string(),
            r"\\server\share\Video clip.mp4"
        );
        assert!(media_source_bstr("file:///C:/video%00.mp4").is_err());
        Ok(())
    }
}

#[cfg(test)]
mod smoke;
