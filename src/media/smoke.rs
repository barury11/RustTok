//! Opt-in test of the real Windows pipeline, never silently skipped.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
            },
            Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        },
        Media::MediaFoundation::MFCreateAudioRenderer,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{Error, Result},
};

use super::{
    MediaFoundationGuard, MediaPlayer,
    byte_stream::{ProgressiveWriter, SourceHandle, StartupKind},
};
use crate::{
    cache::{DiskCache, MAX_MEDIA_BYTES},
    tiktok::{ImportError, MediaSource},
};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("test system clock")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("RustTok cache żółć {} {nonce}", std::process::id()));
        fs::create_dir(&path).expect("create isolated native cache fixture directory");
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        // Declared before player/engine guards, so all decoder file handles are
        // released before this isolated test directory is removed.
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TestCom;

impl TestCom {
    fn new() -> Result<Self> {
        // SAFETY: Rust's test worker is owned by this test; initialization is
        // balanced by the same thread's TestCom drop, including panic unwinding.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for TestCom {
    fn drop(&mut self) {
        // SAFETY: This balances the successful initialization on this thread.
        unsafe { CoUninitialize() };
    }
}

fn test_device() -> Result<ID3D11Device> {
    let mut device = None;
    let levels = [D3D_FEATURE_LEVEL_11_0];
    // SAFETY: All input values are valid D3D11 creation parameters and the
    // output slot owns the returned COM interface.
    unsafe {
        let hardware = D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        );
        if hardware.is_err() {
            device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
    }
    device.ok_or_else(|| Error::from_hresult(E_FAIL))
}

fn wait_for(player: &MediaPlayer, stage: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if condition() {
            return;
        }
        assert!(
            player.error_description().is_none(),
            "{stage}: {:?}",
            player.error_description()
        );
        assert!(Instant::now() < deadline, "Timed out waiting for {stage}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn default_playback_rate(player: &MediaPlayer) -> f64 {
    // SAFETY: The caller owns the live engine throughout this synchronous getter.
    unsafe { player.engine.GetDefaultPlaybackRate() }
}

/// Measure native presentation time against a monotonic wall clock after the
/// decoder is already advancing. A getter alone could accept a rate without
/// applying it. Video callers also transfer frames during this observation.
fn playback_rate_probe(
    player: &MediaPlayer,
    mut tick: impl FnMut() -> Result<()>,
) -> Result<serde_json::Value> {
    player.pause()?;
    player.set_playback_rate(1.5)?;
    let default_before_play = default_playback_rate(player);
    if [player.playback_rate(), default_before_play]
        .iter()
        .any(|rate| !rate.is_finite() || (rate - 1.5).abs() > 0.001)
    {
        return Err(smoke_failure(
            "The native engine did not retain current and default playback rate 1.5",
        ));
    }
    let initial = player.current_time();
    player.play()?;
    let startup_deadline = Instant::now() + Duration::from_secs(10);
    while player.current_time() - initial < 0.15 {
        if let Some(error) = player.error_description() {
            return Err(smoke_failure(error));
        }
        if player.is_ended() || Instant::now() >= startup_deadline {
            return Err(smoke_failure("Playback-rate probe did not start advancing"));
        }
        tick()?;
        thread::sleep(Duration::from_millis(10));
    }
    let media_start = player.current_time();
    let wall_start = Instant::now();
    while wall_start.elapsed() < Duration::from_millis(750) {
        if let Some(error) = player.error_description() {
            return Err(smoke_failure(error));
        }
        if player.is_ended() {
            return Err(smoke_failure(
                "Playback-rate probe reached EOF before measurement completed",
            ));
        }
        tick()?;
        thread::sleep(Duration::from_millis(10));
    }
    let media_seconds = player.current_time() - media_start;
    let wall_seconds = wall_start.elapsed().as_secs_f64();
    let observed_rate = media_seconds / wall_seconds;
    let current_rate = player.playback_rate();
    let current_default_rate = default_playback_rate(player);
    player.pause()?;
    player.set_playback_rate(1.0)?;
    let restored_rate = player.playback_rate();
    let restored_default_rate = default_playback_rate(player);
    if !(1.2..=1.8).contains(&observed_rate)
        || [current_rate, current_default_rate]
            .iter()
            .any(|rate| !rate.is_finite() || (rate - 1.5).abs() > 0.001)
        || [restored_rate, restored_default_rate]
            .iter()
            .any(|rate| !rate.is_finite() || (rate - 1.0).abs() > 0.001)
    {
        return Err(smoke_failure(format!(
            "Playback rate verification failed: requested 1.5, observed {observed_rate:.3}, getter {current_rate:.3}, default {current_default_rate:.3}, restored {restored_rate:.3}, restored default {restored_default_rate:.3}"
        )));
    }
    Ok(serde_json::json!({
        "requested_rate": 1.5,
        "observed_rate": observed_rate,
        "media_seconds": media_seconds,
        "wall_seconds": wall_seconds,
        "getter_verified": true,
        "default_rate_before_play": default_before_play,
        "default_rate": current_default_rate,
        "default_getter_verified": true,
        "clock_verified": true,
        "restored_rate": restored_rate,
        "restored_default_rate": restored_default_rate
    }))
}

/// Run explicitly on a Windows desktop with a local, seekable H.264/AAC MP4:
///
/// `$env:RUSTTOK_TEST_VIDEO='C:\test\sample.mp4'`
/// `cargo test native_media_smoke -- --ignored --test-threads=1`
///
/// A missing fixture or unavailable Media Foundation is a failure when invoked;
/// the test never converts a failed native validation into a passing skip.
#[test]
#[ignore = "requires Windows Media Foundation and RUSTTOK_TEST_VIDEO pointing to a local MP4"]
fn native_media_smoke() -> Result<()> {
    let file = std::env::var_os("RUSTTOK_TEST_VIDEO")
        .expect("Set RUSTTOK_TEST_VIDEO to an existing seekable H.264 MP4");
    let file = fs::canonicalize(file).expect("RUSTTOK_TEST_VIDEO must exist");
    let source = MediaSource::Local(file.clone()).as_player_source();

    // Exercise the same transaction and source conversion used by prefetch.
    // The URL is only an identity for the local transport; no request is made.
    // Spaces and Unicode in the canonical cache path catch file-URL regressions.
    let cache_directory = TestDirectory::new();
    let mut cache = DiskCache::new(cache_directory.0.clone(), MAX_MEDIA_BYTES)
        .expect("create bounded test cache");
    let cache_url = "https://example.com/rusttok-native-smoke";
    let cached_path = cache
        .store_with(cache_url, &[], |destination, limit| {
            let input = File::open(&file)?;
            if input.metadata()?.len() > limit {
                return Err(ImportError::TooLarge);
            }
            Ok(io::copy(&mut input.take(limit), destination)?)
        })
        .expect("publish MP4 through the real disk cache");
    assert_eq!(
        cached_path
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("mp4"),
        "Native cached playback needs the container-derived extension"
    );
    assert_eq!(cache.lookup(cache_url), Some(cached_path.clone()));
    let cached_source = MediaSource::Local(cached_path.clone()).as_player_source();
    assert!(cached_source.starts_with("file:"));
    assert!(cached_source.contains("%20"));
    assert!(cached_source.contains("%C5%BC"));

    let _com = TestCom::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let device = test_device()?;
    let player = MediaPlayer::new(&device, HWND::default())?;
    player.set_muted(true)?;
    player.set_volume(0.33)?;
    assert!(player.is_muted());
    assert!((player.volume() - 0.33).abs() < 0.001);
    assert!(player.set_volume(f64::NAN).is_err());
    assert!(player.seek(f64::INFINITY).is_err());
    assert!((player.playback_rate() - 1.0).abs() < 0.001);
    assert!((default_playback_rate(&player) - 1.0).abs() < 0.001);
    for invalid in [f64::NAN, f64::INFINITY, 0.0, 0.49, 2.01] {
        assert!(player.set_playback_rate(invalid).is_err());
        assert!((player.playback_rate() - 1.0).abs() < 0.001);
        assert!((default_playback_rate(&player) - 1.0).abs() < 0.001);
    }

    player.load(&source)?;
    wait_for(&player, "metadata and first video data", || {
        player.is_ready() && player.has_video()
    });
    let duration = player.duration();
    assert!(duration > 0.0);
    let (width, height) = player.video_size();
    assert!(width > 0 && height > 0);

    let desc = D3D11_TEXTURE2D_DESC {
        Width: 640,
        Height: 360,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: The descriptor requests a valid non-MSAA GPU render target and
    // the output slot owns the returned texture.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let texture = texture.ok_or_else(|| Error::from_hresult(E_FAIL))?;
    let rect = RECT {
        left: 0,
        top: 0,
        right: 640,
        bottom: 360,
    };

    player.play()?;
    wait_for(&player, "first presented frame", || player.has_new_frame());
    player.transfer_frame(&texture, rect)?;
    player.pause()?;
    assert!(player.is_paused());
    player.transfer_frame(&texture, rect)?;

    let rate = playback_rate_probe(&player, || {
        if player.has_new_frame() {
            player.transfer_frame(&texture, rect)?;
        }
        Ok(())
    })?;
    println!("native_video_playback_rate={rate}");

    let target = player.duration() * 0.4;
    player.seek(target)?;
    wait_for(&player, "seek", || {
        (player.current_time() - target).abs() < 0.5
    });
    player.transfer_frame(&texture, rect)?;
    assert!(player.error_description().is_none());

    // Release the original pipeline before opening the cached copy. A fresh
    // engine cannot satisfy readiness/frame assertions with the previous source.
    drop(player);
    assert!(
        cached_path.is_file(),
        "The published cache entry must still exist before playback"
    );
    let cached_player = MediaPlayer::new(&device, HWND::default())?;
    cached_player.set_muted(true)?;
    cached_player.load(&cached_source)?;
    wait_for(&cached_player, "cached MP4 metadata and video data", || {
        cached_player.is_ready() && cached_player.has_video()
    });
    assert!((cached_player.duration() - duration).abs() < 0.01);
    assert_eq!(cached_player.video_size(), (width, height));
    cached_player.play()?;
    wait_for(&cached_player, "cached MP4 first frame", || {
        cached_player.has_new_frame()
    });
    cached_player.transfer_frame(&texture, rect)?;
    cached_player.pause()?;
    assert!(cached_player.is_paused());
    assert!(cached_player.error_description().is_none());
    Ok(())
}

/// A real local file through the same growing spool used by WinHTTP. A bounded
/// prefix is held until the first decoded GPU frame: a complete download cannot
/// accidentally satisfy the progressive-playback assertion on a fast CI host.
struct SlowProducer {
    source: SourceHandle,
    gate: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<thread::JoinHandle<io::Result<()>>>,
}

impl SlowProducer {
    fn start(
        input: PathBuf,
        source: SourceHandle,
        mut writer: ProgressiveWriter,
    ) -> io::Result<Self> {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_gate = Arc::clone(&gate);
        let worker_source = source.clone();
        let thread = thread::Builder::new()
            .name("rusttok-slow-fixture".into())
            .spawn(move || {
                let mut file = File::open(input)?;
                let mut copied = 0u64;
                let mut buffer = [0u8; 64 * 1024];
                loop {
                    if worker_source.snapshot().closed {
                        return Ok(());
                    }
                    if copied >= 2 * 1024 * 1024 {
                        let mut released = worker_gate
                            .0
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        while !*released && !worker_source.snapshot().closed {
                            released = worker_gate
                                .1
                                .wait_timeout(released, Duration::from_millis(100))
                                .unwrap_or_else(|error| error.into_inner())
                                .0;
                        }
                    }
                    // Keep a real unread suffix until cancellation, even on a CI
                    // machine whose software decoder needs longer for three frames.
                    // The first-frame gate above is independent of this later gate.
                    if copied >= worker_source.snapshot().total_bytes - 64 * 1024 {
                        let mut released = worker_gate
                            .0
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        while !worker_source.snapshot().closed {
                            released = worker_gate
                                .1
                                .wait_timeout(released, Duration::from_millis(100))
                                .unwrap_or_else(|error| error.into_inner())
                                .0;
                        }
                    }
                    if worker_source.snapshot().closed {
                        return Ok(());
                    }
                    let count = file.read(&mut buffer)?;
                    if count == 0 {
                        return writer.finish();
                    }
                    if let Err(error) = writer.write_all(&buffer[..count]) {
                        if worker_source.snapshot().closed {
                            return Ok(());
                        }
                        return Err(error);
                    }
                    copied += count as u64;
                    thread::sleep(Duration::from_millis(40));
                }
            })?;
        Ok(Self {
            source,
            gate,
            thread: Some(thread),
        })
    }
    fn release(&self) {
        *self
            .gate
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = true;
        self.gate.1.notify_all();
    }
    fn stop(&mut self) -> io::Result<()> {
        self.source.close();
        self.release();
        self.thread.take().map_or(Ok(()), |thread| {
            thread
                .join()
                .map_err(|_| io::Error::other("Fixture producer panicked"))?
        })
    }
}
impl Drop for SlowProducer {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn smoke_failure(message: impl AsRef<str>) -> Error {
    Error::new(E_FAIL, message.as_ref())
}

fn progressive_wait(
    player: &MediaPlayer,
    source: &SourceHandle,
    stage: &str,
    mut condition: impl FnMut() -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if condition() {
            return Ok(());
        }
        if let Some(error) = player.error_description() {
            return Err(smoke_failure(format!("{stage}: {error}")));
        }
        if source.snapshot().failed {
            return Err(smoke_failure(format!(
                "{stage}: progressive producer failed"
            )));
        }
        if Instant::now() >= deadline {
            let progress = source.snapshot();
            return Err(smoke_failure(format!(
                "{stage}: timeout; received {}/{}, state {:?}, pending reads {}",
                progress.downloaded_bytes,
                progress.total_bytes,
                progress.startup,
                progress.pending_reads
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn progressive_smoke_run(report: &mut serde_json::Value) -> Result<()> {
    report["stage"] = "fixture".into();
    let file = std::env::var_os("RUSTTOK_PROGRESSIVE_TEST_VIDEO").ok_or_else(|| {
        smoke_failure("Set RUSTTOK_PROGRESSIVE_TEST_VIDEO to a real faststart H.264/AAC MP4")
    })?;
    let file = fs::canonicalize(file).map_err(|error| smoke_failure(error.to_string()))?;
    let total = fs::metadata(&file)
        .map_err(|error| smoke_failure(error.to_string()))?
        .len();
    report["bytes_total"] = total.into();
    if total < 4 * 1024 * 1024 {
        return Err(smoke_failure(
            "Progressive fixture must contain at least 4 MiB of real media",
        ));
    }
    let directory = TestDirectory::new();
    let _com = TestCom::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let device = test_device()?;
    let cancel = Arc::new(AtomicBool::new(false));
    let path = directory.0.join("progressive.mp4.part");
    let (source, writer) = SourceHandle::create(&path, total, Arc::clone(&cancel))
        .map_err(|error| smoke_failure(error.to_string()))?;
    let started_at = Instant::now();
    let mut producer = SlowProducer::start(file, source.clone(), writer)
        .map_err(|error| smoke_failure(error.to_string()))?;
    let player = MediaPlayer::new(&device, HWND::default())?;
    player.set_muted(true)?;
    report["stage"] = "faststart header".into();
    progressive_wait(&player, &source, "faststart header", || {
        source.snapshot().startup != StartupKind::Pending
    })?;
    if source.snapshot().startup != StartupKind::FastStart {
        return Err(smoke_failure(
            "Fixture does not have a complete moov atom before media data",
        ));
    }
    report["stage"] = "load progressive source".into();
    player.load_stream(source.clone())?;
    progressive_wait(
        &player,
        &source,
        "progressive metadata and first video data",
        || player.is_ready() && player.has_video(),
    )?;
    report["decoder_duration_seconds"] = player.duration().into();
    let (width, height) = player.video_size();
    report["decoder_width"] = width.into();
    report["decoder_height"] = height.into();
    if width == 0 || height == 0 || player.duration() < 10.0 {
        return Err(smoke_failure(
            "The progressive fixture did not produce real video metadata",
        ));
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 360,
        Height: 640,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: The descriptor and output slot describe a valid BGRA render target.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let texture = texture.ok_or_else(|| Error::from_hresult(E_FAIL))?;
    let rect = RECT {
        left: 0,
        top: 0,
        right: 360,
        bottom: 640,
    };
    report["stage"] = "first decoded frame".into();
    player.play()?;
    progressive_wait(&player, &source, "first decoded progressive frame", || {
        player.has_new_frame()
    })?;
    player.transfer_frame(&texture, rect)?;
    let first = source.snapshot();
    report["bytes_at_first_frame"] = first.downloaded_bytes.into();
    report["elapsed_first_frame_ms"] = (started_at.elapsed().as_millis() as u64).into();
    report["start_before_eof"] =
        (!first.complete && first.downloaded_bytes < first.total_bytes).into();
    if first.complete || first.downloaded_bytes >= first.total_bytes {
        return Err(smoke_failure(
            "First frame arrived only after the complete download",
        ));
    }
    producer.release();
    let mut frames = 1u64;
    let playback_deadline = Instant::now() + Duration::from_secs(12);
    report["stage"] = "advancing decoder".into();
    while player.current_time() < 0.75 || frames < 3 {
        if let Some(error) = player.error_description() {
            return Err(smoke_failure(error));
        }
        if Instant::now() >= playback_deadline {
            return Err(smoke_failure(
                "Decoder did not advance after its first progressive frame",
            ));
        }
        if player.has_new_frame() {
            player.transfer_frame(&texture, rect)?;
            frames += 1;
        }
        thread::sleep(Duration::from_millis(10));
    }
    report["frames"] = frames.into();
    report["decoder_play_seconds"] = player.current_time().into();
    report["stage"] = "seek inside received prefix".into();
    player.pause()?;
    player.seek(0.25)?;
    player.play()?;
    progressive_wait(
        &player,
        &source,
        "decoded frame after progressive seek",
        || player.has_new_frame(),
    )?;
    player.transfer_frame(&texture, rect)?;
    report["seek_passed"] = true.into();
    player.pause()?;
    report["stage"] = "cancel active transfer".into();
    if source.snapshot().complete {
        return Err(smoke_failure(
            "Slow source completed before cancellation could be tested",
        ));
    }
    producer
        .stop()
        .map_err(|error| smoke_failure(error.to_string()))?;
    if !source.wait_for_idle(Duration::from_secs(5)) || !cancel.load(Ordering::Acquire) {
        return Err(smoke_failure(
            "Cancellation did not release pending stream reads",
        ));
    }
    report["bytes_at_cancel"] = source.snapshot().downloaded_bytes.into();
    report["cancel_passed"] = true.into();
    drop(player);
    drop(producer);
    drop(source);
    let release_deadline = Instant::now() + Duration::from_secs(3);
    while path.exists() && Instant::now() < release_deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if path.exists() {
        return Err(smoke_failure(
            "Progressive spool remained after its last owner was released",
        ));
    }
    report["temporary_file_removed"] = true.into();
    report["stage"] = "complete".into();
    Ok(())
}

/// Proves real Media Foundation decode/presentation before a slow producer has
/// delivered EOF. CI supplies a normal 45-second faststart H.264/AAC MP4.
#[test]
#[ignore = "requires Windows MF and RUSTTOK_PROGRESSIVE_TEST_VIDEO, at least 4 MiB"]
fn native_progressive_media_smoke() -> Result<()> {
    let mut report = serde_json::json!({
        "passed": false, "stage": "starting", "bytes_total": 0,
        "bytes_at_first_frame": null, "elapsed_first_frame_ms": null,
        "frames": 0, "decoder_play_seconds": 0.0, "start_before_eof": false,
        "seek_passed": false, "cancel_passed": false,
        "temporary_file_removed": false, "error": null,
        "producer_chunk_bytes": 65536, "producer_delay_ms": 40,
        "held_prefix_bytes": 2097152
    });
    let result = progressive_smoke_run(&mut report);
    report["passed"] = result.is_ok().into();
    if let Err(error) = &result {
        report["error"] = error.to_string().into();
    }
    if let Some(path) = std::env::var_os("RUSTTOK_PROGRESSIVE_TEST_REPORT") {
        let path = PathBuf::from(path);
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|error| smoke_failure(error.to_string()))?;
        }
        fs::write(
            path,
            serde_json::to_vec_pretty(&report).expect("JSON report"),
        )
        .map_err(|error| smoke_failure(error.to_string()))?;
    }
    println!("{}", serde_json::to_string(&report).expect("JSON report"));
    result
}

fn audio_wait(
    player: &MediaPlayer,
    stage: &str,
    mut condition: impl FnMut() -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if condition() {
            return Ok(());
        }
        if let Some(error) = player.error_description() {
            return Err(smoke_failure(format!("{stage}: {error}")));
        }
        if Instant::now() >= deadline {
            return Err(smoke_failure(format!(
                "{stage}: audio clock/decoder timed out"
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn photo_audio_smoke_run(report: &mut serde_json::Value) -> Result<()> {
    report["stage"] = "fixture".into();
    let input = std::env::var_os("RUSTTOK_AUDIO_TEST_FILE")
        .ok_or_else(|| smoke_failure("Set RUSTTOK_AUDIO_TEST_FILE to an audio-only MP3 fixture"))?;
    let input = fs::canonicalize(input).map_err(|error| smoke_failure(error.to_string()))?;
    let directory = TestDirectory::new();
    let limit = 16 * 1024 * 1024;
    let mut cache = DiskCache::new(directory.0.clone(), 2 * limit)
        .map_err(|error| smoke_failure(error.to_string()))?;
    let identity = "https://example.com/rusttok-audio-smoke.mp3";
    let path = cache
        .store_bounded_with(identity, &[], limit, |file, allowed| {
            let input = File::open(&input)?;
            if input.metadata()?.len() > allowed {
                return Err(ImportError::TooLarge);
            }
            Ok(io::copy(&mut input.take(allowed), file)?)
        })
        .map_err(|error| smoke_failure(error.to_string()))?;
    if cache.lookup(identity).as_ref() != Some(&path) {
        return Err(smoke_failure(
            "Audio fixture was not published through the bounded cache",
        ));
    }
    report["cache_verified"] = true.into();
    report["cached_extension"] = path.extension().and_then(|value| value.to_str()).into();
    report["cached_bytes"] = fs::metadata(&path)
        .map_err(|error| smoke_failure(error.to_string()))?
        .len()
        .into();
    let _com = TestCom::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    report["stage"] = "audio renderer preflight".into();
    // This diagnostic uses the same default Windows output role as the media
    // engine. It does not replace the playback/clock gates below and releases
    // any output sink before constructing the player.
    // SAFETY: COM and MF are initialized; null attributes select documented
    // default endpoint settings. Every returned sink is shut down and released.
    match unsafe { MFCreateAudioRenderer(None) } {
        Ok(sink) => {
            report["audio_renderer_created"] = true.into();
            report["audio_renderer_hresult"] = "0x00000000".into();
            // SAFETY: The test owns this live sink and has never started it.
            report["audio_renderer_shutdown_hresult"] = match unsafe { sink.Shutdown() } {
                Ok(()) => "0x00000000".into(),
                Err(error) => format!("0x{:08X}", error.code().0 as u32).into(),
            };
        }
        Err(error) => {
            report["audio_renderer_hresult"] = format!("0x{:08X}", error.code().0 as u32).into();
        }
    }
    let device = test_device()?;
    let player = MediaPlayer::new(&device, HWND::default())?;
    player.set_muted(true)?;
    player.set_volume(0.37)?;
    player.set_loop(false)?;
    report["stage"] = "load audio-only source".into();
    let loaded = player
        .load(&MediaSource::Local(path).as_player_source())
        .and_then(|()| {
            audio_wait(&player, "audio metadata", || {
                player.is_ready() && player.has_audio()
            })
        });
    // Record the real engine state even when loading failed. Otherwise default
    // false fields could be mistaken for native track observations.
    report["engine_state_observed"] = true.into();
    report["has_audio"] = player.has_audio().into();
    report["has_video"] = player.has_video().into();
    report["duration_seconds"] = player.duration().into();
    // SAFETY: The creating thread owns this live Media Engine. The projection
    // owns any returned error object; no source URL or COM pointer is recorded.
    unsafe {
        report["ready_state"] = player.engine.GetReadyState().into();
        report["network_state"] = player.engine.GetNetworkState().into();
        if let Ok(error) = player.engine.GetError() {
            report["media_error_code"] = error.GetErrorCode().into();
            if let Err(error) = error.GetExtendedErrorCode() {
                report["media_error_hresult"] = format!("0x{:08X}", error.code().0 as u32).into();
            }
        }
    }
    report["muted"] = player.is_muted().into();
    report["volume_verified"] = ((player.volume() - 0.37).abs() < 0.001).into();
    loaded?;
    if !player.has_audio() || player.has_video() || player.duration() < 3.0 {
        return Err(smoke_failure(
            "Fixture must expose an audio-only track of at least three seconds",
        ));
    }
    if !player.is_muted() || (player.volume() - 0.37).abs() >= 0.001 {
        return Err(smoke_failure(
            "Audio mute or volume control did not retain its value",
        ));
    }
    // No OnVideoStreamTick or TransferVideoFrame is used by this audio test.
    report["stage"] = "audio clock advances".into();
    player.play()?;
    audio_wait(&player, "audio playback clock", || {
        player.current_time() >= 0.6
    })?;
    report["playback_seconds"] = player.current_time().into();
    report["audio_clock_verified"] = true.into();

    report["stage"] = "pause audio".into();
    player.pause()?;
    let paused_at = player.current_time();
    thread::sleep(Duration::from_millis(250));
    let pause_drift = (player.current_time() - paused_at).abs();
    report["pause_drift_seconds"] = pause_drift.into();
    if !player.is_paused() || pause_drift > 0.1 {
        return Err(smoke_failure("Paused audio clock kept advancing"));
    }
    report["pause_passed"] = true.into();

    report["stage"] = "audio playback rate".into();
    report["playback_rate_probe"] = playback_rate_probe(&player, || Ok(()))?;

    report["stage"] = "seek audio".into();
    let target = player.duration() * 0.5;
    report["seek_target_seconds"] = target.into();
    player.seek(target)?;
    audio_wait(&player, "audio seek completion", || {
        // SAFETY: This read-only native getter is called on the creating COM
        // thread. Waiting for IsSeeking=false verifies completion, not merely
        // that SetCurrentTime accepted a new requested position.
        let complete = unsafe { !player.engine.IsSeeking().as_bool() };
        complete && (player.current_time() - target).abs() <= 0.15
    })?;
    report["seek_time_seconds"] = player.current_time().into();
    report["seek_passed"] = true.into();
    report["stage"] = "resume audio".into();
    let resumed_at = player.current_time();
    player.play()?;
    audio_wait(&player, "audio resume clock", || {
        player.current_time() - resumed_at >= 0.35
    })?;
    report["resume_progress_seconds"] = (player.current_time() - resumed_at).into();
    report["resume_passed"] = true.into();

    report["stage"] = "stop audio and release engine".into();
    player.pause()?;
    let stopped_at = player.current_time();
    thread::sleep(Duration::from_millis(250));
    let stop_drift = (player.current_time() - stopped_at).abs();
    report["stop_drift_seconds"] = stop_drift.into();
    if !player.is_paused() || stop_drift > 0.1 {
        return Err(smoke_failure("Stopped audio clock kept advancing"));
    }
    if let Some(error) = player.error_description() {
        return Err(smoke_failure(error));
    }
    report["stop_passed"] = true.into();
    drop(player);
    report["engine_dropped"] = true.into();
    report["stage"] = "complete".into();
    Ok(())
}

/// Real audio-only Media Foundation playback, deliberately muted. It proves
/// decoding/clock/control behavior, not sound emitted by a physical speaker.
#[test]
#[ignore = "requires Windows MF and RUSTTOK_AUDIO_TEST_FILE pointing to an audio-only MP3"]
fn native_photo_audio_smoke() -> Result<()> {
    let mut report = serde_json::json!({
        "passed": false, "stage": "starting", "source": "local_audio_fixture",
        "browser_used": false, "has_audio": false, "has_video": false,
        "duration_seconds": 0.0, "cache_verified": false,
        "cached_extension": null, "cached_bytes": null,
        "audio_renderer_created": false, "audio_renderer_hresult": null,
        "audio_renderer_shutdown_hresult": null, "engine_state_observed": false,
        "ready_state": null, "network_state": null,
        "media_error_code": null, "media_error_hresult": null,
        "playback_seconds": 0.0, "audio_clock_verified": false,
        "pause_drift_seconds": null, "pause_passed": false,
        "seek_target_seconds": null, "seek_time_seconds": null, "seek_passed": false,
        "resume_progress_seconds": 0.0, "resume_passed": false,
        "playback_rate_probe": null,
        "stop_drift_seconds": null, "stop_passed": false, "engine_dropped": false,
        "muted": false, "volume_verified": false, "audio_output_verified": false,
        "error": null
    });
    let result = photo_audio_smoke_run(&mut report);
    report["passed"] = result.is_ok().into();
    if let Err(error) = &result {
        report["error"] = error.to_string().into();
    }
    if let Some(path) = std::env::var_os("RUSTTOK_AUDIO_TEST_REPORT") {
        let path = PathBuf::from(path);
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|error| smoke_failure(error.to_string()))?;
        }
        fs::write(
            path,
            serde_json::to_vec_pretty(&report).expect("JSON audio report"),
        )
        .map_err(|error| smoke_failure(error.to_string()))?;
    }
    println!(
        "{}",
        serde_json::to_string(&report).expect("JSON audio report")
    );
    result
}
