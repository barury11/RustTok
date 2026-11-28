//! Direct3D 11 swap chain with custom Direct2D / DirectWrite UI.
//!
//! Media Foundation transfers first because it may clear outside its video
//! destination. One subsequent Direct2D batch restores the surrounding UI and
//! draws overlays without clearing the video. No decoded pixels pass through
//! CPU memory during ordinary playback.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    CloseHandle, DXGI_STATUS_OCCLUDED, E_FAIL, HANDLE, HMODULE, HWND, RECT,
};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{Error, Interface, Result, w};
use windows_numerics::Vector2;

use crate::{
    online::{OnlinePage, OnlineStatus},
    ui::{Layout, Rect, UiAction, UiSnapshot, format_time},
};

const BACKGROUND: u32 = 0x101114;
const SIDEBAR: u32 = 0x15161a;
const PANEL: u32 = 0x1c1e23;
const PANEL_HOVER: u32 = 0x272a31;
const LINE: u32 = 0x2a2d34;
const TEXT: u32 = 0xf4f5f7;
const SECONDARY: u32 = 0xa2a7b2;
const MUTED: u32 = 0x737985;
const CYAN: u32 = 0x56e4dc;
const CORAL: u32 = 0xff5775;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Font {
    Tiny,
    Small,
    Body,
    Medium,
    Heading,
    Display,
    Brand,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct TextKey {
    text: String,
    width: u32,
    height: u32,
    font: Font,
    centered: bool,
    wrap: bool,
}

#[derive(Clone, Copy)]
enum Icon {
    Library,
    Bookmark,
    Add,
    Link,
    Up,
    Down,
    Play,
    Pause,
    Volume,
    Muted,
    Help,
    Globe,
    Back,
    Forward,
    Reload,
    Search,
    People,
    Live,
    Message,
    Upload,
    Profile,
}

fn online_icon(page: OnlinePage) -> Icon {
    match page {
        OnlinePage::ForYou => Icon::Play,
        OnlinePage::Following => Icon::People,
        OnlinePage::Explore => Icon::Globe,
        OnlinePage::Live => Icon::Live,
        OnlinePage::Messages => Icon::Message,
        OnlinePage::Studio => Icon::Upload,
        OnlinePage::Login => Icon::Profile,
    }
}

fn is_online_search(view: &crate::online::OnlineView) -> bool {
    url::Url::parse(&view.url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("www.tiktok.com")
            && url.path() == "/search"
    })
}

/// Keep the actual origin separate from page-controlled path text. Very long
/// origins retain their suffix, so an attacker-controlled subdomain cannot hide
/// the destination domain behind the native address field's trailing ellipsis.
fn address_lines(address: &str) -> (String, String) {
    let Ok(url) = url::Url::parse(address) else {
        return (address.to_owned(), String::new());
    };
    if url.scheme() != "https" || url.host_str().is_none() {
        return (address.to_owned(), String::new());
    }
    let origin = url.origin().ascii_serialization();
    let displayed_origin = if origin.len() > 48 {
        // URL's ASCII origin contains an IDNA-encoded host, so these byte
        // boundaries also preserve UTF-8. Never let a path influence this line.
        format!("{}…{}", &origin[..16], &origin[origin.len() - 30..])
    } else {
        origin
    };
    let mut path = url.path().to_owned();
    if url.query().is_some() {
        path.push_str("?…");
    }
    if url.fragment().is_some() {
        path.push_str("#…");
    }
    (displayed_origin, path)
}

struct FrameLatencyHandle(HANDLE);

impl Drop for FrameLatencyHandle {
    fn drop(&mut self) {
        // SAFETY: GetFrameLatencyWaitableObject transfers an owned handle; this
        // wrapper closes it exactly once, including constructor error paths.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct ReadbackMap<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
}

impl Drop for ReadbackMap<'_> {
    fn drop(&mut self) {
        // SAFETY: This guard is constructed only after a successful Map, and
        // both referenced interfaces outlive the guard. It unmaps exactly once.
        unsafe {
            self.context.Unmap(self.texture, 0);
        }
    }
}

/// Owns GPU resources. Use only from the window's render thread.
pub struct Renderer {
    device: ID3D11Device,
    immediate: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    d2d: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    text_factory: IDWriteFactory,
    formats: HashMap<Font, IDWriteTextFormat>,
    text_cache: HashMap<TextKey, IDWriteTextLayout>,
    target: Option<ID2D1Bitmap1>,
    back_buffer: Option<ID3D11Texture2D>,
    latency: Option<FrameLatencyHandle>,
    swap_flags: DXGI_SWAP_CHAIN_FLAG,
    width: u32,
    height: u32,
    dpi: f32,
    software: bool,
    occluded: bool,
    pending_capture: Option<PathBuf>,
}

