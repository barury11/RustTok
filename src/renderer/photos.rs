//! Worker-owned Windows Imaging Component decoding for static photo carousels.
//!
//! The UI receives only an owned, bounded PBGRA buffer, uploads it once, and
//! keeps a GPU bitmap. No WIC interface or borrowed encoded memory crosses the
//! worker boundary. JPEG/PNG use Windows codecs; WebP needs an installed codec.

use std::{marker::PhantomData, ptr, rc::Rc};
use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, E_OUTOFMEMORY, RPC_E_CHANGED_MODE},
        Graphics::Imaging::*,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
            StructuredStorage::{PROPVARIANT, PropVariantClear, PropVariantToUInt32},
        },
    },
    core::{Error, Interface, Result, w},
};

pub const MAX_PHOTO_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_PHOTO_PIXELS: u64 = 16 * 1024 * 1024;
pub const MAX_PHOTO_EDGE: u32 = 2048;

/// Top-down 32-bit premultiplied BGRA, ready for a Direct2D bitmap upload.
/// `stride == width * 4` and `pixels.len() == stride * height` after decoding.
#[derive(Debug)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: Vec<u8>,
}

pub struct PhotoDecoder {
    // Fields drop in declaration order: all COM interfaces before apartment.
    factory: IWICImagingFactory,
    _apartment: ComApartment,
}

struct ComApartment {
    uninitialize: bool,
    _same_thread: PhantomData<Rc<()>>,
}

impl ComApartment {
    fn new() -> Result<Self> {
        // SAFETY: Each successful initialization is balanced on this thread by
        // Drop. An existing STA is also usable, without taking its COM lifetime.
        let status = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if status != RPC_E_CHANGED_MODE {
            status.ok()?;
        }
        Ok(Self {
            uninitialize: status.is_ok(),
            _same_thread: PhantomData,
        })
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: This guard is !Send/!Sync and owns exactly one successful
            // CoInitializeEx. PhotoDecoder drops its factory before this guard.
            unsafe { CoUninitialize() };
        }
    }
}

impl PhotoDecoder {
    pub fn new() -> Result<Self> {
        let apartment = ComApartment::new()?;
        // SAFETY: This thread is COM initialized; the factory is retained only
        // in this !Send/!Sync decoder and dies before the apartment guard.
        let factory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        Ok(Self {
            factory,
            _apartment: apartment,
        })
    }

    pub fn decode(&self, bytes: &[u8]) -> Result<BgraFrame> {
        if bytes.is_empty() || bytes.len() > MAX_PHOTO_BYTES {
            return Err(invalid("Zdjęcie przekracza limit 12 MiB lub jest puste."));
        }
        if !supported_header(bytes) {
            return Err(invalid("Odpowiedź nie zawiera zdjęcia JPEG, PNG ani WebP."));
        }
        // SAFETY: WIC's memory stream borrows bytes for this synchronous call.
        // All dependent COM objects are locals and drop before bytes can cease
        // to exist; only the fully copied owned pixels leave this function.
        unsafe {
            let stream = self.factory.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let decoder = self
                .factory
                .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(|error| {
                    Error::new(
                        error.code(),
                        "Windows nie rozpoznał zdjęcia. WebP wymaga zainstalowanego kodeka WIC.",
                    )
                })?;
            let format = decoder.GetContainerFormat()?;
            if ![
                GUID_ContainerFormatJpeg,
                GUID_ContainerFormatPng,
                GUID_ContainerFormatWebp,
            ]
            .contains(&format)
                || decoder.GetFrameCount()? != 1
            {
                return Err(invalid(
                    "Obsługiwane są statyczne zdjęcia JPEG, PNG i WebP.",
                ));
            }
            let frame = decoder.GetFrame(0)?;
            let mut width = 0;
            let mut height = 0;
            frame.GetSize(&mut width, &mut height)?;
            validate_dimensions(width, height)?;
            let mut source: IWICBitmapSource = frame.cast()?;
            let transform = exif_transform(read_orientation(&frame));
            if transform != WICBitmapTransformRotate0 {
                let rotated = self.factory.CreateBitmapFlipRotator()?;
                rotated.Initialize(&source, transform)?;
                source = rotated.cast()?;
                source.GetSize(&mut width, &mut height)?;
                validate_dimensions(width, height)?;
            }
            let largest = width.max(height);
            if largest > MAX_PHOTO_EDGE {
                width = ((u64::from(width) * u64::from(MAX_PHOTO_EDGE)) / u64::from(largest)).max(1)
                    as u32;
                height = ((u64::from(height) * u64::from(MAX_PHOTO_EDGE)) / u64::from(largest))
                    .max(1) as u32;
                let scaled = self.factory.CreateBitmapScaler()?;
                scaled.Initialize(&source, width, height, WICBitmapInterpolationModeFant)?;
                source = scaled.cast()?;
            }
            let converted = self.factory.CreateFormatConverter()?;
            converted.Initialize(
                &source,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let stride = width * 4;
            let length = stride as usize * height as usize;
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(length)
                .map_err(|_| Error::new(E_OUTOFMEMORY, "Brak pamięci na zdekodowanie zdjęcia."))?;
            pixels.resize(length, 0);
            converted.CopyPixels(ptr::null(), stride, &mut pixels)?;
            Ok(BgraFrame {
                width,
                height,
                stride,
                pixels,
            })
        }
    }
}

fn supported_header(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8, 0xff])
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
}

fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PHOTO_PIXELS {
        Err(invalid(
            "Zdjęcie przekracza limit 16 megapikseli lub ma nieprawidłowy rozmiar.",
        ))
    } else {
        Ok(())
    }
}

fn read_orientation(frame: &IWICBitmapFrameDecode) -> u32 {
    // SAFETY: The decoder frame is live on its creating COM thread. Each
    // initialized PROPVARIANT is cleared even when an optional query fails.
    unsafe {
        let Ok(reader) = frame.GetMetadataQueryReader() else {
            return 1;
        };
        for query in [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")] {
            let mut value = PROPVARIANT::default();
            let result = reader
                .GetMetadataByName(query, &mut value)
                .and_then(|()| PropVariantToUInt32(&value));
            let _ = PropVariantClear(&mut value);
            if let Ok(orientation @ 1..=8) = result {
                return orientation;
            }
        }
    }
    1
}

fn exif_transform(orientation: u32) -> WICBitmapTransformOptions {
    // IWICBitmapFlipRotator applies a flip BEFORE the clockwise rotation.
    match orientation {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        5 => WICBitmapTransformOptions(
            WICBitmapTransformFlipHorizontal.0 | WICBitmapTransformRotate270.0,
        ),
        6 => WICBitmapTransformRotate90,
        7 => WICBitmapTransformOptions(
            WICBitmapTransformFlipHorizontal.0 | WICBitmapTransformRotate90.0,
        ),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    }
}

fn invalid(message: &str) -> Error {
    Error::new(E_INVALIDARG, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wic_preserves_alpha_orients_jpeg_and_rejects_oversized_images() {
        let decoder = PhotoDecoder::new().unwrap();
        let png = include_bytes!("../../tests/fixtures/photos/alpha.png");
        let frame = decoder.decode(png).unwrap();
        assert_eq!((frame.width, frame.height, frame.stride), (2, 1, 8));
        assert_eq!(frame.pixels, [0, 0, 128, 128, 0, 255, 0, 255]);

        // Original quadrants: red, green / blue, yellow. This synthetic JPEG
        // has an explicit big-endian IFD0 orientation entry, changed per case.
        let jpeg = include_bytes!("../../tests/fixtures/photos/orientation.jpg");
        let entry = [1, 18, 0, 3, 0, 0, 0, 1, 0, 1, 0, 0];
        let position = jpeg
            .windows(entry.len())
            .position(|part| part == entry)
            .unwrap();
        let expected = [
            [0, 1, 2, 3],
            [1, 0, 3, 2],
            [3, 2, 1, 0],
            [2, 3, 0, 1],
            [0, 2, 1, 3],
            [2, 0, 3, 1],
            [3, 1, 2, 0],
            [1, 3, 0, 2],
        ];
        for orientation in 1_u16..=8 {
            let mut bytes = jpeg.to_vec();
            bytes[position + 8..position + 10].copy_from_slice(&orientation.to_be_bytes());
            let frame = decoder.decode(&bytes).unwrap();
            let dimensions = if orientation >= 5 { (40, 80) } else { (80, 40) };
            assert_eq!((frame.width, frame.height), dimensions);
            let mut colors = Vec::new();
            for (x, y) in [
                (frame.width / 4, frame.height / 4),
                (frame.width * 3 / 4, frame.height / 4),
                (frame.width / 4, frame.height * 3 / 4),
                (frame.width * 3 / 4, frame.height * 3 / 4),
            ] {
                let offset = (y * frame.stride + x * 4) as usize;
                let p = &frame.pixels[offset..offset + 4];
                assert_eq!(p[3], 255);
                colors.push(match (p[0] > 200, p[1] > 200, p[2] > 200) {
                    (false, false, true) => 0,
                    (false, true, false) => 1,
                    (true, false, false) => 2,
                    (false, true, true) => 3,
                    _ => panic!("unexpected synthetic JPEG pixel {p:?}"),
                });
            }
            assert_eq!(
                colors,
                expected[orientation as usize - 1],
                "orientation {orientation}"
            );
        }
        let large = include_bytes!("../../tests/fixtures/photos/large.png");
        let frame = decoder.decode(large).unwrap();
        assert_eq!((frame.width, frame.height), (2048, 512));
        assert_eq!(frame.pixels.len(), 2048 * 512 * 4);
        let oversized = include_bytes!("../../tests/fixtures/photos/oversized.png");
        assert!(decoder.decode(oversized).is_err());
        assert!(decoder.decode(b"<html>not an image</html>").is_err());
        assert!(decoder.decode(&vec![0_u8; MAX_PHOTO_BYTES + 1]).is_err());
    }
}
