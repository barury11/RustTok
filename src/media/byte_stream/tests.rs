use super::*;
use crate::media::MediaFoundationGuard;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

struct Apartment;
impl Apartment {
    fn new() -> Result<Self> {
        // SAFETY: Balanced by this same-thread guard, before MF is started.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Exactly balances this test thread's successful initialization.
        unsafe { CoUninitialize() };
    }
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "RustTok-stream-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn source(&self, name: &str, size: u64) -> (SourceHandle, ProgressiveWriter) {
        SourceHandle::create(&self.0.join(name), size, Arc::new(AtomicBool::new(false))).unwrap()
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
struct Completion {
    outcome: std::result::Result<u32, HRESULT>,
    duplicate: HRESULT,
    foreign: Option<HRESULT>,
}
type CompletionState = Arc<(Mutex<Option<Completion>>, Condvar)>;

#[implement(IMFAsyncCallback)]
struct CompleteRead {
    stream: ComObject<ByteStream>,
    foreign: Option<ComObject<ByteStream>>,
    completed: CompletionState,
}
impl IMFAsyncCallback_Impl for CompleteRead_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
    fn Invoke(&self, result: Ref<IMFAsyncResult>) -> Result<()> {
        let result = result
            .as_ref()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        let stream: IMFByteStream = self.stream.to_interface();
        // SAFETY: Native MF delivers the still-live result for this operation.
        // EndRead consumes a matching ticket once, and rejects a foreign owner.
        let completion = unsafe {
            let foreign = self.foreign.as_ref().map(|other| {
                let other: IMFByteStream = other.to_interface();
                other
                    .EndRead(result)
                    .map_or_else(|error| error.code(), |_| HRESULT(0))
            });
            Completion {
                foreign,
                outcome: stream.EndRead(result).map_err(|error| error.code()),
                duplicate: stream
                    .EndRead(result)
                    .map_or_else(|error| error.code(), |_| HRESULT(0)),
            }
        };
        *lock(&self.completed.0) = Some(completion);
        self.completed.1.notify_all();
        Ok(())
    }
}

/// The callback buffer remains alive even if a test assertion unwinds while an
/// operation is pending. Drop closes the source and waits before freeing it.
struct PendingRead {
    source: SourceHandle,
    _stream: IMFByteStream,
    completed: CompletionState,
    bytes: Box<[u8]>,
}
impl PendingRead {
    fn new(
        source: &SourceHandle,
        stream: &IMFByteStream,
        size: usize,
        foreign: Option<&IMFByteStream>,
    ) -> Result<Self> {
        let completed = Arc::new((Mutex::new(None), Condvar::new()));
        let callback: IMFAsyncCallback = CompleteRead {
            stream: stream.cast_object::<ByteStream>()?,
            foreign: foreign
                .map(|other| other.cast_object::<ByteStream>())
                .transpose()?,
            completed: Arc::clone(&completed),
        }
        .into();
        let mut pending = Self {
            source: source.clone(),
            _stream: stream.clone(),
            completed,
            bytes: vec![0xcc; size].into_boxed_slice(),
        };
        // SAFETY: pending owns this stable allocation until callback completion;
        // its Drop first cancels/waits if the operation has not completed.
        unsafe { stream.BeginRead(&mut pending.bytes, &callback, None)? };
        Ok(pending)
    }
    fn wait(&self) -> Completion {
        let (state, _) = self
            .completed
            .1
            .wait_timeout_while(lock(&self.completed.0), Duration::from_secs(5), |value| {
                value.is_none()
            })
            .unwrap_or_else(|error| error.into_inner());
        state.expect("native MF callback must complete within five seconds")
    }
    fn is_pending(&self) -> bool {
        lock(&self.completed.0).is_none()
    }
}
impl Drop for PendingRead {
    fn drop(&mut self) {
        if self.is_pending() {
            self.source.close();
            // With a closed source no new read may start. The wait does not
            // depend on network I/O and prevents freeing a borrowed MF buffer.
            self.source.wait_for_idle(Duration::from_secs(2));
        }
    }
}

