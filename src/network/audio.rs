//! Bounded container screening for a published photo soundtrack.
//!
//! This is not a decoder or proof of an audio-only resource. In particular,
//! ID3 metadata and ISO-BMFF can precede other content. Media Foundation must
//! still confirm HasAudio && !HasVideo before playback. The HTTP transport owns
//! its byte limit and complete-response check; this guard catches invalid or
//! incomplete initial headers and their declared minimum extents.

use std::io::{self, Write};

const PREFIX_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AudioContainer {
    Mp3,
    Adts,
    Wave,
    IsoBmff,
}

#[derive(Clone, Copy)]
struct Header {
    container: AudioContainer,
    minimum_bytes: u64,
}

/// Holds at most 64 bytes before recognizing a container header, then streams
/// directly to the destination. `finish` is mandatory before publishing a file.
/// Dropping the guard never flushes or retries a failed destination.
pub(crate) struct AudioGuard<'a, W: Write + ?Sized> {
    destination: &'a mut W,
    prefix: [u8; PREFIX_BYTES],
    prefix_len: usize,
    bytes: u64,
    header: Option<Header>,
    failed: bool,
}

impl<'a, W: Write + ?Sized> AudioGuard<'a, W> {
    pub(crate) fn new(destination: &'a mut W) -> Self {
        Self {
            destination,
            prefix: [0; PREFIX_BYTES],
            prefix_len: 0,
            bytes: 0,
            header: None,
            failed: false,
        }
    }

    pub(crate) fn finish(mut self) -> io::Result<AudioContainer> {
        self.check_live()?;
        let header = self.inspect()?;
        if self.bytes < header.minimum_bytes {
            return self.fail(incomplete());
        }
        self.header = Some(header);
        self.flush()?;
        Ok(header.container)
    }

    fn check_live(&self) -> io::Result<()> {
        if self.failed {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "The soundtrack transfer has already failed.",
            ))
        } else {
            Ok(())
        }
    }

    fn fail<T>(&mut self, error: io::Error) -> io::Result<T> {
        self.failed = true;
        // Write::write_all retries Interrupted indefinitely. A destination
        // error is terminal for this transaction, including interruption.
        Err(if error.kind() == io::ErrorKind::Interrupted {
            io::Error::other(error)
        } else {
            error
        })
    }

    fn inspect(&mut self) -> io::Result<Header> {
        match self.header {
            Some(header) => Ok(header),
            None => match inspect_header(&self.prefix[..self.prefix_len]) {
                Ok(header) => Ok(header),
                Err(error) => self.fail(error),
            },
        }
    }

    fn count(&mut self, bytes: usize) -> io::Result<()> {
        match self.bytes.checked_add(bytes as u64) {
            Some(total) => {
                self.bytes = total;
                Ok(())
            }
            None => self.fail(invalid()),
        }
    }

    fn emit_prefix(&mut self) -> io::Result<()> {
        let mut written = 0;
        while written < self.prefix_len {
            match self
                .destination
                .write(&self.prefix[written..self.prefix_len])
            {
                Ok(0) => {
                    return self.fail(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "The soundtrack destination accepted no data.",
                    ));
                }
                Ok(count) if count <= self.prefix_len - written => written += count,
                Ok(_) => return self.fail(invalid()),
                Err(error) => return self.fail(error),
            }
        }
        self.prefix_len = 0;
        Ok(())
    }
}

