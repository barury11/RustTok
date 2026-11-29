//! Direct3D 11 swap chain with custom Direct2D / DirectWrite UI.
//!
//! Media Foundation transfers first because it may clear outside its video
//! destination. One subsequent Direct2D batch restores the surrounding UI and
//! draws overlays without clearing the video. No decoded pixels pass through
//! CPU memory during ordinary playback.

pub mod photos;

use std::path::{Path, PathBuf};
use std::{borrow::Cow, collections::HashMap};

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

use crate::ui::{
    Layout, NativePanel, NativeSection, Rect, UiAction, UiSnapshot, format_count,
    format_playback_rate, format_time,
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
const MAX_DETAIL_ROWS: usize = 2048;
const MAX_DETAIL_SOURCE_BYTES: usize = 128 * 1024;
const DETAIL_LIMIT_NOTICE: &str = "Limit: dalszy tekst pominięto.";

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Font {
    Tiny,
    Small,
    Body,
    Medium,
    Heading,
    Caption,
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

struct DetailReflow {
    paragraphs: Vec<String>,
    width: u32,
    height: u32,
    input_limited: bool,
    rows: Vec<String>,
    row_sources: Vec<Option<usize>>,
}

struct CaptionLayout {
    text: String,
    width: u32,
    height: u32,
    measured_height: f32,
    layout: IDWriteTextLayout,
}

fn detail_text_layout(
    factory: &IDWriteFactory,
    format: &IDWriteTextFormat,
    text: &[u16],
    width: f32,
    height: f32,
) -> Result<IDWriteTextLayout> {
    // SAFETY: DirectWrite copies the complete UTF-16 slice. These are the same
    // font, alignment and wrap settings used to draw the native detail rows.
    unsafe {
        let layout = factory.CreateTextLayout(text, format, width, height)?;
        layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
        Ok(layout)
    }
}

/// Preserve the original text while grouping actual DirectWrite lines into the
/// available row height. DirectWrite chooses word/cluster boundaries, including
/// emergency breaks in long hashtags; no byte or character-count guess is used.
fn reflow_detail_paragraph(
    factory: &IDWriteFactory,
    format: &IDWriteTextFormat,
    text: &str,
    width: f32,
    height: f32,
    maximum_rows: usize,
) -> Result<(Vec<String>, bool)> {
    if text.is_empty() {
        return Ok((Vec::new(), true));
    }
    let invalid = || {
        Error::new(
            E_FAIL,
            "DirectWrite zwrócił nieprawidłowy układ szczegółów.",
        )
    };
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(invalid());
    }
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let layout = detail_text_layout(factory, format, &utf16, width, height)?;
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: Both layout and initialized metrics storage are live.
    unsafe { layout.GetMetrics(&mut metrics)? };
    if metrics.lineCount == 0 || metrics.lineCount as usize > utf16.len() + 1 {
        return Err(invalid());
    }
    let mut lines = vec![DWRITE_LINE_METRICS::default(); metrics.lineCount as usize];
    let mut count = 0;
    // SAFETY: GetMetrics supplies the exact line count for this immutable layout.
    unsafe { layout.GetLineMetrics(Some(&mut lines), &mut count)? };
    lines.truncate(count as usize);
    if lines.iter().map(|line| line.length as usize).sum::<usize>() != utf16.len()
        || lines
            .iter()
            .any(|line| !line.height.is_finite() || line.height <= 0.0)
    {
        return Err(invalid());
    }

    let mut rows = Vec::new();
    let mut position = 0;
    let mut line_index = 0;
    while position < utf16.len() && rows.len() < maximum_rows {
        let first_line = line_index;
        let mut end = position;
        let mut measured_height = 0.0;
        while let Some(line) = lines.get(line_index) {
            if line.length == 0 {
                break; // DirectWrite can report a final empty line after CRLF.
            }
            if measured_height + line.height > height {
                break;
            }
            measured_height += line.height;
            end += line.length as usize;
            line_index += 1;
        }
        if end <= position || end > utf16.len() {
            return Err(invalid());
        }
        loop {
            // Never split a CRLF sequence; conversion also rejects any boundary
            // inside a surrogate pair instead of silently replacing a character.
            if end < utf16.len() && utf16[end - 1] == 13 && utf16[end] == 10 {
                return Err(invalid());
            }
            let row = String::from_utf16(&utf16[position..end]).map_err(|_| invalid())?;
            let row_layout =
                detail_text_layout(factory, format, &utf16[position..end], width, height)?;
            let mut row_metrics = DWRITE_TEXT_METRICS::default();
            // SAFETY: Reflow the substring exactly as it will be drawn. A final
            // newline or contextual shaping can change its height at the cut.
            unsafe { row_layout.GetMetrics(&mut row_metrics)? };
            if row_metrics.height <= height && row_metrics.width <= width {
                rows.push(row);
                position = end;
                break;
            }
            if line_index <= first_line + 1 {
                return Err(invalid());
            }
            line_index -= 1;
            end -= lines[line_index].length as usize;
        }
    }
    Ok((rows, position == utf16.len()))
}

#[derive(Clone, Copy)]
enum Icon {
    Library,
    Bookmark,
    Add,
    Link,
    Up,
    Down,
    Left,
    Right,
    Photo,
    Play,
    Pause,
    Volume,
    Muted,
    Help,
    Globe,
    Reload,
    Search,
    Message,
    Profile,
    History,
    Fullscreen,
    ExitFullscreen,
    Settings,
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
    detail_reflow: Option<DetailReflow>,
    caption_layout: Option<CaptionLayout>,
    photo: Option<ID2D1Bitmap1>,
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
    /// Reuse one bounded reflow result. Playback notifications and changing only
    /// the scroll offset do not repeat DirectWrite work for unchanged text.
    pub fn detail_rows<'a>(
        &'a mut self,
        paragraphs: &[Cow<'_, str>],
        row: Rect,
    ) -> Result<&'a [String]> {
        let mut bytes = 0;
        let count = paragraphs
            .iter()
            .take(MAX_DETAIL_ROWS)
            .take_while(|paragraph| {
                if paragraph.len() > MAX_DETAIL_SOURCE_BYTES - bytes {
                    false
                } else {
                    bytes += paragraph.len();
                    true
                }
            })
            .count();
        let input_limited = count < paragraphs.len();
        let paragraphs = &paragraphs[..count];
        let width = row.width().to_bits();
        let height = row.height().to_bits();
        let cached = self.detail_reflow.as_ref().is_some_and(|cached| {
            cached.width == width
                && cached.height == height
                && cached.input_limited == input_limited
                && cached.paragraphs.len() == paragraphs.len()
                && cached
                    .paragraphs
                    .iter()
                    .zip(paragraphs)
                    .all(|(previous, current)| previous == current.as_ref())
        });
        if !cached {
            let mut rows = Vec::new();
            let mut row_sources = Vec::new();
            let mut limited = input_limited;
            for (source_index, paragraph) in paragraphs.iter().enumerate() {
                if paragraph.is_empty() {
                    continue;
                }
                let remaining = (MAX_DETAIL_ROWS - 1).saturating_sub(rows.len());
                if remaining == 0 {
                    limited = true;
                    break;
                }
                let (mut part, complete) = reflow_detail_paragraph(
                    &self.text_factory,
                    &self.formats[&Font::Body],
                    paragraph,
                    row.width(),
                    row.height(),
                    remaining,
                )?;
                row_sources.extend(std::iter::repeat_n(Some(source_index), part.len()));
                rows.append(&mut part);
                if !complete {
                    limited = true;
                    break;
                }
            }
            if limited {
                let (mut notice, complete) = reflow_detail_paragraph(
                    &self.text_factory,
                    &self.formats[&Font::Body],
                    DETAIL_LIMIT_NOTICE,
                    row.width(),
                    row.height(),
                    1,
                )?;
                if !complete {
                    return Err(Error::new(E_FAIL, "Panel szczegółów jest zbyt wąski."));
                }
                row_sources.extend(std::iter::repeat_n(None, notice.len()));
                rows.append(&mut notice);
            }
            self.detail_reflow = Some(DetailReflow {
                paragraphs: paragraphs.iter().map(|text| text.to_string()).collect(),
                width,
                height,
                input_limited,
                rows,
                row_sources,
            });
        }
        self.detail_reflow
            .as_ref()
            .map(|cached| cached.rows.as_slice())
            .ok_or_else(|| Error::new(E_FAIL, "Brak układu szczegółów."))
    }

    pub fn detail_row_sources(&self) -> &[Option<usize>] {
        self.detail_reflow
            .as_ref()
            .map_or(&[], |cache| cache.row_sources.as_slice())
    }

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
                (Font::Caption, 18.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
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
                detail_reflow: None,
                caption_layout: None,
                photo: None,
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

    pub fn clear_photo(&mut self) {
        self.photo = None;
    }

    /// Upload one decoded image, then release its CPU buffer on the caller.
    pub fn set_photo(&mut self, frame: &photos::BgraFrame) -> Result<()> {
        if frame.width == 0
            || frame.height == 0
            || frame.width > photos::MAX_PHOTO_EDGE
            || frame.height > photos::MAX_PHOTO_EDGE
            || frame.stride != frame.width * 4
            || frame.pixels.len() != frame.stride as usize * frame.height as usize
        {
            return Err(Error::new(E_FAIL, "Nieprawidłowy bufor zdjęcia."));
        }
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: core::mem::ManuallyDrop::new(None),
        };
        // SAFETY: Dimensions, stride and slice extent were checked above.
        // Direct2D copies the complete pixels before this method returns.
        self.photo = Some(unsafe {
            self.d2d.CreateBitmap(
                D2D_SIZE_U {
                    width: frame.width,
                    height: frame.height,
                },
                Some(frame.pixels.as_ptr().cast()),
                frame.stride,
                &properties,
            )?
        });
        Ok(())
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

    pub fn capture_pending(&self) -> bool {
        self.pending_capture.is_some()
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
        let layout = self.layout().with_view(view);
        // TransferVideoFrame can paint its border over the entire destination
        // surface. Drawing any surrounding UI before this call would erase it.
        if view.has_video
            && let Some(buffer) = &self.back_buffer
        {
            draw_video(buffer, self.video_rect())?;
        }
        // SAFETY: MF transfer has completed before D2D reuses the same surface.
        unsafe {
            self.d2d.BeginDraw();
            if !view.has_video {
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
        if view.has_video {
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
        self.text(
            &view.native.heading,
            Rect::new(l.player_area.left, 20.0, l.refresh.left - 18.0, 54.0),
            Font::Heading,
            TEXT,
            false,
            false,
        )?;
        self.text(
            &view.native.subtitle,
            Rect::new(l.player_area.left, 54.0, l.refresh.left - 18.0, 78.0),
            Font::Body,
            SECONDARY,
            false,
            false,
        )?;
        if view.native.can_refresh {
            self.icon_button(l.refresh, UiAction::RefreshFeed, Icon::Reload, false, view);
        } else {
            self.round(l.refresh, 10.0, PANEL, 1.0);
            self.icon(Icon::Reload, l.refresh.inset(11.0), MUTED);
        }
        self.icon_button(
            l.fullscreen,
            UiAction::ToggleFullscreen,
            if view.is_fullscreen {
                Icon::ExitFullscreen
            } else {
                Icon::Fullscreen
            },
            view.is_fullscreen,
            view,
        );
        self.icon_button(
            l.settings,
            UiAction::PlaybackSettings,
            Icon::Settings,
            false,
            view,
        );
        self.text_button(
            l.capabilities,
            UiAction::ShowCapabilities,
            "Możliwości",
            false,
            view,
        )?;
        self.text_button(
            l.library_search,
            UiAction::SearchLibrary,
            "Szukaj w bibliotece",
            false,
            view,
        )?;
        if view.native.local_view && !view.native.local_query.is_empty() {
            self.text_button(
                l.clear_library_search,
                UiAction::ClearLibrarySearch,
                "×",
                false,
                view,
            )?;
        }
        if view.native.can_remove_local {
            self.text_button(
                l.remove_local,
                UiAction::RemoveLocal,
                "Usuń z biblioteki",
                false,
                view,
            )?;
        }
        if view.native.can_clear_history {
            self.text_button(
                l.clear_history,
                UiAction::ClearHistory,
                "Wyczyść historię",
                false,
                view,
            )?;
        }
        if view.photo.is_some() {
            self.draw_photo(l, view)?;
        } else if view.has_video {
            self.draw_player(l, view)?;
        } else if view.is_loading {
            self.draw_loading(l)?;
            if view.native.has_post {
                self.draw_post_navigation(l, view)?;
            }
        } else if view.native.has_post {
            self.draw_unavailable(l, view)?;
            self.draw_post_navigation(l, view)?;
        } else {
            self.draw_empty(l, view)?;
        }
        self.draw_details(l, view)?;
        self.draw_status(l, view)
    }

    fn draw_status(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        self.circle(
            17.0,
            l.height - 18.0,
            3.0,
            if self.software { CORAL } else { CYAN },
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
            if self.software {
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
        )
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
                "TIKTOK, PO TWOJEMU",
                Rect::new(24.0, 65.0, 214.0, 84.0),
                Font::Tiny,
                MUTED,
                false,
                false,
            )?;
        }
        for (rect, action, icon, label, section) in [
            (
                l.discover,
                UiAction::Discover,
                Icon::Globe,
                "Odkrywaj",
                NativeSection::Discover,
            ),
            (
                l.search,
                UiAction::Search,
                Icon::Search,
                "Szukaj na TikToku",
                NativeSection::Search,
            ),
            (
                l.profile,
                UiAction::OpenProfile,
                Icon::Profile,
                "Profil",
                NativeSection::Profile,
            ),
            (
                l.all,
                UiAction::ShowLibrary,
                Icon::Library,
                "Biblioteka",
                NativeSection::Library,
            ),
            (
                l.bookmarks,
                UiAction::ShowBookmarks,
                Icon::Bookmark,
                "Zapisane",
                NativeSection::Bookmarks,
            ),
            (
                l.history,
                UiAction::ShowHistory,
                Icon::History,
                "Historia",
                NativeSection::History,
            ),
        ] {
            self.nav_button(
                rect,
                action,
                icon,
                label,
                view.native.section == section,
                l.compact,
                view,
            )?;
        }
        let list_heading_top = l.history.bottom + 12.0;
        if !l.compact && l.account.top > list_heading_top + 44.0 {
            self.text(
                if view.native.section == NativeSection::History {
                    "OSTATNIO OGLĄDANE"
                } else {
                    "POSTY"
                },
                Rect::new(24.0, list_heading_top, 170.0, list_heading_top + 24.0),
                Font::Tiny,
                MUTED,
                false,
                false,
            )?;
            self.text(
                &view.total_items.to_string(),
                Rect::new(177.0, list_heading_top, 204.0, list_heading_top + 24.0),
                Font::Tiny,
                MUTED,
                true,
                false,
            )?;
            if view.entries.is_empty() && l.account.top > list_heading_top + 90.0 {
                self.text(
                    "Tutaj pojawią się filmy\nz tego widoku.",
                    Rect::new(
                        25.0,
                        list_heading_top + 32.0,
                        202.0,
                        list_heading_top + 74.0,
                    ),
                    Font::Small,
                    MUTED,
                    false,
                    true,
                )?;
            }
            for (index, row) in l.rows.iter().enumerate() {
                let Some(entry) = view.entries.get(index) else {
                    break;
                };
                let action = UiAction::Select(index);
                let active = view.current_index == Some(index);
                if active || view.hovered == Some(action) {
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
                    if entry.is_photo {
                        Icon::Photo
                    } else {
                        Icon::Play
                    },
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
                let subtitle = if entry.resume_label.is_empty() {
                    author.to_owned()
                } else {
                    format!("{} • {author}", entry.resume_label)
                };
                self.text(
                    &subtitle,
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
            let count = view.entries.len().min(l.rows.len());
            if view.total_items > count && count > 0 {
                let first = l.rows.first().expect("visible rows checked");
                let last = &l.rows[count - 1];
                let track = Rect::new(
                    l.sidebar.right - 9.0,
                    first.top,
                    l.sidebar.right - 6.0,
                    last.bottom,
                );
                let height = (track.height() * count as f32 / view.total_items as f32)
                    .max(24.0)
                    .min(track.height());
                let max_start = view.total_items - count;
                let offset = view.list_offset.min(max_start) as f32 / max_start as f32;
                let top = track.top + (track.height() - height) * offset;
                self.round(track, 1.5, PANEL, 1.0);
                self.round(
                    Rect::new(track.left, top, track.right, top + height),
                    1.5,
                    MUTED,
                    1.0,
                );
            }
        }
        self.nav_button(
            l.account,
            UiAction::Account,
            Icon::Profile,
            "Konto",
            false,
            l.compact,
            view,
        )?;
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

    fn draw_details(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        let Some(panel) = l.details else {
            return Ok(());
        };
        self.round(panel, 12.0, PANEL, 1.0);
        if view.native.panel == NativePanel::Replies {
            self.text_button(
                l.detail_author,
                UiAction::BackToComments,
                "← Komentarze",
                false,
                view,
            )?;
        } else {
            let author = if view.author.is_empty() {
                "Informacje o filmie"
            } else {
                &view.author
            };
            if view.native.has_post && view.hovered == Some(UiAction::OpenProfile) {
                self.round(l.detail_author, 6.0, PANEL_HOVER, 1.0);
            }
            self.icon(
                Icon::Profile,
                Rect::new(
                    panel.left + 18.0,
                    panel.top + 17.0,
                    panel.left + 38.0,
                    panel.top + 37.0,
                ),
                CYAN,
            );
            self.text(
                author,
                Rect::new(
                    panel.left + 48.0,
                    panel.top + 12.0,
                    panel.right - 16.0,
                    panel.top + 44.0,
                ),
                Font::Medium,
                TEXT,
                false,
                false,
            )?;
        }
        for (index, (action, label, state)) in [
            (UiAction::ShowDetails, "Opis", NativePanel::Details),
            (UiAction::ShowComments, "Komentarze", NativePanel::Comments),
            (
                UiAction::ShowCapabilities,
                "Funkcje",
                NativePanel::Capabilities,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = l.detail_tabs[index];
            let enabled = action != UiAction::ShowComments || view.native.has_post;
            let selected = view.native.panel == state
                || (state == NativePanel::Comments && view.native.panel == NativePanel::Replies);
            if enabled && (selected || view.hovered == Some(action)) {
                self.round(
                    rect,
                    5.0,
                    if selected { 0x243331 } else { PANEL_HOVER },
                    1.0,
                );
            }
            self.text(
                label,
                rect,
                Font::Small,
                if !enabled {
                    MUTED
                } else if selected {
                    CYAN
                } else {
                    SECONDARY
                },
                true,
                false,
            )?;
            if enabled && action != UiAction::ShowCapabilities {
                self.focus(rect, action, view);
            }
        }
        let stat_width = (panel.width() - 32.0) * 0.5;
        for (index, (label, value)) in [
            ("Polubienia", view.native.likes),
            ("Wyświetlenia", view.native.views),
            ("Komentarze", view.native.comments),
            ("Zapisy", view.native.saves),
        ]
        .into_iter()
        .enumerate()
        {
            let left = panel.left + 16.0 + (index % 2) as f32 * stat_width;
            let top = panel.top + 98.0 + (index / 2) as f32 * 34.0;
            self.text(
                label,
                Rect::new(left, top, left + stat_width - 8.0, top + 14.0),
                Font::Tiny,
                MUTED,
                false,
                false,
            )?;
            self.text(
                &format_count(value),
                Rect::new(left, top + 13.0, left + stat_width - 8.0, top + 32.0),
                Font::Medium,
                if value.is_some() { TEXT } else { MUTED },
                false,
                false,
            )?;
        }
        self.line(
            panel.left + 16.0,
            panel.top + 172.0,
            panel.right - 16.0,
            panel.top + 172.0,
            LINE,
            1.0,
        );
        let title = if view.native.detail_title.is_empty() {
            match view.native.panel {
                NativePanel::Details => "Opis filmu",
                NativePanel::Comments => "Komentarze",
                NativePanel::Replies => "Odpowiedzi",
                NativePanel::Capabilities => "Możliwości źródła",
            }
        } else {
            &view.native.detail_title
        };
        self.icon(
            match view.native.panel {
                NativePanel::Comments | NativePanel::Replies => Icon::Message,
                NativePanel::Details => Icon::Link,
                NativePanel::Capabilities => Icon::Help,
            },
            Rect::new(
                panel.left + 17.0,
                panel.top + 181.0,
                panel.left + 31.0,
                panel.top + 195.0,
            ),
            SECONDARY,
        );
        self.text(
            title,
            Rect::new(
                panel.left + 40.0,
                panel.top + 177.0,
                panel.right - 16.0,
                panel.top + 198.0,
            ),
            Font::Small,
            SECONDARY,
            false,
            false,
        )?;
        let offset = l.detail_offset(view);
        for (visible_row, (row, line)) in l
            .detail_rows
            .iter()
            .zip(view.native.detail_lines.iter().skip(offset))
            .enumerate()
        {
            // These complete fragments were measured for this exact row. Do
            // not apply the generic label limit and lose part of the source.
            let index = offset + visible_row;
            if view.native.panel == NativePanel::Comments
                && view
                    .native
                    .detail_reply_links
                    .get(index)
                    .is_some_and(Option::is_some)
            {
                let action = UiAction::OpenReplies(index);
                self.round(
                    *row,
                    6.0,
                    if view.hovered == Some(action) {
                        PANEL_HOVER
                    } else {
                        0x243331
                    },
                    1.0,
                );
                self.cached_text(line, *row, Font::Body, CYAN, false, true)?;
                self.focus(*row, action, view);
            } else {
                self.cached_text(line, *row, Font::Body, SECONDARY, false, true)?;
            }
        }
        if view.native.detail_lines.is_empty()
            && let Some(row) = l.detail_rows.first()
        {
            self.text(
                "Brak dostępnych danych.",
                *row,
                Font::Body,
                MUTED,
                false,
                true,
            )?;
        }
        for (rect, action, icon, enabled) in [
            (l.details_up, UiAction::DetailsUp, Icon::Up, offset > 0),
            (
                l.details_down,
                UiAction::DetailsDown,
                Icon::Down,
                offset + l.detail_rows.len() < view.native.detail_lines.len(),
            ),
        ] {
            if enabled {
                self.icon_button(rect, action, icon, false, view);
            } else {
                self.icon(icon, rect.inset(8.0), MUTED);
            }
        }
        if view.native.panel == NativePanel::Replies && view.native.can_more_replies {
            self.text_button(
                l.copy_link,
                UiAction::MoreReplies,
                "Więcej odpowiedzi",
                false,
                view,
            )?;
        } else if view.native.panel == NativePanel::Comments && view.native.can_more_comments {
            self.text_button(
                l.copy_link,
                UiAction::MoreComments,
                "Więcej komentarzy",
                false,
                view,
            )?;
        } else if view.native.can_copy_link {
            self.text_button(l.copy_link, UiAction::CopyLink, "Kopiuj link", false, view)?;
        } else {
            self.text("Brak linku", l.copy_link, Font::Small, MUTED, true, false)?;
        }
        Ok(())
    }

    fn draw_unavailable(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        self.round(l.video, 10.0, PANEL, 1.0);
        self.outline_round(l.video, 10.0, LINE, 1.0);
        let cx = (l.video.left + l.video.right) * 0.5;
        let cy = (l.video.top + l.video.bottom) * 0.5;
        self.icon(
            Icon::Link,
            Rect::new(cx - 16.0, cy - 58.0, cx + 16.0, cy - 26.0),
            SECONDARY,
        );
        self.text(
            if view.photo.is_some() {
                "Zdjęcie niedostępne"
            } else {
                "Film niedostępny"
            },
            Rect::new(
                l.video.left + 12.0,
                cy - 10.0,
                l.video.right - 12.0,
                cy + 34.0,
            ),
            Font::Medium,
            TEXT,
            true,
            true,
        )?;
        self.text(
            "Opis pozostaje dostępny",
            Rect::new(
                l.video.left + 12.0,
                cy + 36.0,
                l.video.right - 12.0,
                cy + 84.0,
            ),
            Font::Small,
            MUTED,
            true,
            true,
        )
    }

    fn draw_post_navigation(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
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
                "Zapisz lokalnie"
            },
            Rect::new(
                l.bookmark.left - 14.0,
                l.bookmark.bottom + 6.0,
                l.bookmark.right + 14.0,
                l.bookmark.bottom + 25.0,
            ),
            Font::Tiny,
            if view.bookmarked { CORAL } else { MUTED },
            true,
            false,
        )
    }

    fn draw_loading(&mut self, l: &Layout) -> Result<()> {
        self.round(l.video, 10.0, PANEL, 1.0);
        let cx = (l.video.left + l.video.right) * 0.5;
        let cy = (l.video.top + l.video.bottom) * 0.5;
        self.icon(
            Icon::Play,
            Rect::new(cx - 14.0, cy - 38.0, cx + 14.0, cy - 10.0),
            CYAN,
        );
        self.text(
            "Wczytywanie…",
            Rect::new(
                l.video.left + 12.0,
                cy + 10.0,
                l.video.right - 12.0,
                cy + 46.0,
            ),
            Font::Medium,
            SECONDARY,
            true,
            true,
        )
    }

    fn draw_empty(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        let center = (l.player_area.left + l.player_area.right) * 0.5;
        let middle = l.video.top + l.video.height() * 0.5;
        let card = Rect::new(center - 30.0, middle - 130.0, center + 30.0, middle - 42.0);
        self.round(
            Rect::new(
                card.left + 10.0,
                card.top + 6.0,
                card.right + 10.0,
                card.bottom + 6.0,
            ),
            10.0,
            0x35212b,
            1.0,
        );
        self.round(
            Rect::new(
                card.left - 10.0,
                card.top - 5.0,
                card.right - 10.0,
                card.bottom - 5.0,
            ),
            10.0,
            0x173b3a,
            1.0,
        );
        self.round(card, 10.0, PANEL, 1.0);
        self.outline_round(card, 10.0, LINE, 1.0);
        self.icon(
            Icon::Play,
            Rect::new(
                center - 12.0,
                card.top + 27.0,
                center + 14.0,
                card.top + 53.0,
            ),
            CYAN,
        );
        let title = if view.native.local_view && !view.native.local_query.is_empty() {
            "Brak wyników w bibliotece"
        } else if view.native.section == NativeSection::History {
            "Historia jest pusta"
        } else if view.native.section == NativeSection::Bookmarks {
            "Brak zapisanych filmów"
        } else if view.native.section == NativeSection::Library {
            "Dodaj pierwszy film"
        } else {
            "Brak filmów w tym widoku"
        };
        self.text(
            title,
            Rect::new(
                l.player_area.left,
                middle - 20.0,
                l.player_area.right,
                middle + 16.0,
            ),
            Font::Heading,
            TEXT,
            true,
            false,
        )?;
        self.text(
            if view.native.local_view && !view.native.local_query.is_empty() {
                "Zmień zapytanie lub usuń filtr przyciskiem ×."
            } else if view.native.section == NativeSection::History {
                "Pojawią się tutaj faktycznie obejrzane posty."
            } else {
                "Wklej link albo otwórz plik z dysku."
            },
            Rect::new(
                l.player_area.left,
                middle + 18.0,
                l.player_area.right,
                middle + 48.0,
            ),
            Font::Small,
            SECONDARY,
            true,
            false,
        )?;
        self.text_button(l.empty_open, UiAction::OpenFile, "Otwórz plik", true, view)?;
        self.text_button(
            l.empty_import,
            UiAction::ImportUrl,
            "Wklej link",
            false,
            view,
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
        if !view.captions_enabled && !view.caption.is_empty() && l.video.width() > 180.0 {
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
        self.draw_timed_caption(l.video, &view.timed_caption)?;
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
        self.draw_post_navigation(l, view)?;
        self.draw_media_controls(l, view)
    }

    fn draw_timed_caption(&mut self, video: Rect, text: &str) -> Result<()> {
        if text.is_empty() || video.width() < 100.0 || video.height() < 90.0 {
            return Ok(());
        }
        let width = (video.width() - 40.0).max(1.0);
        let height = (video.height() * 0.30).clamp(48.0, 144.0);
        if self.caption_layout.as_ref().is_none_or(|cached| {
            cached.text != text
                || cached.width != width.to_bits()
                || cached.height != height.to_bits()
        }) {
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let format = &self.formats[&Font::Caption];
            // SAFETY: DirectWrite copies this bounded plain-text slice. The
            // sole retained layout is replaced only on text/size changes.
            let (layout, measured_height) = unsafe {
                let layout = self
                    .text_factory
                    .CreateTextLayout(&utf16, format, width, height)?;
                layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
                layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let sign = self.text_factory.CreateEllipsisTrimmingSign(format)?;
                layout.SetTrimming(&trimming, &sign)?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut metrics)?;
                (layout, metrics.height.min(height).max(1.0))
            };
            self.caption_layout = Some(CaptionLayout {
                text: text.into(),
                width: width.to_bits(),
                height: height.to_bits(),
                measured_height,
                layout,
            });
        }
        let cached = self
            .caption_layout
            .as_ref()
            .expect("caption layout created");
        let bottom = video.bottom - 14.0;
        let top = bottom - cached.measured_height - 16.0;
        self.round(
            Rect::new(video.left + 12.0, top, video.right - 12.0, bottom),
            5.0,
            0x000000,
            0.82,
        );
        self.set_color(TEXT, 1.0);
        // SAFETY: Both the one-entry layout cache and brush are live on this
        // renderer's thread; drawing occurs inside the existing D2D batch.
        unsafe {
            self.d2d.DrawTextLayout(
                Vector2 {
                    X: video.left + 20.0,
                    Y: top + 8.0,
                },
                &cached.layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        Ok(())
    }

    fn draw_media_controls(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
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
                l.playback_rate.left - 8.0,
                l.playback.bottom,
            ),
            Font::Small,
            SECONDARY,
            false,
            false,
        )?;
        self.text_button(
            l.playback_rate,
            UiAction::CyclePlaybackRate,
            format_playback_rate(view.playback_rate),
            false,
            view,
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

    fn draw_photo(&mut self, l: &Layout, view: &UiSnapshot) -> Result<()> {
        let Some(photo) = &view.photo else {
            return Ok(());
        };
        if photo.ready {
            if let Some(bitmap) = &self.photo {
                self.fill(l.video, 0x070809, 1.0);
                // SAFETY: The retained bitmap belongs to this live D2D device.
                let size = unsafe { bitmap.GetSize() };
                let scale = (l.video.width() / size.width).min(l.video.height() / size.height);
                let width = size.width * scale;
                let height = size.height * scale;
                let left = l.video.left + (l.video.width() - width) * 0.5;
                let top = l.video.top + (l.video.height() - height) * 0.5;
                let destination = D2D_RECT_F {
                    left,
                    top,
                    right: left + width,
                    bottom: top + height,
                };
                // SAFETY: An open draw batch owns the target. The destination
                // preserves aspect ratio and contains no borrowed pixel memory.
                unsafe {
                    self.d2d.DrawBitmap(
                        bitmap,
                        Some(&destination),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }
                self.outline_round(l.video, 2.0, LINE, 1.0);
            }
        } else if view.is_loading {
            self.draw_loading(l)?;
        } else {
            self.draw_unavailable(l, view)?;
        }
        self.draw_post_navigation(l, view)?;
        for (rect, action, icon, enabled) in [
            (
                l.photo_previous,
                UiAction::PhotoPrevious,
                Icon::Left,
                photo.index > 0,
            ),
            (
                l.photo_next,
                UiAction::PhotoNext,
                Icon::Right,
                photo.index + 1 < photo.count,
            ),
        ] {
            if enabled {
                self.icon_button(rect, action, icon, false, view);
            } else {
                self.round(rect, 10.0, PANEL, 1.0);
                self.icon(icon, rect.inset(12.0), MUTED);
            }
        }
        let label = if photo.count == 0 {
            "Zdjęcia…".into()
        } else {
            format!("{} / {}", photo.index + 1, photo.count)
        };
        self.text(&label, l.photo_counter, Font::Medium, TEXT, true, false)?;
        self.text(
            "← / →  zdjęcia",
            Rect::new(
                l.photo_previous.left,
                l.photo_previous.bottom + 2.0,
                l.photo_next.right,
                l.photo_next.bottom + 15.0,
            ),
            Font::Tiny,
            MUTED,
            true,
            false,
        )?;
        if view.has_audio {
            self.draw_media_controls(l, view)?;
        } else {
            self.text(
                if view.audio_status.is_empty() {
                    "Brak dostępnego dźwięku"
                } else {
                    &view.audio_status
                },
                Rect::new(
                    l.progress.left,
                    l.progress.top,
                    l.progress.right,
                    l.playback.bottom,
                ),
                Font::Small,
                SECONDARY,
                false,
                true,
            )?;
        }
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
        // Generic labels remain bounded. Prepared detail rows use cached_text
        // directly because the reflow cache already bounds their complete input.
        let text: String = text.chars().take(4096).collect();
        self.cached_text(&text, rect, font, rgb, centered, wrap)
    }

    #[allow(clippy::too_many_arguments)]
    fn cached_text(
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
        let key = TextKey {
            text: text.into(),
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
                    DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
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
            Icon::Settings => {
                for (cy, cx) in [(0.18, 0.35), (0.5, 0.67), (0.82, 0.42)] {
                    line(0.08, cy, cx - 0.1, cy);
                    line(cx + 0.1, cy, 0.92, cy);
                    self.outline_round(
                        Rect::new(
                            x + (cx - 0.1) * w,
                            y + (cy - 0.1) * h,
                            x + (cx + 0.1) * w,
                            y + (cy + 0.1) * h,
                        ),
                        2.0,
                        rgb,
                        1.6,
                    );
                }
            }
            Icon::Fullscreen | Icon::ExitFullscreen => {
                for (cx, cy, dx, dy) in [
                    (0.12, 0.12, 1.0, 1.0),
                    (0.88, 0.12, -1.0, 1.0),
                    (0.12, 0.88, 1.0, -1.0),
                    (0.88, 0.88, -1.0, -1.0),
                ] {
                    let (cx, cy, dx, dy) = if matches!(icon, Icon::ExitFullscreen) {
                        (cx + dx * 0.25, cy + dy * 0.25, -dx, -dy)
                    } else {
                        (cx, cy, dx, dy)
                    };
                    line(cx, cy, cx + dx * 0.25, cy);
                    line(cx, cy, cx, cy + dy * 0.25);
                }
            }
            Icon::History => {
                self.outline_round(
                    Rect::new(x + w * 0.06, y + h * 0.06, x + w * 0.94, y + h * 0.94),
                    w * 0.44,
                    rgb,
                    1.5,
                );
                line(0.5, 0.25, 0.5, 0.52);
                line(0.5, 0.52, 0.73, 0.66);
            }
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
            Icon::Left => {
                line(0.67, 0.12, 0.3, 0.5);
                line(0.3, 0.5, 0.67, 0.88);
            }
            Icon::Right => {
                line(0.33, 0.12, 0.7, 0.5);
                line(0.7, 0.5, 0.33, 0.88);
            }
            Icon::Photo => {
                self.outline_round(
                    Rect::new(x + w * 0.06, y + h * 0.12, x + w * 0.94, y + h * 0.88),
                    2.0,
                    rgb,
                    1.4,
                );
                self.circle(x + w * 0.70, y + h * 0.32, w * 0.08, rgb, 1.0);
                line(0.12, 0.78, 0.38, 0.42);
                line(0.38, 0.42, 0.61, 0.74);
                line(0.61, 0.74, 0.78, 0.57);
                line(0.78, 0.57, 0.92, 0.80);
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
mod detail_reflow_tests {
    use super::*;

    #[test]
    fn measured_detail_rows_preserve_unicode_and_fit_the_real_panel() -> Result<()> {
        // SAFETY: DirectWrite does not need a window or GPU for text layout; all
        // returned COM interfaces remain owned by this test until it completes.
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        // SAFETY: The live factory owns the created format; all strings are
        // static UTF-16 literals and no borrowed output pointer is retained.
        let format = unsafe {
            factory.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0,
                w!("pl-PL"),
            )?
        };
        let caption = "#60daysin #undercover #realitytv #storytime #foryoupage";
        let notice = "Publiczny zestaw filmów TikToka; bez personalizacji konta. Kolejna partia nie jest udostępniona w tej odpowiedzi.";
        let samples = [
            caption.to_owned(),
            notice.to_owned(),
            format!("#{}", "WWWWW".repeat(80)),
            "\r\nZażółć gęślą jaźń. 漢字かな交じり文 👩🏽‍💻 👨‍👩‍👧‍👦 e\u{301} 🧑🏿‍🚀\r\n\r\n  A\tB\r\n"
                .repeat(12),
        ];
        for width in [220.0, 264.0] {
            for source in &samples {
                let (rows, complete) = reflow_detail_paragraph(
                    &factory,
                    &format,
                    source,
                    width,
                    42.0,
                    MAX_DETAIL_ROWS - 1,
                )?;
                assert!(complete);
                assert_eq!(
                    rows.concat(),
                    *source,
                    "all characters and whitespace survive"
                );
                for pair in rows.windows(2) {
                    assert!(!(pair[0].ends_with('\r') && pair[1].starts_with('\n')));
                }
                for row in &rows {
                    let layout = detail_text_layout(
                        &factory,
                        &format,
                        &row.encode_utf16().collect::<Vec<_>>(),
                        width,
                        42.0,
                    )?;
                    let mut metrics = DWRITE_TEXT_METRICS::default();
                    // SAFETY: The initialized metrics output belongs to this call.
                    unsafe { layout.GetMetrics(&mut metrics)? };
                    assert!(metrics.width <= width && metrics.height <= 42.0);
                }
                for word in ["#foryoupage", "konta"] {
                    if source.contains(word) {
                        assert!(
                            rows.iter().any(|row| row.contains(word)),
                            "keep short words intact"
                        );
                    }
                }
            }
        }
        let long_source = format!("#{}", "W".repeat(1024));
        let (limited, complete) =
            reflow_detail_paragraph(&factory, &format, &long_source, 220.0, 42.0, 2)?;
        assert!(!complete);
        assert_eq!(limited.len(), 2);
        assert!(
            long_source.starts_with(&limited.concat()),
            "a limit keeps complete measured rows"
        );
        Ok(())
    }
}