impl Renderer {
    pub fn new(hwnd: HWND) -> Result<Self> {
        // SAFETY: All output pointers reference initialized local storage;
        // returned COM interfaces are retained for the renderer's lifetime.
        unsafe {
            let mut device = None;
            let mut immediate = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let hardware = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut immediate),
            );
            let software = hardware.is_err();
            if software {
                // WARP keeps the UI usable on headless CI / remote desktops.
                // Media Foundation decides whether a software decoder is needed.
                device = None;
                immediate = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut immediate),
                )?;
            }
            let device = device.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let immediate = immediate.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            // MF may use the same immediate context from its worker threads.
            let multithread: ID3D11Multithread = immediate.cast()?;
            let _ = multithread.SetMultithreadProtected(true);

            let dxgi: IDXGIDevice = device.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client)?;
            let width = (client.right - client.left).max(1) as u32;
            let height = (client.bottom - client.top).max(1) as u32;
            let mut swap_flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
            let mut desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: swap_flags.0 as u32,
                ..Default::default()
            };
            let swap_chain = match factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)
            {
                Ok(chain) => chain,
                Err(_) => {
                    // The fallback retains flip presentation on systems that do
                    // not expose waitable swap chains (e.g. older remote drivers).
                    swap_flags = DXGI_SWAP_CHAIN_FLAG(0);
                    desc.Flags = 0;
                    factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?
                }
            };
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            let latency = if swap_flags.0 != 0 {
                let chain2: IDXGISwapChain2 = swap_chain.cast()?;
                chain2.SetMaximumFrameLatency(1)?;
                let handle = chain2.GetFrameLatencyWaitableObject();
                (!handle.is_invalid()).then_some(FrameLatencyHandle(handle))
            } else {
                None
            };

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi)?;
            let d2d = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            let brush = d2d.CreateSolidColorBrush(&color(TEXT, 1.0), None)?;
            let text_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut formats = HashMap::new();
            for (font, size, weight) in [
                (Font::Tiny, 10.0, DWRITE_FONT_WEIGHT_MEDIUM),
                (Font::Small, 11.5, DWRITE_FONT_WEIGHT_NORMAL),
                (Font::Body, 13.0, DWRITE_FONT_WEIGHT_NORMAL),
                (Font::Medium, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                (Font::Heading, 22.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                (Font::Display, 28.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                (Font::Brand, 23.0, DWRITE_FONT_WEIGHT_BOLD),
            ] {
                let format = text_factory.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("pl-PL"),
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                formats.insert(font, format);
            }
            let mut renderer = Self {
                device,
                immediate,
                swap_chain,
                d2d,
                brush,
                text_factory,
                formats,
                text_cache: HashMap::new(),
                target: None,
                back_buffer: None,
                latency,
                swap_flags,
                width,
                height,
                dpi: 96.0,
                software,
                occluded: false,
                pending_capture: None,
            };
            renderer.create_target()?;
            Ok(renderer)
        }
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }
    pub fn frame_latency_handle(&self) -> Option<HANDLE> {
        self.latency.as_ref().map(|handle| handle.0)
    }
    pub fn is_software(&self) -> bool {
        self.software
    }
    pub fn is_occluded(&self) -> bool {
        self.occluded
    }

    /// Capture the next completed frame as a 32-bit BMP, before the buffers flip.
    /// CPU readback happens only for this explicitly requested diagnostic action.
    pub fn request_capture(&mut self, path: PathBuf) {
        self.pending_capture = Some(path);
    }

    pub fn layout(&self) -> Layout {
        Layout::new(
            self.width as f32 * 96.0 / self.dpi,
            self.height as f32 * 96.0 / self.dpi,
        )
    }

    pub fn video_rect(&self) -> RECT {
        let rect = self.layout().video;
        let scale = self.dpi / 96.0;
        RECT {
            left: (rect.left * scale).round() as i32,
            top: (rect.top * scale).round() as i32,
            right: (rect.right * scale).round() as i32,
            bottom: (rect.bottom * scale).round() as i32,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32, dpi: f32) -> Result<()> {
        self.dpi = if dpi.is_finite() && dpi >= 48.0 {
            dpi
        } else {
            96.0
        };
        if width == 0 || height == 0 {
            self.width = width;
            self.height = height;
            return Ok(());
        }
        // SAFETY: No D2D batch is open across this method. All references to
        // swap-chain buffers, including the bound D2D bitmap, are released first.
        unsafe {
            self.d2d.SetTarget(None);
            self.target = None;
            self.back_buffer = None;
            self.immediate.ClearState();
            self.immediate.Flush();
            self.swap_chain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_UNKNOWN,
                self.swap_flags,
            )?;
            self.width = width;
            self.height = height;
            self.text_cache.clear();
            self.create_target()?;
        }
        Ok(())
    }

    fn create_target(&mut self) -> Result<()> {
        // SAFETY: The texture belongs to this swap chain and the D2D device
        // was created from the very same D3D device.
        unsafe {
            let texture: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let surface: IDXGISurface = texture.cast()?;
            let bitmap = self.d2d.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: self.dpi,
                    dpiY: self.dpi,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            self.d2d.SetTarget(&bitmap);
            self.d2d.SetDpi(self.dpi, self.dpi);
            self.target = Some(bitmap);
            self.back_buffer = Some(texture);
        }
        Ok(())
    }

    pub fn render(
        &mut self,
        view: &UiSnapshot,
        draw_video: impl FnOnce(&ID3D11Texture2D, RECT) -> Result<()>,
    ) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            return Ok(());
        }
        let layout = self.layout();
        // TransferVideoFrame can paint its border over the entire destination
        // surface. Drawing any surrounding UI before this call would erase it.
        if view.online.is_none()
            && view.has_video
            && let Some(buffer) = &self.back_buffer
        {
            draw_video(buffer, self.video_rect())?;
        }
        // SAFETY: MF transfer has completed before D2D reuses the same surface.
        unsafe {
            self.d2d.BeginDraw();
            if view.online.is_some() || !view.has_video {
                self.d2d.Clear(Some(&color(BACKGROUND, 1.0)));
            }
        }
        self.draw_background(&layout, view);
        let foreground_result = self.draw_foreground(&layout, view);
        // SAFETY: Matches BeginDraw above, also on text-layout error paths.
        let foreground_end = unsafe { self.d2d.EndDraw(None, None) };
        foreground_result?;
        foreground_end?;
        if let Some(path) = self.pending_capture.take() {
            self.capture_back_buffer(&path)?;
        }
        // SAFETY: The drawing batch is closed and the live back buffer is ready.
        let status = unsafe { self.swap_chain.Present(1, DXGI_PRESENT(0)) };
        self.occluded = status == DXGI_STATUS_OCCLUDED;
        status.ok()
    }

    fn capture_back_buffer(&self, path: &Path) -> Result<()> {
        let back_buffer = self
            .back_buffer
            .as_ref()
            .ok_or_else(|| Error::new(E_FAIL, "The render target is unavailable."))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: The descriptor points to writable stack storage and the texture is alive.
        unsafe {
            back_buffer.GetDesc(&mut desc);
        }
        let row_bytes = (desc.Width as usize)
            .checked_mul(4)
            .ok_or_else(|| Error::new(E_FAIL, "The capture dimensions overflow."))?;
        let image_bytes = row_bytes
            .checked_mul(desc.Height as usize)
            .filter(|size| *size <= 256 * 1024 * 1024)
            .ok_or_else(|| {
                Error::new(E_FAIL, "The capture exceeds the 256 MiB diagnostic limit.")
            })?;
        if desc.Width == 0 || desc.Height == 0 || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(Error::new(
                E_FAIL,
                "The capture requires a nonempty BGRA render target.",
            ));
        }
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        // SAFETY: The descriptor matches the source texture size and format.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))?;
        }
        let staging = staging.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: CopyResource receives distinct compatible textures. Map waits
        // for the copy to finish; no D2D batch is open during readback.
        unsafe {
            self.immediate.CopyResource(&staging, back_buffer);
            self.immediate
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let mapped_guard = ReadbackMap {
            context: &self.immediate,
            texture: &staging,
        };
        if mapped.pData.is_null() || (mapped.RowPitch as usize) < row_bytes {
            return Err(Error::new(
                E_FAIL,
                "The graphics driver returned an invalid capture mapping.",
            ));
        }
        let mut bmp = Vec::with_capacity(54 + image_bytes);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&((54 + image_bytes) as u32).to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&54_u32.to_le_bytes());
        bmp.extend_from_slice(&40_u32.to_le_bytes());
        bmp.extend_from_slice(&(desc.Width as i32).to_le_bytes());
        // A negative height describes top-down rows, matching the mapped surface.
        bmp.extend_from_slice(&(-(desc.Height as i32)).to_le_bytes());
        bmp.extend_from_slice(&1_u16.to_le_bytes());
        bmp.extend_from_slice(&32_u16.to_le_bytes());
        bmp.extend_from_slice(&0_u32.to_le_bytes());
        bmp.extend_from_slice(&(image_bytes as u32).to_le_bytes());
        bmp.extend_from_slice(&[0; 16]);
        for row in 0..desc.Height as usize {
            // SAFETY: Successful mapping covers Height rows, each RowPitch bytes;
            // the checked row byte count is no larger than the driver pitch.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    mapped
                        .pData
                        .cast::<u8>()
                        .add(row * mapped.RowPitch as usize),
                    row_bytes,
                )
            };
            bmp.extend_from_slice(bytes);
        }
        drop(mapped_guard);
        std::fs::write(path, bmp)
            .map_err(|error| Error::new(E_FAIL, format!("Could not save capture: {error}")))
    }

    fn draw_background(&self, l: &Layout, view: &UiSnapshot) {
        if view.online.is_none() && view.has_video {
            // Exclude precisely the physical rectangle passed to MF, including
            // at fractional monitor scales. Aliased edges do not blend a dark
            // background over the outermost decoded pixels.
            let video = self.video_rect();
            let scale = self.dpi / 96.0;
            let rect = Rect::new(
                video.left as f32 / scale,
                video.top as f32 / scale,
                video.right as f32 / scale,
                video.bottom as f32 / scale,
            );
            // SAFETY: The render thread owns the open Direct2D drawing batch.
            unsafe {
                self.d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            }
            for outside in [
                Rect::new(0.0, 0.0, l.width, rect.top),
                Rect::new(0.0, rect.bottom, l.width, l.height),
                Rect::new(0.0, rect.top, rect.left, rect.bottom),
                Rect::new(rect.right, rect.top, l.width, rect.bottom),
            ] {
                self.fill(outside, BACKGROUND, 1.0);
            }
            // SAFETY: Restore the mode used by the custom vector controls.
            unsafe {
                self.d2d.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        }
        self.fill(l.sidebar, SIDEBAR, 1.0);
        self.line(
            l.sidebar.right,
            0.0,
            l.sidebar.right,
            l.height - 36.0,
            LINE,
            1.0,
        );
        self.fill(
            Rect::new(0.0, l.height - 36.0, l.width, l.height),
            0x0d0e11,
            1.0,
        );
    }

    fn draw_foreground(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        self.draw_sidebar(l, view)?;
        if view.online.is_some() {
            self.draw_online(l, view)?;
            return self.draw_status(l, view);
        }
        let left = l.sidebar.right + 28.0;
        let right = l.width - 28.0;
        let heading = if view.title.is_empty() {
            "Odtwarzacz"
        } else {
            &view.title
        };
        self.text(
            heading,
            Rect::new(left, 22.0, right - 100.0, 55.0),
            Font::Heading,
            TEXT,
            false,
            false,
        )?;
        let subtitle = if (view.has_video || view.is_loading) && !view.author.is_empty() {
            &view.author
        } else {
            "Jeden film. Pełna uwaga."
        };
        self.text(
            subtitle,
            Rect::new(left, 58.0, right - 100.0, 80.0),
            Font::Body,
            SECONDARY,
            false,
            false,
        )?;
        self.round(
            Rect::new(right - 82.0, 30.0, right, 55.0),
            12.5,
            0x173131,
            1.0,
        );
        self.circle(right - 67.0, 42.5, 3.0, CYAN, 1.0);
        self.text(
            "NATIVE",
            Rect::new(right - 56.0, 30.0, right - 8.0, 55.0),
            Font::Tiny,
            CYAN,
            false,
            false,
        )?;

        if view.has_video {
            self.draw_player(l, view)?;
        } else if view.is_loading {
            self.draw_loading(l)?;
        } else {
            self.draw_empty(l, view)?;
        }
        self.draw_status(l, view)
    }

    fn draw_status(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        self.circle(
            17.0,
            l.height - 18.0,
            3.0,
            if self.software
                || view.online.as_ref().is_some_and(|online| {
                    matches!(
                        online.status,
                        OnlineStatus::Failed | OnlineStatus::RuntimeMissing
                    )
                })
            {
                CORAL
            } else {
                CYAN
            },
            1.0,
        );
        self.text(
            &view.status,
            Rect::new(29.0, l.height - 34.0, l.width - 186.0, l.height - 2.0),
            Font::Small,
            SECONDARY,
            false,
            false,
        )?;
        self.text(
            if view.online.is_some() {
                "Sesja w RustTok"
            } else if self.software {
                "Tryb zgodności grafiki"
            } else {
                "Natywne odtwarzanie"
            },
            Rect::new(
                l.width - 172.0,
                l.height - 34.0,
                l.width - 14.0,
                l.height - 2.0,
            ),
            Font::Small,
            MUTED,
            false,
            false,
        )?;
        Ok(())
    }

    fn draw_sidebar(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        self.round(Rect::new(25.0, 29.0, 49.0, 57.0), 7.0, CORAL, 1.0);
        self.round(Rect::new(21.0, 25.0, 45.0, 53.0), 7.0, CYAN, 1.0);
        self.icon(Icon::Play, Rect::new(24.0, 27.0, 43.0, 50.0), BACKGROUND);
        if !l.compact {
            self.text(
                "RustTok",
                Rect::new(60.0, 21.0, 210.0, 58.0),
                Font::Brand,
                TEXT,
                false,
                false,
            )?;
            self.text(
                if view.online.is_some() {
                    "TIKTOK. TWOJE MIEJSCE."
                } else {
                    "MAŁO ZASOBÓW. WIĘCEJ FILMÓW."
                },
                Rect::new(24.0, 65.0, 214.0, 84.0),
                Font::Tiny,
                MUTED,
                false,
                false,
            )?;
        }
        if let Some(online) = &view.online {
            let searching = is_online_search(online);
            for (rect, action) in &l.online_nav {
                let (icon, label) = match action {
                    UiAction::OpenOnline(page) => (online_icon(*page), page.label()),
                    UiAction::OnlineSearch => (Icon::Search, "Szukaj"),
                    _ => continue,
                };
                self.nav_button(
                    *rect,
                    *action,
                    icon,
                    label,
                    if searching {
                        *action == UiAction::OnlineSearch
                    } else {
                        *action == UiAction::OpenOnline(online.page)
                    },
                    l.compact,
                    view,
                )?;
            }
            if !l.compact && l.online_local.top > 574.0 {
                self.text(
                    "Profil, zapisane i ustawienia znajdziesz w menu strony TikTok.",
                    Rect::new(25.0, 492.0, 202.0, 554.0),
                    Font::Small,
                    MUTED,
                    false,
                    true,
                )?;
            }
            self.nav_button(
                l.online_local,
                UiAction::ShowLocal,
                Icon::Library,
                "Odtwarzacz lokalny",
                false,
                l.compact,
                view,
            )?;
            self.icon_button(l.help, UiAction::ShowHelp, Icon::Help, false, view);
            if !l.compact {
                self.text(
                    "Oficjalna strona TikTok",
                    Rect::new(24.0, l.height - 66.0, 178.0, l.height - 40.0),
                    Font::Tiny,
                    MUTED,
                    false,
                    false,
                )?;
            }
            return Ok(());
        }
        self.nav_button(
            l.all,
            UiAction::ShowAll,
            Icon::Library,
            "Wszystkie filmy",
            !view.bookmarks_only,
            l.compact,
            view,
        )?;
        self.nav_button(
            l.bookmarks,
            UiAction::ShowBookmarks,
            Icon::Bookmark,
            "Zapisane",
            view.bookmarks_only,
            l.compact,
            view,
        )?;
        self.nav_button(
            l.online_entry,
            UiAction::OpenOnline(OnlinePage::ForYou),
            Icon::Globe,
            "TikTok online",
            false,
            l.compact,
            view,
        )?;
        if !l.compact {
            self.text(
                "TWOJA KOLEKCJA",
                Rect::new(24.0, 265.0, 170.0, 289.0),
                Font::Tiny,
                MUTED,
                false,
                false,
            )?;
            self.text(
                &view.total_items.max(view.entries.len()).to_string(),
                Rect::new(177.0, 265.0, 204.0, 289.0),
                Font::Tiny,
                MUTED,
                true,
                false,
            )?;
            if view.entries.is_empty() {
                self.text(
                    "Dodane filmy pojawią\nsię w tym miejscu.",
                    Rect::new(25.0, 314.0, 202.0, (l.open_file.top - 16.0).min(368.0)),
                    Font::Small,
                    MUTED,
                    false,
                    true,
                )?;
            }
            for (index, row) in l.rows.iter().enumerate() {
                if let Some(entry) = view.entries.get(index) {
                    let action = UiAction::Select(index);
                    let active = view.current_index == Some(index);
                    let hover = view.hovered == Some(action);
                    if active || hover {
                        self.round(*row, 8.0, if active { 0x253030 } else { PANEL }, 1.0);
                    }
                    let thumb = Rect::new(
                        row.left + 7.0,
                        row.top + 7.0,
                        row.left + 34.0,
                        row.bottom - 7.0,
                    );
                    self.round(thumb, 5.0, if active { 0x2f5554 } else { 0x292c34 }, 1.0);
                    self.icon(
                        Icon::Play,
                        thumb.inset(5.0),
                        if active { CYAN } else { SECONDARY },
                    );
                    if entry.bookmarked {
                        self.circle(thumb.right - 3.0, thumb.top + 3.0, 3.0, CORAL, 1.0);
                    }
                    self.text(
                        &entry.title,
                        Rect::new(
                            row.left + 44.0,
                            row.top + 5.0,
                            row.right - 8.0,
                            row.top + 29.0,
                        ),
                        Font::Medium,
                        if active { TEXT } else { SECONDARY },
                        false,
                        false,
                    )?;
                    let author = if entry.author.is_empty() {
                        "Film lokalny"
                    } else {
                        &entry.author
                    };
                    self.text(
                        author,
                        Rect::new(
                            row.left + 44.0,
                            row.top + 28.0,
                            row.right - 8.0,
                            row.bottom - 4.0,
                        ),
                        Font::Small,
                        MUTED,
                        false,
                        false,
                    )?;
                    self.focus(*row, action, view);
                }
            }
            let visible_rows = view.entries.len().min(l.rows.len());
            if view.total_items > visible_rows && visible_rows > 0 {
                let first = l.rows.first().expect("visible row count checked");
                let last = &l.rows[visible_rows - 1];
                let track = Rect::new(
                    l.sidebar.right - 9.0,
                    first.top,
                    l.sidebar.right - 6.0,
                    last.bottom,
                );
                let thumb_height = (track.height() * visible_rows as f32 / view.total_items as f32)
                    .max(24.0)
                    .min(track.height());
                let max_start = view.total_items - visible_rows;
                let offset = view.list_offset.min(max_start) as f32 / max_start as f32;
                let thumb_top = track.top + (track.height() - thumb_height) * offset;
                self.round(track, 1.5, PANEL, 1.0);
                self.round(
                    Rect::new(track.left, thumb_top, track.right, thumb_top + thumb_height),
                    1.5,
                    MUTED,
                    1.0,
                );
            }
        }
        self.nav_button(
            l.open_file,
            UiAction::OpenFile,
            Icon::Add,
            "Otwórz plik",
            false,
            l.compact,
            view,
        )?;
        self.nav_button(
            l.import_url,
            UiAction::ImportUrl,
            Icon::Link,
            "Wklej link",
            false,
            l.compact,
            view,
        )?;
        self.icon_button(l.help, UiAction::ShowHelp, Icon::Help, false, view);
        if !l.compact {
            self.text(
                "Ctrl+O   /   Ctrl+V",
                Rect::new(24.0, l.height - 66.0, 178.0, l.height - 40.0),
                Font::Tiny,
                MUTED,
                false,
                false,
            )?;
        }
        Ok(())
    }

    fn draw_online(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        let Some(online) = &view.online else {
            return Ok(());
        };
        let left = l.online_content.left;
        let right = l.online_content.right;
        self.text(
            if is_online_search(online) {
                "Szukaj"
            } else {
                online.page.label()
            },
            Rect::new(left + 4.0, 17.0, l.online_external.left - 16.0, 53.0),
            Font::Heading,
            TEXT,
            false,
            false,
        )?;
        self.text(
            "Twoje konto i funkcje TikToka",
            Rect::new(left + 4.0, 52.0, l.online_external.left - 16.0, 74.0),
            Font::Small,
            SECONDARY,
            false,
            false,
        )?;
        self.text_button(
            l.online_external,
            UiAction::OnlineExternal,
            "Otwórz w przeglądarce",
            false,
            view,
        )?;
        for (rect, action, icon, enabled) in [
            (
                l.online_back,
                UiAction::OnlineBack,
                Icon::Back,
                online.can_go_back,
            ),
            (
                l.online_forward,
                UiAction::OnlineForward,
                Icon::Forward,
                online.can_go_forward,
            ),
            (l.online_reload, UiAction::OnlineReload, Icon::Reload, true),
        ] {
            if enabled && online.status == OnlineStatus::Ready {
                self.icon_button(rect, action, icon, false, view);
            } else {
                self.round(rect, 10.0, PANEL, 1.0);
                self.icon(icon, rect.inset(10.0), MUTED);
            }
        }
        self.round(l.online_address, 8.0, PANEL, 1.0);
        self.icon(
            Icon::Globe,
            Rect::new(
                l.online_address.left + 12.0,
                l.online_address.top + 10.0,
                l.online_address.left + 28.0,
                l.online_address.bottom - 10.0,
            ),
            SECONDARY,
        );
        let (origin, path) = address_lines(&online.url);
        self.text(
            &origin,
            Rect::new(
                l.online_address.left + 38.0,
                l.online_address.top + 2.0,
                l.online_address.right - 12.0,
                l.online_address.top + 19.0,
            ),
            Font::Small,
            TEXT,
            false,
            false,
        )?;
        self.text(
            &path,
            Rect::new(
                l.online_address.left + 38.0,
                l.online_address.top + 18.0,
                l.online_address.right - 12.0,
                l.online_address.bottom - 1.0,
            ),
            Font::Tiny,
            MUTED,
            false,
            false,
        )?;
        self.fill(l.online_content, PANEL, 1.0);
        if online.status == OnlineStatus::Ready {
            self.focus(l.online_content, UiAction::OnlineFocus, view);
            if online.is_loading {
                // A static activity line needs no animation timer while the
                // browser process is responsible for its own page rendering.
                self.fill(
                    Rect::new(
                        left,
                        l.online_content.top - 5.0,
                        right,
                        l.online_content.top - 3.0,
                    ),
                    CYAN,
                    1.0,
                );
            }
            return Ok(());
        }
        let center = (left + right) * 0.5;
        let top = l.online_retry.top - 198.0;
        let failed = matches!(
            online.status,
            OnlineStatus::Failed | OnlineStatus::RuntimeMissing
        );
        self.round(
            Rect::new(center - 28.0, top, center + 28.0, top + 48.0),
            14.0,
            if failed { 0x38232d } else { 0x243331 },
            1.0,
        );
        self.icon(
            Icon::Globe,
            Rect::new(center - 14.0, top + 10.0, center + 14.0, top + 38.0),
            if failed { CORAL } else { CYAN },
        );
        self.text(
            match online.status {
                OnlineStatus::Starting => "Uruchamiam TikToka",
                OnlineStatus::RuntimeMissing => "Potrzebny jest WebView2",
                OnlineStatus::Failed => "Nie udało się otworzyć strony",
                OnlineStatus::Ready => unreachable!(),
            },
            Rect::new(left + 24.0, top + 62.0, right - 24.0, top + 102.0),
            Font::Heading,
            TEXT,
            true,
            false,
        )?;
        let message = if !online.message.is_empty() {
            online.message.as_str()
        } else {
            match online.status {
                OnlineStatus::Starting => "Pierwsze uruchomienie może potrwać chwilę.",
                OnlineStatus::RuntimeMissing => {
                    "Zainstaluj silnik Microsoft Edge WebView2 lub otwórz TikToka w swojej przeglądarce."
                }
                OnlineStatus::Failed => "Spróbuj ponownie lub kontynuuj w swojej przeglądarce.",
                OnlineStatus::Ready => "",
            }
        };
        self.text(
            message,
            Rect::new(left + 36.0, top + 110.0, right - 36.0, top + 180.0),
            Font::Body,
            SECONDARY,
            true,
            true,
        )?;
        if failed {
            self.text_button(
                l.online_retry,
                UiAction::OnlineRetry,
                "Spróbuj ponownie",
                true,
                view,
            )?;
            self.text_button(
                l.online_error_external,
                UiAction::OnlineExternal,
                "Otwórz w przeglądarce",
                false,
                view,
            )?;
        }
        if online.status == OnlineStatus::RuntimeMissing {
            self.text_button(
                l.online_install_runtime,
                UiAction::OnlineInstallRuntime,
                "Pobierz WebView2 od Microsoftu",
                false,
                view,
            )?;
        }
        Ok(())
    }

    fn draw_loading(&mut self, l: &Layout) -> Result<()> {
        let center = (l.sidebar.right + l.width) * 0.5;
        let middle = l.video.top + l.video.height() * 0.5;
        let card = Rect::new(center - 38.0, middle - 126.0, center + 38.0, middle - 16.0);
        self.round(card, 12.0, PANEL, 1.0);
        self.outline_round(card, 12.0, LINE, 1.0);
        self.round(
            Rect::new(
                card.left + 13.0,
                card.top + 14.0,
                card.right - 13.0,
                card.top + 58.0,
            ),
            6.0,
            0x243b3c,
            1.0,
        );
        self.round(
            Rect::new(
                card.left + 13.0,
                card.bottom - 33.0,
                card.right - 13.0,
                card.bottom - 29.0,
            ),
            2.0,
            LINE,
            1.0,
        );
        self.round(
            Rect::new(
                card.left + 13.0,
                card.bottom - 21.0,
                card.right - 27.0,
                card.bottom - 17.0,
            ),
            2.0,
            LINE,
            1.0,
        );
        for (offset, alpha) in [(-12.0, 0.4), (0.0, 0.7), (12.0, 1.0)] {
            self.circle(center + offset, middle + 17.0, 3.0, CYAN, alpha);
        }
        self.text(
            "Wczytywanie…",
            Rect::new(
                l.sidebar.right + 20.0,
                middle + 38.0,
                l.width - 20.0,
                middle + 76.0,
            ),
            Font::Heading,
            TEXT,
            true,
            false,
        )?;
        self.text(
            "Przygotowujemy film do odtwarzania.",
            Rect::new(
                l.sidebar.right + 20.0,
                middle + 82.0,
                l.width - 20.0,
                middle + 110.0,
            ),
            Font::Body,
            SECONDARY,
            true,
            false,
        )?;
        Ok(())
    }

    fn draw_empty(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        let center = (l.sidebar.right + l.width) * 0.5;
        let middle = l.video.top + l.video.height() * 0.5;
        let card = Rect::new(center - 38.0, middle - 152.0, center + 38.0, middle - 42.0);
        self.round(
            Rect::new(
                card.left + 14.0,
                card.top + 8.0,
                card.right + 14.0,
                card.bottom + 8.0,
            ),
            12.0,
            0x35212b,
            1.0,
        );
        self.round(
            Rect::new(
                card.left - 14.0,
                card.top - 6.0,
                card.right - 14.0,
                card.bottom - 6.0,
            ),
            12.0,
            0x173b3a,
            1.0,
        );
        self.round(card, 12.0, PANEL, 1.0);
        self.outline_round(card, 12.0, LINE, 1.0);
        self.circle(center, card.top + 43.0, 20.0, 0x293a3c, 1.0);
        self.icon(
            Icon::Play,
            Rect::new(
                center - 12.0,
                card.top + 30.0,
                center + 13.0,
                card.top + 56.0,
            ),
            CYAN,
        );
        self.round(
            Rect::new(
                card.left + 15.0,
                card.bottom - 27.0,
                card.right - 15.0,
                card.bottom - 23.0,
            ),
            2.0,
            LINE,
            1.0,
        );
        self.round(
            Rect::new(
                card.left + 15.0,
                card.bottom - 16.0,
                card.right - 28.0,
                card.bottom - 12.0,
            ),
            2.0,
            LINE,
            1.0,
        );
        self.text(
            "Twoje filmy. Twoje tempo.",
            Rect::new(
                l.sidebar.right + 20.0,
                middle - 14.0,
                l.width - 20.0,
                middle + 26.0,
            ),
            Font::Display,
            TEXT,
            true,
            false,
        )?;
        self.text(
            "Otwórz film lub wklej publiczny link.\nLekki odtwarzacz, bez rozpraszania.",
            Rect::new(
                l.sidebar.right + 20.0,
                middle + 31.0,
                l.width - 20.0,
                middle + 68.0,
            ),
            Font::Body,
            SECONDARY,
            true,
            true,
        )?;
        self.text_button(l.empty_open, UiAction::OpenFile, "Otwórz plik", true, view)?;
        self.text_button(
            l.empty_import,
            UiAction::ImportUrl,
            "Wklej link",
            false,
            view,
        )?;
        self.text(
            "Możesz też przeciągnąć plik do okna",
            Rect::new(
                l.sidebar.right + 20.0,
                middle + 124.0,
                l.width - 20.0,
                middle + 150.0,
            ),
            Font::Small,
            MUTED,
            true,
            false,
        )?;
        Ok(())
    }

    fn draw_player(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        self.outline_round(
            Rect::new(
                l.video.left - 1.0,
                l.video.top - 1.0,
                l.video.right + 1.0,
                l.video.bottom + 1.0,
            ),
            2.0,
            LINE,
            1.0,
        );
        if !view.caption.is_empty() && l.video.width() > 180.0 {
            let overlay = Rect::new(
                l.video.left,
                l.video.bottom - 76.0,
                l.video.right,
                l.video.bottom,
            );
            self.fill(overlay, 0x000000, 0.65);
            self.text(
                &view.caption,
                overlay.inset(12.0),
                Font::Body,
                TEXT,
                false,
                true,
            )?;
        }
        if view.paused {
            let cx = (l.video.left + l.video.right) * 0.5;
            let cy = (l.video.top + l.video.bottom) * 0.5;
            self.circle(cx, cy, 30.0, 0x08090b, 0.70);
            self.icon(
                Icon::Play,
                Rect::new(cx - 13.0, cy - 15.0, cx + 17.0, cy + 15.0),
                TEXT,
            );
        }
        self.icon_button(l.previous, UiAction::Previous, Icon::Up, false, view);
        self.icon_button(l.next, UiAction::Next, Icon::Down, false, view);
        self.icon_button(
            l.bookmark,
            UiAction::ToggleBookmark,
            Icon::Bookmark,
            view.bookmarked,
            view,
        );
        self.text(
            "↑ / ↓",
            Rect::new(
                l.previous.left - 6.0,
                l.next.bottom + 5.0,
                l.next.right + 6.0,
                l.next.bottom + 24.0,
            ),
            Font::Tiny,
            MUTED,
            true,
            false,
        )?;
        self.text(
            if view.bookmarked {
                "Zapisano"
            } else {
                "Zapisz"
            },
            Rect::new(
                l.bookmark.left - 10.0,
                l.bookmark.bottom + 6.0,
                l.bookmark.right + 10.0,
                l.bookmark.bottom + 25.0,
            ),
            Font::Tiny,
            if view.bookmarked { CORAL } else { MUTED },
            true,
            false,
        )?;

        let progress =
            if view.duration.is_finite() && view.duration > 0.0 && view.current_time.is_finite() {
                (view.current_time / view.duration).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
        let y = (l.progress.top + l.progress.bottom) * 0.5;
        self.round(
            Rect::new(l.progress.left, y - 2.0, l.progress.right, y + 2.0),
            2.0,
            LINE,
            1.0,
        );
        let filled = l.progress.left + l.progress.width() * progress;
        if progress > 0.0 {
            self.round(
                Rect::new(l.progress.left, y - 2.0, filled, y + 2.0),
                2.0,
                CYAN,
                1.0,
            );
        }
        self.circle(filled, y, 4.0, CYAN, 1.0);
        self.icon_button(
            l.playback,
            UiAction::TogglePlayback,
            if view.paused { Icon::Play } else { Icon::Pause },
            false,
            view,
        );
        let time = format!(
            "{}  /  {}",
            format_time(view.current_time),
            format_time(view.duration)
        );
        self.text(
            &time,
            Rect::new(
                l.playback.right + 12.0,
                l.playback.top,
                l.mute.left - 18.0,
                l.playback.bottom,
            ),
            Font::Small,
            SECONDARY,
            false,
            false,
        )?;
        self.icon_button(
            l.mute,
            UiAction::ToggleMute,
            if view.muted {
                Icon::Muted
            } else {
                Icon::Volume
            },
            false,
            view,
        );
        let volume_y = (l.volume.top + l.volume.bottom) * 0.5;
        self.round(
            Rect::new(
                l.volume.left,
                volume_y - 2.0,
                l.volume.right,
                volume_y + 2.0,
            ),
            2.0,
            LINE,
            1.0,
        );
        let volume = if view.muted || !view.volume.is_finite() {
            0.0
        } else {
            view.volume.clamp(0.0, 1.0)
        };
        let volume_x = l.volume.left + l.volume.width() * volume;
        if volume > 0.0 {
            self.round(
                Rect::new(l.volume.left, volume_y - 2.0, volume_x, volume_y + 2.0),
                2.0,
                SECONDARY,
                1.0,
            );
        }
        self.circle(volume_x, volume_y, 4.0, TEXT, 1.0);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_button(
        &mut self,
        rect: Rect,
        action: UiAction,
        icon: Icon,
        label: &str,
        active: bool,
        compact: bool,
        view: &UiSnapshot,
    ) -> Result<()> {
        let hover = view.hovered == Some(action);
        if active || hover {
            self.round(rect, 9.0, if active { 0x243331 } else { PANEL_HOVER }, 1.0);
        }
        if active {
            self.round(
                Rect::new(
                    rect.left,
                    rect.top + 13.0,
                    rect.left + 3.0,
                    rect.bottom - 13.0,
                ),
                1.5,
                CYAN,
                1.0,
            );
        }
        let icon_size = (rect.height() - 12.0).clamp(12.0, 22.0);
        let icon_top = rect.top + (rect.height() - icon_size) * 0.5;
        let icon_rect = Rect::new(
            rect.left + 11.0,
            icon_top,
            rect.left + 11.0 + icon_size,
            icon_top + icon_size,
        );
        self.icon(icon, icon_rect, if active { CYAN } else { SECONDARY });
        if !compact {
            self.text(
                label,
                Rect::new(rect.left + 46.0, rect.top, rect.right - 8.0, rect.bottom),
                Font::Medium,
                if active { CYAN } else { SECONDARY },
                false,
                false,
            )?;
        }
        self.focus(rect, action, view);
        Ok(())
    }

    fn text_button(
        &mut self,
        rect: Rect,
        action: UiAction,
        label: &str,
        primary: bool,
        view: &UiSnapshot,
    ) -> Result<()> {
        let hover = view.hovered == Some(action);
        self.round(
            rect,
            8.0,
            if primary {
                if hover { 0x87eee8 } else { CYAN }
            } else if hover {
                PANEL_HOVER
            } else {
                PANEL
            },
            1.0,
        );
        if !primary {
            self.outline_round(rect, 8.0, LINE, 1.0);
        }
        self.text(
            label,
            rect,
            Font::Medium,
            if primary { BACKGROUND } else { TEXT },
            true,
            false,
        )?;
        self.focus(rect, action, view);
        Ok(())
    }

    fn icon_button(
        &self,
        rect: Rect,
        action: UiAction,
        icon: Icon,
        active: bool,
        view: &UiSnapshot,
    ) {
        self.round(
            rect,
            11.0,
            if view.hovered == Some(action) {
                PANEL_HOVER
            } else if active {
                0x38232d
            } else {
                PANEL
            },
            1.0,
        );
        self.icon(
            icon,
            rect.inset(rect.width() * 0.27),
            if active { CORAL } else { TEXT },
        );
        self.focus(rect, action, view);
    }

    fn focus(&self, rect: Rect, action: UiAction, view: &UiSnapshot) {
        if view.focused == Some(action) {
            self.outline_round(rect.inset(-2.0), 10.0, CYAN, 1.5);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        text: &str,
        rect: Rect,
        font: Font,
        rgb: u32,
        centered: bool,
        wrap: bool,
    ) -> Result<()> {
        if rect.width() <= 0.0 || rect.height() <= 0.0 || text.is_empty() {
            return Ok(());
        }
        // Bound both individual layouts and retained cache. Metadata cannot grow
        // the renderer's memory without limit when browsing a long playlist.
        let text: String = text.chars().take(4096).collect();
        let key = TextKey {
            text,
            width: rect.width().to_bits(),
            height: rect.height().to_bits(),
            font,
            centered,
            wrap,
        };
        if !self.text_cache.contains_key(&key) {
            if self.text_cache.len() >= 256 {
                self.text_cache.clear();
            }
            let utf16: Vec<u16> = key.text.encode_utf16().collect();
            let format = &self.formats[&font];
            // SAFETY: DirectWrite copies the supplied UTF-16 text during creation.
            let layout = unsafe {
                self.text_factory
                    .CreateTextLayout(&utf16, format, rect.width(), rect.height())?
            };
            // SAFETY: The layout and trimming sign belong to the live text factory.
            unsafe {
                layout.SetTextAlignment(if centered {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                })?;
                layout.SetWordWrapping(if wrap {
                    DWRITE_WORD_WRAPPING_WRAP
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                })?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let sign = self.text_factory.CreateEllipsisTrimmingSign(format)?;
                layout.SetTrimming(&trimming, &sign)?;
            }
            self.text_cache.insert(key.clone(), layout);
        }
        self.set_color(rgb, 1.0);
        // SAFETY: The cached layout and brush outlive this call; a draw batch is open.
        unsafe {
            self.d2d.DrawTextLayout(
                Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                &self.text_cache[&key],
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        Ok(())
    }

    fn set_color(&self, rgb: u32, alpha: f32) {
        // SAFETY: The brush belongs to this render context and is used on one thread.
        unsafe {
            self.brush.SetColor(&color(rgb, alpha));
        }
    }

    fn fill(&self, rect: Rect, rgb: u32, alpha: f32) {
        self.set_color(rgb, alpha);
        // SAFETY: The stack rectangle is borrowed only for this synchronous call.
        unsafe {
            self.d2d.FillRectangle(&d2d_rect(rect), &self.brush);
        }
    }

    fn round(&self, rect: Rect, radius: f32, rgb: u32, alpha: f32) {
        self.set_color(rgb, alpha);
        // SAFETY: Rectangle data and the retained brush are valid for this draw call.
        unsafe {
            self.d2d.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: d2d_rect(rect),
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }

    fn outline_round(&self, rect: Rect, radius: f32, rgb: u32, width: f32) {
        self.set_color(rgb, 1.0);
        // SAFETY: Rectangle data and the retained brush are valid for this draw call.
        unsafe {
            self.d2d.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: d2d_rect(rect),
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
                width,
                None,
            );
        }
    }

    fn circle(&self, x: f32, y: f32, radius: f32, rgb: u32, alpha: f32) {
        self.set_color(rgb, alpha);
        // SAFETY: Ellipse data and the retained brush are valid for this draw call.
        unsafe {
            self.d2d.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: x, Y: y },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }

    fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, rgb: u32, thickness: f32) {
        self.set_color(rgb, 1.0);
        // SAFETY: Points are passed by value and the brush belongs to this context.
        unsafe {
            self.d2d.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                &self.brush,
                thickness,
                None,
            );
        }
    }

    fn icon(&self, icon: Icon, rect: Rect, rgb: u32) {
        let x = rect.left;
        let y = rect.top;
        let w = rect.width();
        let h = rect.height();
        let line = |ax: f32, ay: f32, bx: f32, by: f32| {
            self.line(x + ax * w, y + ay * h, x + bx * w, y + by * h, rgb, 1.7)
        };
        match icon {
            Icon::Library => {
                self.outline_round(
                    Rect::new(x + w * 0.12, y + h * 0.12, x + w * 0.88, y + h * 0.88),
                    2.5,
                    rgb,
                    1.7,
                );
                line(0.12, 0.34, 0.88, 0.34);
                line(0.34, 0.12, 0.34, 0.34);
                line(0.67, 0.12, 0.67, 0.34);
            }
            Icon::Bookmark => {
                line(0.22, 0.08, 0.78, 0.08);
                line(0.78, 0.08, 0.78, 0.92);
                line(0.78, 0.92, 0.5, 0.72);
                line(0.5, 0.72, 0.22, 0.92);
                line(0.22, 0.92, 0.22, 0.08);
            }
            Icon::Add => {
                line(0.5, 0.12, 0.5, 0.88);
                line(0.12, 0.5, 0.88, 0.5);
            }
            Icon::Link => {
                line(0.36, 0.25, 0.53, 0.08);
                line(0.53, 0.08, 0.85, 0.08);
                line(0.85, 0.08, 0.92, 0.38);
                line(0.92, 0.38, 0.73, 0.59);
                line(0.64, 0.75, 0.47, 0.92);
                line(0.47, 0.92, 0.15, 0.92);
                line(0.15, 0.92, 0.08, 0.62);
                line(0.08, 0.62, 0.27, 0.41);
                line(0.33, 0.67, 0.67, 0.33);
            }
            Icon::Up => {
                line(0.12, 0.67, 0.5, 0.3);
                line(0.5, 0.3, 0.88, 0.67);
            }
            Icon::Down => {
                line(0.12, 0.33, 0.5, 0.7);
                line(0.5, 0.7, 0.88, 0.33);
            }
            Icon::Play => {
                line(0.22, 0.08, 0.86, 0.5);
                line(0.86, 0.5, 0.22, 0.92);
                line(0.22, 0.92, 0.22, 0.08);
            }
            Icon::Pause => {
                self.round(
                    Rect::new(x + 0.2 * w, y + 0.12 * h, x + 0.36 * w, y + 0.88 * h),
                    1.0,
                    rgb,
                    1.0,
                );
                self.round(
                    Rect::new(x + 0.64 * w, y + 0.12 * h, x + 0.8 * w, y + 0.88 * h),
                    1.0,
                    rgb,
                    1.0,
                );
            }
            Icon::Volume | Icon::Muted => {
                line(0.07, 0.35, 0.25, 0.35);
                line(0.25, 0.35, 0.52, 0.1);
                line(0.52, 0.1, 0.52, 0.9);
                line(0.52, 0.9, 0.25, 0.65);
                line(0.25, 0.65, 0.07, 0.65);
                line(0.07, 0.65, 0.07, 0.35);
                if matches!(icon, Icon::Muted) {
                    line(0.7, 0.34, 0.95, 0.66);
                    line(0.7, 0.66, 0.95, 0.34);
                } else {
                    line(0.7, 0.3, 0.8, 0.5);
                    line(0.8, 0.5, 0.7, 0.7);
                }
            }
            Icon::Help => {
                self.set_color(rgb, 1.0);
                // SAFETY: Ellipse data and the retained brush are valid for this draw call.
                unsafe {
                    self.d2d.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: Vector2 {
                                X: x + w * 0.5,
                                Y: y + h * 0.5,
                            },
                            radiusX: w * 0.46,
                            radiusY: h * 0.46,
                        },
                        &self.brush,
                        1.5,
                        None,
                    );
                }
                line(0.38, 0.33, 0.5, 0.25);
                line(0.5, 0.25, 0.64, 0.34);
                line(0.64, 0.34, 0.5, 0.52);
                line(0.5, 0.52, 0.5, 0.58);
                self.circle(x + 0.5 * w, y + 0.74 * h, 1.0, rgb, 1.0);
            }
            Icon::Globe => {
                self.outline_round(
                    Rect::new(x + w * 0.06, y + h * 0.06, x + w * 0.94, y + h * 0.94),
                    w * 0.44,
                    rgb,
                    1.5,
                );
                self.outline_round(
                    Rect::new(x + w * 0.31, y + h * 0.06, x + w * 0.69, y + h * 0.94),
                    w * 0.19,
                    rgb,
                    1.2,
                );
                line(0.08, 0.5, 0.92, 0.5);
            }
            Icon::Back | Icon::Forward => {
                let (tip, tail) = if matches!(icon, Icon::Back) {
                    (0.18, 0.78)
                } else {
                    (0.82, 0.22)
                };
                line(tip, 0.5, tail, 0.5);
                line(0.5, 0.18, tip, 0.5);
                line(tip, 0.5, 0.5, 0.82);
            }
            Icon::Reload => {
                line(0.84, 0.34, 0.65, 0.14);
                line(0.65, 0.14, 0.3, 0.14);
                line(0.3, 0.14, 0.12, 0.38);
                line(0.12, 0.38, 0.14, 0.68);
                line(0.14, 0.68, 0.4, 0.86);
                line(0.4, 0.86, 0.73, 0.82);
                line(0.73, 0.82, 0.9, 0.6);
                line(0.84, 0.08, 0.84, 0.34);
                line(0.84, 0.34, 0.57, 0.34);
            }
            Icon::Search => {
                self.outline_round(
                    Rect::new(x + w * 0.08, y + h * 0.08, x + w * 0.71, y + h * 0.71),
                    w * 0.315,
                    rgb,
                    1.7,
                );
                line(0.65, 0.65, 0.94, 0.94);
            }
            Icon::People => {
                self.outline_round(
                    Rect::new(x + w * 0.12, y + h * 0.08, x + w * 0.48, y + h * 0.44),
                    w * 0.18,
                    rgb,
                    1.5,
                );
                self.outline_round(
                    Rect::new(x + w * 0.53, y + h * 0.19, x + w * 0.82, y + h * 0.48),
                    w * 0.145,
                    rgb,
                    1.5,
                );
                line(0.04, 0.86, 0.08, 0.64);
                line(0.08, 0.64, 0.25, 0.55);
                line(0.25, 0.55, 0.45, 0.55);
                line(0.45, 0.55, 0.63, 0.69);
                line(0.63, 0.69, 0.65, 0.86);
                line(0.65, 0.86, 0.04, 0.86);
                line(0.67, 0.58, 0.83, 0.6);
                line(0.83, 0.6, 0.95, 0.83);
            }
            Icon::Live => {
                self.circle(x + w * 0.5, y + h * 0.5, w * 0.1, rgb, 1.0);
                for (edge, middle) in [(0.08, 0.0), (0.28, 0.2), (0.72, 0.8), (0.92, 1.0)] {
                    line(edge, 0.18, middle, 0.5);
                    line(middle, 0.5, edge, 0.82);
                }
            }
            Icon::Message => {
                self.outline_round(
                    Rect::new(x + w * 0.08, y + h * 0.1, x + w * 0.92, y + h * 0.72),
                    3.0,
                    rgb,
                    1.5,
                );
                line(0.22, 0.72, 0.22, 0.93);
                line(0.22, 0.93, 0.45, 0.72);
                line(0.26, 0.32, 0.72, 0.32);
                line(0.26, 0.49, 0.58, 0.49);
            }
            Icon::Upload => {
                line(0.5, 0.08, 0.5, 0.66);
                line(0.24, 0.33, 0.5, 0.08);
                line(0.5, 0.08, 0.76, 0.33);
                line(0.12, 0.59, 0.12, 0.88);
                line(0.12, 0.88, 0.88, 0.88);
                line(0.88, 0.88, 0.88, 0.59);
            }
            Icon::Profile => {
                self.outline_round(
                    Rect::new(x + w * 0.3, y + h * 0.06, x + w * 0.7, y + h * 0.46),
                    w * 0.2,
                    rgb,
                    1.5,
                );
                line(0.13, 0.9, 0.19, 0.68);
                line(0.19, 0.68, 0.37, 0.57);
                line(0.37, 0.57, 0.63, 0.57);
                line(0.63, 0.57, 0.81, 0.68);
                line(0.81, 0.68, 0.87, 0.9);
                line(0.87, 0.9, 0.13, 0.9);
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: The app drops MediaPlayer before Renderer, so its worker
        // threads no longer access this device; there is no open drawing batch.
        unsafe {
            self.d2d.SetTarget(None);
            self.target = None;
            self.back_buffer = None;
            self.immediate.ClearState();
            self.latency = None;
        }
    }
}

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.0,
        g: ((rgb >> 8) & 255) as f32 / 255.0,
        b: (rgb & 255) as f32 / 255.0,
        a,
    }
}

fn d2d_rect(rect: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn online_address_separates_origin_from_path_and_preserves_long_host_suffix() {
        let (origin, path) =
            address_lines("https://accounts.google.com/o/oauth2/v2/auth?state=secret#result");
        assert_eq!(origin, "https://accounts.google.com");
        assert_eq!(path, "/o/oauth2/v2/auth?…#…");
        assert!(!origin.contains("secret") && !path.contains("secret"));
        let hostile = format!(
            "https://www.tiktok.com.{}.example.invalid/login",
            "a".repeat(63)
        );
        let (origin, path) = address_lines(&hostile);
        assert!(origin.contains('…'));
        assert!(origin.ends_with(".example.invalid"));
        assert_eq!(path, "/login");
        assert_eq!(
            address_lines("about:blank"),
            ("about:blank".into(), String::new())
        );
    }

    #[test]
    fn search_navigation_highlight_requires_the_official_origin() {
        let view = |url: &str| crate::online::OnlineView::starting(OnlinePage::ForYou, url.into());
        assert!(is_online_search(&view(
            "https://www.tiktok.com/search?q=rust"
        )));
        assert!(!is_online_search(&view(
            "https://www.tiktok.com.evil.example/search?q=rust"
        )));
        assert!(!is_online_search(&view(
            "https://accounts.google.com/search"
        )));
        assert!(!is_online_search(&view("https://www.tiktok.com/foryou")));
    }
}