impl<W: Write + ?Sized> Write for AudioGuard<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.check_live()?;
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.header.is_none() {
            let count = bytes.len().min(PREFIX_BYTES - self.prefix_len);
            self.prefix[self.prefix_len..self.prefix_len + count].copy_from_slice(&bytes[..count]);
            self.prefix_len += count;
            self.count(count)?;
            if self.prefix_len == PREFIX_BYTES {
                self.header = Some(self.inspect()?);
            }
            // Acknowledge buffering before attempting destination I/O. If
            // emitting this prefix later partially fails, that failure then
            // concerns already accepted input, never the current write's data.
            return Ok(count);
        }
        self.emit_prefix()?;
        match self.destination.write(bytes) {
            Ok(0) => self.fail(io::Error::new(
                io::ErrorKind::WriteZero,
                "The soundtrack destination accepted no data.",
            )),
            Ok(count) if count <= bytes.len() => {
                self.count(count)?;
                Ok(count)
            }
            Ok(_) => self.fail(invalid()),
            Err(error) => self.fail(error),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check_live()?;
        if self.prefix_len != 0 {
            // A caller may flush a short but complete header before the body
            // finishes. An incomplete/unknown header is never written out.
            self.header = Some(self.inspect()?);
            self.emit_prefix()?;
        }
        match self.destination.flush() {
            Ok(()) => Ok(()),
            Err(error) => self.fail(error),
        }
    }
}

fn incomplete() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "The soundtrack container header or declared initial extent is incomplete.",
    )
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "The soundtrack response has no supported media container header.",
    )
}

fn inspect_header(bytes: &[u8]) -> io::Result<Header> {
    if bytes.len() < 4 {
        return Err(incomplete());
    }
    if bytes.starts_with(b"ID3") {
        return id3_header(bytes);
    }
    if bytes[0] == 0xff && bytes[1] & 0xf6 == 0xf0 {
        return adts_header(bytes);
    }
    if bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0 {
        return mpeg_header(bytes);
    }
    if bytes.starts_with(b"RIFF") {
        if bytes.len() < 12 {
            return Err(incomplete());
        }
        let size = u32::from_le_bytes(bytes[4..8].try_into().expect("four bytes"));
        // WAVE needs at least its type, a format chunk and a data chunk. Do not
        // treat other RIFF forms (e.g. AVI) as a soundtrack candidate.
        if &bytes[8..12] != b"WAVE" || size < 36 {
            return Err(invalid());
        }
        return Ok(Header {
            container: AudioContainer::Wave,
            minimum_bytes: u64::from(size) + 8,
        });
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return bmff_header(bytes);
    }
    Err(invalid())
}

fn id3_header(bytes: &[u8]) -> io::Result<Header> {
    if bytes.len() < 10 {
        return Err(incomplete());
    }
    let allowed_flags = match bytes[3] {
        2 => 0xc0,
        3 => 0xe0,
        4 => 0xf0,
        _ => return Err(invalid()),
    };
    if bytes[4] == 0xff
        || bytes[5] & !allowed_flags != 0
        || bytes[6..10].iter().any(|byte| byte & 0x80 != 0)
    {
        return Err(invalid());
    }
    let tag_size = bytes[6..10]
        .iter()
        .fold(0u64, |value, byte| (value << 7) | u64::from(*byte));
    // ID3v2.4's optional footer is excluded from the synchsafe tag size.
    // A complete tag alone is not enough: require room for a following media
    // header, without buffering/scanning an arbitrarily large metadata tag.
    let footer = if bytes[3] == 4 && bytes[5] & 0x10 != 0 {
        10
    } else {
        0
    };
    Ok(Header {
        container: AudioContainer::Mp3,
        minimum_bytes: 10 + tag_size + footer + 4,
    })
}

fn mpeg_header(bytes: &[u8]) -> io::Result<Header> {
    let version = (bytes[1] >> 3) & 3;
    let layer = (bytes[1] >> 1) & 3;
    let rate_index = usize::from(bytes[2] >> 4);
    let sample_index = usize::from((bytes[2] >> 2) & 3);
    if version == 1
        || layer == 0
        || rate_index == 0
        || rate_index == 15
        || sample_index == 3
        || bytes[3] & 3 == 2
    {
        return Err(invalid());
    }
    // Free-format streams have no bounded first-frame size in the header and
    // are deliberately unsupported by this small transport guard.
    let rates = match (version == 3, layer) {
        (true, 3) => [
            0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
        ],
        (true, 2) => [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
        ],
        (true, 1) => [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ],
        (false, 3) => [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
        ],
        _ => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    };
    let divisor = match version {
        3 => 1,
        2 => 2,
        _ => 4,
    };
    let sample_rate = [44_100u64, 48_000, 32_000][sample_index] / divisor;
    let bit_rate = rates[rate_index] * 1000u64;
    let padding = u64::from((bytes[2] >> 1) & 1);
    let frame_bytes = match layer {
        3 => (12 * bit_rate / sample_rate + padding) * 4,
        1 if version != 3 => 72 * bit_rate / sample_rate + padding,
        _ => 144 * bit_rate / sample_rate + padding,
    };
    Ok(Header {
        container: AudioContainer::Mp3,
        minimum_bytes: frame_bytes,
    })
}

