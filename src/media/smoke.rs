//! Opt-in test of the real Windows pipeline, never silently skipped.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::PathBuf,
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
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{Error, Result},
};

use super::{MediaFoundationGuard, MediaPlayer};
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