#[test]
fn byte_stream_waits_for_missing_prefix_and_ends_only_at_real_length() -> Result<()> {
    let directory = Directory::new();
    let _apartment = Apartment::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let (source, mut writer) = directory.source("pending.part", 8);
    let (foreign_source, _foreign_writer) = directory.source("foreign.part", 8);
    let stream = source.byte_stream()?;
    let foreign = foreign_source.byte_stream()?;
    writer.write_all(b"ab").unwrap();
    let pending = PendingRead::new(&source, &stream, 8, Some(&foreign))?;
    assert!(
        pending.is_pending(),
        "a two-byte prefix cannot complete an eight-byte read"
    );
    writer.write_all(b"cdefgh").unwrap();
    writer.finish().unwrap();
    let done = pending.wait();
    assert_eq!(done.outcome, Ok(8));
    assert_eq!(done.foreign, Some(MF_E_INVALIDREQUEST));
    assert_eq!(done.duplicate, MF_E_INVALIDREQUEST);
    assert_eq!(&*pending.bytes, b"abcdefgh");
    // SAFETY: The buffer/out-slot are valid synchronous values; the source is
    // fully downloaded, so this EOF query cannot block the test thread.
    unsafe {
        assert_eq!(stream.GetCurrentPosition()?, 8);
        assert!(stream.IsEndOfStream()?.as_bool());
        assert_eq!(
            stream.GetCapabilities()? & MFBYTESTREAM_IS_PARTIALLY_DOWNLOADED,
            0
        );
        let mut eof = [0xcc];
        let mut count = 99;
        stream.Read(&mut eof, &mut count)?;
        assert_eq!(count, 0);
        assert_eq!(eof, [0xcc]);
    }
    Ok(())
}

#[test]
fn byte_stream_seek_cancel_never_writes_old_buffer_or_overwrites_new_position() -> Result<()> {
    let directory = Directory::new();
    let _apartment = Apartment::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let (source, mut writer) = directory.source("seek.part", 12);
    let stream = source.byte_stream()?;
    writer.write_all(b"abcd").unwrap();
    // SAFETY: Seek validates the requested position against the known length.
    unsafe { stream.SetCurrentPosition(8)? };
    let pending = PendingRead::new(&source, &stream, 4, None)?;
    // SAFETY: The cancel flag serializes with all writes into pending buffers.
    unsafe {
        assert_eq!(
            stream.Seek(msoBegin, 0, MFBYTESTREAM_SEEK_FLAG_CANCEL_PENDING_IO)?,
            0
        )
    };
    writer.write_all(b"efghijkl").unwrap();
    writer.finish().unwrap();
    assert_eq!(pending.wait().outcome, Err(MF_E_OPERATION_CANCELLED));
    assert_eq!(&*pending.bytes, &[0xcc; 4]);
    // SAFETY: The completed source can satisfy this valid synchronous buffer.
    unsafe {
        assert_eq!(stream.GetCurrentPosition()?, 0);
        assert!(stream.SetCurrentPosition(13).is_err());
        assert!(stream.Seek(msoBegin, -1, 0).is_err());
        let mut bytes = [0u8; 4];
        let mut count = 0;
        stream.Read(&mut bytes, &mut count)?;
        assert_eq!((bytes, count), (*b"abcd", 4));
        assert_eq!(stream.GetCurrentPosition()?, 4);
    }
    Ok(())
}