fn adts_header(bytes: &[u8]) -> io::Result<Header> {
    let header_bytes = if bytes[1] & 1 == 0 { 9 } else { 7 };
    if bytes.len() < header_bytes {
        return Err(incomplete());
    }
    let frequency_index = (bytes[2] >> 2) & 15;
    let frame_bytes =
        (u64::from(bytes[3] & 3) << 11) | (u64::from(bytes[4]) << 3) | u64::from(bytes[5] >> 5);
    if frequency_index > 12 || frame_bytes <= header_bytes as u64 {
        return Err(invalid());
    }
    Ok(Header {
        container: AudioContainer::Adts,
        minimum_bytes: frame_bytes,
    })
}

fn bmff_header(bytes: &[u8]) -> io::Result<Header> {
    if bytes.len() < 16 {
        return Err(incomplete());
    }
    let size = u32::from_be_bytes(bytes[..4].try_into().expect("four bytes"));
    let (size, header_bytes, brand_offset) = if size == 1 {
        if bytes.len() < 24 {
            return Err(incomplete());
        }
        (
            u64::from_be_bytes(bytes[8..16].try_into().expect("eight bytes")),
            24,
            16,
        )
    } else {
        (u64::from(size), 16, 8)
    };
    if size < header_bytes
        || (size - header_bytes) % 4 != 0
        || !bytes[brand_offset..brand_offset + 4]
            .iter()
            .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        return Err(invalid());
    }
    Ok(Header {
        container: AudioContainer::IsoBmff,
        // ftyp alone has no media. Require at least another box header; MF
        // subsequently verifies the actual tracks, demuxing and decoding.
        minimum_bytes: size.checked_add(8).ok_or_else(invalid)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mpeg() -> Vec<u8> {
        let mut bytes = vec![0; 417];
        bytes[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        bytes
    }

    fn id3() -> Vec<u8> {
        let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00\x04tag!".to_vec();
        bytes.extend(mpeg());
        bytes
    }

    fn adts() -> Vec<u8> {
        let mut bytes = vec![0xff, 0xf1, 0x50, 0x80, 1, 0xbf, 0xfc];
        bytes.resize(13, 0);
        bytes
    }

    fn wave() -> Vec<u8> {
        let mut bytes = b"RIFF\x26\x00\x00\x00WAVEfmt \x10\x00\x00\x00".to_vec();
        bytes.extend([1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0]);
        bytes.extend(b"data\x02\x00\x00\x00\x00\x00");
        bytes
    }

    fn bmff() -> Vec<u8> {
        b"\x00\x00\x00\x14ftypM4A \x00\x00\x00\x00isom\x00\x00\x00\x10mdat12345678".to_vec()
    }

    fn write_body(bytes: &[u8], chunk: usize) -> io::Result<(AudioContainer, Vec<u8>)> {
        let mut output = Vec::new();
        let mut guard = AudioGuard::new(&mut output);
        for part in bytes.chunks(chunk) {
            guard.write_all(part)?;
        }
        let kind = guard.finish()?;
        Ok((kind, output))
    }

    #[test]
    fn fragmented_headers_and_short_bodies_preserve_every_byte() {
        for (body, expected) in [
            (mpeg(), AudioContainer::Mp3),
            (id3(), AudioContainer::Mp3),
            (adts(), AudioContainer::Adts),
            (wave(), AudioContainer::Wave),
            (bmff(), AudioContainer::IsoBmff),
        ] {
            for chunk in [1, 3, 7, 63, 64, 65, 4096] {
                let (kind, output) = write_body(&body, chunk).unwrap();
                assert_eq!(kind, expected);
                assert_eq!(output, body);
            }
        }
    }

    #[test]
    fn rejects_text_and_unknown_binary_before_writing_to_destination() {
        for body in [
            b"<html>verification required</html>".as_slice(),
            b"{\"code\":\"challenge\"}".as_slice(),
            b"\xef\xbb\xbf  <html>access denied</html>".as_slice(),
            &[0u8; 128],
        ] {
            let mut output = Vec::new();
            let mut guard = AudioGuard::new(&mut output);
            let result = guard
                .write_all(body)
                .and_then(|()| guard.finish().map(|_| ()));
            assert!(result.is_err());
            assert!(output.is_empty());
        }
    }

    #[test]
    fn rejects_incomplete_headers_and_declared_initial_extents() {
        for body in [
            Vec::new(),
            b"ID3\x04\x00".to_vec(),
            mpeg()[..416].to_vec(),
            adts()[..12].to_vec(),
            wave()[..45].to_vec(),
            bmff()[..27].to_vec(),
            b"ID3\x04\x00\x00\x00\x00\x01\x00tiny".to_vec(),
        ] {
            assert_eq!(
                write_body(&body, 1).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        // A complete tag with no following media is not sufficient either.
        assert!(write_body(&id3()[..14], 2).is_err());
    }

    #[test]
    fn validates_id3_versions_flags_synchsafe_lengths_and_footer_extent() {
        for (index, value) in [(3, 0xff), (3, 5), (4, 0xff), (5, 1), (6, 0x80)] {
            let mut bytes = id3();
            bytes[index] = value;
            assert_eq!(
                write_body(&bytes, 1).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let mut footer = b"ID3\x04\x00\x10\x00\x00\x00\x00".to_vec();
        footer.resize(23, 0);
        assert!(write_body(&footer, 1).is_err());
        footer.push(0);
        assert_eq!(write_body(&footer, 1).unwrap().0, AudioContainer::Mp3);
        // This is only metadata/container screening, not a decoder assertion.
    }

    #[test]
    fn rejects_reserved_mpeg_and_adts_header_fields() {
        for (index, value) in [(1, 0xeb), (2, 0), (2, 0xf0), (2, 0x9c), (3, 2)] {
            let mut bytes = mpeg();
            bytes[index] = value;
            assert_eq!(
                write_body(&bytes, 64).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let mut bytes = adts();
        bytes[2] |= 0x3c; // Reserved/escape sampling-frequency index.
        assert!(write_body(&bytes, 1).is_err());
        let mut bytes = adts();
        bytes[1] &= !1; // CRC needs a nine-byte header, not seven.
        bytes[4] = 1;
        bytes[5] = 0x1f; // Eight-byte frame is shorter than that header.
        assert!(write_body(&bytes, 1).is_err());
    }

    #[test]
    fn validates_riff_and_bmff_sizes_without_claiming_audio_tracks() {
        let mut wrong_riff = wave();
        wrong_riff[8..12].copy_from_slice(b"AVI ");
        assert!(write_body(&wrong_riff, 3).is_err());
        for size in [0u32, 12, 17, 4096] {
            let mut bytes = bmff();
            bytes[..4].copy_from_slice(&size.to_be_bytes());
            assert!(write_body(&bytes, 1).is_err());
        }
        let mut extended = b"\x00\x00\x00\x01ftyp".to_vec();
        extended.extend(24u64.to_be_bytes());
        extended.extend(b"M4A \x00\x00\x00\x00\x00\x00\x00\x08free");
        assert_eq!(write_body(&extended, 1).unwrap().0, AudioContainer::IsoBmff);
        extended[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
        assert!(write_body(&extended, 64).is_err());
    }

    struct Destination {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
        chunk: usize,
        fail_at: Option<usize>,
        interrupt: bool,
        fail_flush: bool,
    }

    impl Write for Destination {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if self.fail_at == Some(self.writes) {
                return Err(io::Error::new(
                    if self.interrupt {
                        io::ErrorKind::Interrupted
                    } else {
                        io::ErrorKind::Other
                    },
                    "Injected destination failure",
                ));
            }
            let count = bytes.len().min(self.chunk);
            self.bytes.extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.fail_flush {
                Err(io::Error::other("Injected flush failure"))
            } else {
                Ok(())
            }
        }
    }

    fn destination(chunk: usize) -> Destination {
        Destination {
            bytes: Vec::new(),
            writes: 0,
            flushes: 0,
            chunk,
            fail_at: None,
            interrupt: false,
            fail_flush: false,
        }
    }

    #[test]
    fn handles_short_destination_writes_without_losing_or_repeating_data() {
        let body = id3();
        let mut output = destination(3);
        let mut guard = AudioGuard::new(&mut output);
        guard.write_all(&body).unwrap();
        assert_eq!(guard.finish().unwrap(), AudioContainer::Mp3);
        assert_eq!(output.bytes, body);
        assert_eq!(output.flushes, 1);
    }

    #[test]
    fn destination_errors_are_terminal_even_for_write_all_interrupted() {
        for (fail_at, chunk, interrupted) in [(1, 64, true), (2, 7, false), (2, 64, true)] {
            let mut output = destination(chunk);
            output.fail_at = Some(fail_at);
            output.interrupt = interrupted;
            let mut guard = AudioGuard::new(&mut output);
            let error = guard.write_all(&mpeg()).unwrap_err();
            assert_ne!(error.kind(), io::ErrorKind::Interrupted);
            assert_eq!(
                guard.write(b"ignored").unwrap_err().kind(),
                io::ErrorKind::BrokenPipe
            );
            assert!(guard.finish().is_err());
            assert_eq!(output.writes, fail_at);
        }
    }

    #[test]
    fn acknowledges_the_full_prefix_before_any_destination_write_can_fail() {
        let body = mpeg();
        let mut output = destination(7);
        output.fail_at = Some(2);
        let mut guard = AudioGuard::new(&mut output);
        for byte in &body[..PREFIX_BYTES] {
            assert_eq!(guard.write(&[*byte]).unwrap(), 1);
        }
        assert_eq!(guard.bytes, PREFIX_BYTES as u64);
        assert_eq!(guard.prefix_len, PREFIX_BYTES);
        assert_eq!(guard.destination.writes, 0);
        // This call accepts none of its new input: the failure occurs while
        // draining the previously acknowledged 64-byte buffer.
        assert!(guard.write(b"new input must not be consumed").is_err());
        assert_eq!(guard.bytes, PREFIX_BYTES as u64);
        assert_eq!(guard.destination.bytes, body[..7]);
        assert_eq!(guard.destination.writes, 2);
        assert!(guard.finish().is_err());
        assert_eq!(output.writes, 2);
    }

    #[test]
    fn zero_writes_and_flush_errors_do_not_retry_or_publish_success() {
        let mut output = destination(0);
        let mut guard = AudioGuard::new(&mut output);
        assert_eq!(
            guard.write_all(&mpeg()).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        assert!(guard.finish().is_err());
        assert_eq!(output.writes, 1);

        let mut output = destination(64);
        output.fail_flush = true;
        let mut guard = AudioGuard::new(&mut output);
        guard.write_all(&adts()).unwrap();
        assert!(guard.flush().is_err());
        assert_eq!(guard.flush().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(guard.finish().is_err());
        assert_eq!(output.flushes, 1);
    }

    #[test]
    fn buffers_at_most_the_prefix_and_drop_never_flushes_it() {
        let mut output = destination(usize::MAX);
        {
            let mut guard = AudioGuard::new(&mut output);
            guard.write_all(&id3()[..63]).unwrap();
            assert_eq!(guard.prefix_len, 63);
            assert!(guard.destination.bytes.is_empty());
        }
        assert!(output.bytes.is_empty());
        assert_eq!(output.flushes, 0);
    }
}