#[test]
fn byte_stream_close_wakes_pending_read_and_cancels_writer() -> Result<()> {
    let directory = Directory::new();
    let _apartment = Apartment::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let (source, mut writer) = directory.source("close.part", 8);
    let stream = source.byte_stream()?;
    let pending = PendingRead::new(&source, &stream, 8, None)?;
    source.close();
    source.close();
    assert_eq!(pending.wait().outcome, Err(MF_E_SHUTDOWN));
    assert_eq!(&*pending.bytes, &[0xcc; 8]);
    // Check before write_all: an Interrupted regression would otherwise spin
    // inside std's automatic retry loop instead of failing this test promptly.
    assert_eq!(
        writer.write(b"abcdefgh").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert!(writer.write_all(b"abcdefgh").is_err());
    assert!(source.wait_for_idle(Duration::from_secs(1)));
    // SAFETY: Closed streams must reject read-only state queries as well.
    unsafe { assert_eq!(stream.GetLength().unwrap_err().code(), MF_E_SHUTDOWN) };
    Ok(())
}

#[test]
fn byte_stream_truncated_transfer_fails_instead_of_returning_eof_or_hanging() -> Result<()> {
    let directory = Directory::new();
    let _apartment = Apartment::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let (source, mut writer) = directory.source("truncated.part", 8);
    let stream = source.byte_stream()?;
    writer.write_all(b"ab").unwrap();
    let pending = PendingRead::new(&source, &stream, 8, None)?;
    drop(writer);
    assert_eq!(pending.wait().outcome, Err(E_FAIL));
    assert!(source.snapshot().failed);
    assert!(!source.snapshot().complete);
    assert!(source.wait_for_idle(Duration::from_secs(1)));
    Ok(())
}

#[test]
fn completed_stream_survives_next_transfer_but_explicit_close_stops_reader() -> Result<()> {
    let directory = Directory::new();
    let _apartment = Apartment::new()?;
    let _mf = MediaFoundationGuard::startup()?;
    let cancel = Arc::new(AtomicBool::new(false));
    let (source, mut writer) =
        SourceHandle::create(&directory.0.join("complete.part"), 4, Arc::clone(&cancel)).unwrap();
    let stream = source.byte_stream()?;
    writer.write_all(b"done").unwrap();
    writer.finish().unwrap();
    cancel.store(true, Ordering::Release);
    let mut bytes = [0u8; 4];
    let mut count = 0;
    // SAFETY: The complete four-byte spool satisfies this owned sync buffer.
    unsafe { stream.Read(&mut bytes, &mut count)? };
    assert_eq!((bytes, count), (*b"done", 4));
    source.close();
    // SAFETY: Explicit closure remains terminal even after a full download.
    unsafe { assert_eq!(stream.GetLength().unwrap_err().code(), MF_E_SHUTDOWN) };
    Ok(())
}

#[test]
fn stream_spool_enforces_lengths_and_lives_until_last_owner() {
    let directory = Directory::new();
    let path = directory.0.join("owned.part");
    let (source, mut writer) =
        SourceHandle::create(&path, 4, Arc::new(AtomicBool::new(false))).unwrap();
    let observer = source.clone();
    assert!(SourceHandle::create(&path, 4, Arc::new(AtomicBool::new(false))).is_err());
    writer.write_all(b"1234").unwrap();
    writer.finish().unwrap();
    drop(source);
    assert!(path.exists());
    assert!(observer.snapshot().complete);
    drop(observer);
    assert!(!path.exists(), "last reader/writer owns deletion");
    assert!(SourceHandle::create(&path, 0, Arc::new(AtomicBool::new(false))).is_err());
    assert!(
        SourceHandle::create(
            &path,
            MAX_STREAM_BYTES + 1,
            Arc::new(AtomicBool::new(false))
        )
        .is_err()
    );
    assert!(!path.exists());

    let (failed, mut writer) = directory.source("overrun.part", 4);
    assert!(writer.write_all(b"12345").is_err());
    assert_eq!(
        fs::metadata(failed.path()).unwrap().len(),
        0,
        "reject overrun before writing any bytes"
    );
    assert!(failed.snapshot().failed);
    assert_eq!(
        writer.write(b"1234").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert!(
        writer.write_all(b"1234").is_err(),
        "an overrun is a terminal transfer error"
    );
}

#[test]
fn cancelled_producer_returns_a_terminal_write_error_without_close() {
    let directory = Directory::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let (source, mut writer) =
        SourceHandle::create(&directory.0.join("cancelled.part"), 4, Arc::clone(&cancel)).unwrap();
    cancel.store(true, Ordering::Release);
    assert_eq!(
        writer.write(b"data").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert!(writer.write_all(b"data").is_err());
    assert_eq!(
        writer.finish().unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(source.snapshot().downloaded_bytes, 0);
    assert!(
        !source.snapshot().failed,
        "cancellation is not a transport failure"
    );
}

fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut bytes = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(kind);
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn mp4_startup_probe_requires_complete_early_moov_and_rejects_bad_boxes() {
    let directory = Directory::new();
    let ftyp = box_bytes(b"ftyp", b"isom");
    let moov = box_bytes(b"moov", &[0; 8]);
    let mdat = box_bytes(b"mdat", &[0; 24]);
    let fast = [ftyp.clone(), moov.clone(), mdat.clone()].concat();
    let (source, mut writer) = directory.source("fast.part", fast.len() as u64);
    writer
        .write_all(&fast[..ftyp.len() + moov.len() - 1])
        .unwrap();
    assert_eq!(source.snapshot().startup, StartupKind::Pending);
    writer
        .write_all(&fast[ftyp.len() + moov.len() - 1..ftyp.len() + moov.len()])
        .unwrap();
    assert_eq!(source.snapshot().startup, StartupKind::FastStart);

    let late = [ftyp.clone(), mdat, moov].concat();
    let (late_source, mut late_writer) = directory.source("late.part", late.len() as u64);
    late_writer.write_all(&late[..ftyp.len() + 8]).unwrap();
    assert_eq!(late_source.snapshot().startup, StartupKind::NeedsComplete);

    let malformed = [ftyp, vec![0, 0, 0, 2, b'm', b'o', b'o', b'v']].concat();
    let (bad_source, mut bad_writer) = directory.source("bad.part", malformed.len() as u64);
    bad_writer.write_all(&malformed).unwrap();
    assert_eq!(bad_source.snapshot().startup, StartupKind::Unsupported);
}
