//! A real Media Foundation byte stream over a bounded, growing local spool.
//!
//! The producer owns ordinary HTTPS I/O and writes sequentially. MF reads on a
//! private work queue, never on its shared standard queue. Missing bytes are
//! pending data, not EOF. Seeks into the unreceived suffix therefore wait for
//! the sequential download; the capabilities explicitly advertise slow seek.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::fs::FileExt,
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER},
        Media::MediaFoundation::{
            IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFByteStream,
            IMFByteStream_Impl, MF_E_INVALIDREQUEST, MF_E_NOTACCEPTING, MF_E_OPERATION_CANCELLED,
            MF_E_SHUTDOWN, MFAllocateWorkQueue, MFBYTESTREAM_DOES_NOT_USE_NETWORK,
            MFBYTESTREAM_HAS_SLOW_SEEK, MFBYTESTREAM_IS_PARTIALLY_DOWNLOADED,
            MFBYTESTREAM_IS_READABLE, MFBYTESTREAM_IS_REMOTE, MFBYTESTREAM_IS_SEEKABLE,
            MFBYTESTREAM_SEEK_FLAG_CANCEL_PENDING_IO, MFBYTESTREAM_SEEK_ORIGIN,
            MFCreateAsyncResult, MFInvokeCallback, MFPutWorkItem, MFUnlockWorkQueue, msoBegin,
            msoCurrent,
        },
    },
    core::{BOOL, ComObject, Error, HRESULT, IUnknown, Interface, Ref, Result, implement},
};

pub const MAX_STREAM_BYTES: u64 = 128 * 1024 * 1024;
const COPY_BYTES: usize = 64 * 1024;
const MAX_PENDING_READS: u32 = 8;
const MAX_HEADER_BYTES: u64 = 4 * 1024 * 1024;
const ASYNC_PENDING: HRESULT = HRESULT(0x8000000A_u32 as i32); // E_PENDING
static STREAM_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupKind {
    Pending,
    FastStart,
    NeedsComplete,
    Unsupported,
}

#[derive(Clone, Copy, Debug)]
pub struct StreamSnapshot {
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub complete: bool,
    pub closed: bool,
    pub failed: bool,
    pub pending_reads: u32,
    pub startup: StartupKind,
}

struct DataState {
    downloaded: u64,
    complete: bool,
    closed: bool,
    failed: bool,
    pending_reads: u32,
    startup: StartupKind,
}

struct Shared {
    path: PathBuf,
    total: u64,
    // This is a separately opened reader, not a cloned writer handle sharing
    // a file pointer. Every positional read is serialized by this mutex.
    reader: Mutex<Option<File>>,
    state: Mutex<DataState>,
    changed: Condvar,
    cancel: Arc<AtomicBool>,
    opened: AtomicBool,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.reader
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // Every writer and reader owns this Arc. The last owner runs only after
        // all associated file handles/async operations have been released.
        let _ = fs::remove_file(&self.path);
    }
}

/// Shareable across the transfer and UI threads; contains no COM interfaces.
#[derive(Clone)]
pub struct SourceHandle {
    shared: Arc<Shared>,
}

pub struct ProgressiveWriter {
    file: Option<File>,
    source: SourceHandle,
    finished: bool,
}

impl SourceHandle {
    /// `path` must be a fresh application-owned temporary path. It is removed
    /// automatically after the final writer, MF reader and source handle drop.
    pub fn create(
        path: &Path,
        total_bytes: u64,
        cancel: Arc<AtomicBool>,
    ) -> io::Result<(Self, ProgressiveWriter)> {
        if total_bytes == 0 || total_bytes > MAX_STREAM_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid stream length",
            ));
        }
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        let reader = match File::open(path) {
            Ok(reader) => reader,
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(path);
                return Err(error);
            }
        };
        let source = Self {
            shared: Arc::new(Shared {
                path: path.into(),
                total: total_bytes,
                reader: Mutex::new(Some(reader)),
                state: Mutex::new(DataState {
                    downloaded: 0,
                    complete: false,
                    closed: false,
                    failed: false,
                    pending_reads: 0,
                    startup: StartupKind::Pending,
                }),
                changed: Condvar::new(),
                cancel,
                opened: AtomicBool::new(false),
            }),
        };
        let writer = ProgressiveWriter {
            file: Some(file),
            source: source.clone(),
            finished: false,
        };
        Ok((source, writer))
    }

    pub fn snapshot(&self) -> StreamSnapshot {
        let state = lock(&self.shared.state);
        StreamSnapshot {
            total_bytes: self.shared.total,
            downloaded_bytes: state.downloaded,
            complete: state.complete,
            closed: state.closed,
            failed: state.failed,
            pending_reads: state.pending_reads,
            startup: state.startup,
        }
    }

    pub fn path(&self) -> &Path {
        &self.shared.path
    }

    /// Call on a COM-initialized thread after MFStartup. A source has one MF
    /// cursor; cloning SourceHandle only shares transport/lifetime control.
    pub fn byte_stream(&self) -> Result<IMFByteStream> {
        ensure_open(&self.shared, &lock(&self.shared.state))?;
        if self.shared.opened.swap(true, Ordering::AcqRel) {
            return Err(Error::from_hresult(MF_E_INVALIDREQUEST));
        }
        // SAFETY: The caller has started Media Foundation; the RAII owner
        // balances this allocation after the final pending work item drops.
        let queue = match unsafe { MFAllocateWorkQueue() } {
            Ok(id) => Arc::new(WorkQueue(id)),
            Err(error) => {
                self.shared.opened.store(false, Ordering::Release);
                return Err(error);
            }
        };
        Ok(ByteStream {
            core: Arc::new(ReaderCore {
                source: self.clone(),
                cursor: Mutex::new(0),
                epoch: AtomicU64::new(0),
                id: STREAM_SEQUENCE.fetch_add(1, Ordering::Relaxed),
                queue,
            }),
        }
        .into())
    }

    /// Cancels pending reads and the transfer. It never deletes a file while
    /// another reader/writer owns it. No caller buffer can be written after
    /// this method returns: copies and closed-state changes share one lock.
    pub fn close(&self) {
        {
            let mut state = lock(&self.shared.state);
            state.closed = true;
            self.shared.cancel.store(true, Ordering::Release);
        }
        self.shared.changed.notify_all();
        lock(&self.shared.reader).take();
    }

    /// Allows orderly teardown before MFShutdown. It waits for actual private
    /// queue work to release its read leases, not for network I/O or UI events.
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut state = lock(&self.shared.state);
        while state.pending_reads != 0 {
            let Some(remaining) = until.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .shared
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
        }
        true
    }

    fn fail(&self) {
        let mut state = lock(&self.shared.state);
        // Caller-initiated cancellation is distinct from a failed response.
        // The UI may offer complete-file playback after a decoder rejects its
        // byte stream; cancelling that producer must not erase this distinction.
        if !state.closed && !self.shared.cancel.load(Ordering::Acquire) {
            state.failed = true;
        }
        drop(state);
        self.shared.changed.notify_all();
    }

    fn update_startup(&self) -> io::Result<()> {
        let available = {
            let state = lock(&self.shared.state);
            if state.startup != StartupKind::Pending || state.closed {
                return Ok(());
            }
            state.downloaded
        };
        let reader = lock(&self.shared.reader);
        let Some(reader) = reader.as_ref() else {
            return Ok(());
        };
        let startup = probe_mp4(reader, available, self.shared.total)?;
        lock(&self.shared.state).startup = startup;
        Ok(())
    }
}

impl ProgressiveWriter {
    pub fn finish(mut self) -> io::Result<()> {
        self.flush()?;
        let mut state = lock(&self.source.shared.state);
        if state.closed || self.source.shared.cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Stream cancelled",
            ));
        }
        if state.failed || state.downloaded != self.source.shared.total {
            state.failed = true;
            drop(state);
            self.source.shared.changed.notify_all();
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Incomplete stream",
            ));
        }
        state.complete = true;
        if state.startup == StartupKind::Pending {
            state.startup = StartupKind::NeedsComplete;
        }
        drop(state);
        self.finished = true;
        self.file.take();
        self.source.shared.changed.notify_all();
        Ok(())
    }

    pub fn fail(&mut self) {
        self.source.fail();
    }
}

impl Write for ProgressiveWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = lock(&self.source.shared.state);
        if state.closed || state.failed || self.source.shared.cancel.load(Ordering::Acquire) {
            // `write_all` retries Interrupted forever. Closing/cancelling this
            // producer is terminal, so callers must receive a non-retry error.
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Stream is no longer writable",
            ));
        }
        if state
            .downloaded
            .checked_add(bytes.len() as u64)
            .is_none_or(|end| end > self.source.shared.total)
        {
            state.failed = true;
            drop(state);
            self.source.shared.changed.notify_all();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Stream exceeds declared length",
            ));
        }
        let result = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "Stream writer is closed"))?
            .write(&bytes[..bytes.len().min(COPY_BYTES)]);
        match result {
            Ok(count) => {
                state.downloaded += count as u64;
                drop(state);
                self.source.shared.changed.notify_all();
                if let Err(error) = self.source.update_startup() {
                    self.source.fail();
                    return Err(error);
                }
                Ok(count)
            }
            Err(error) => {
                state.failed = true;
                drop(state);
                self.source.shared.changed.notify_all();
                Err(error)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "Stream writer is closed"))?
            .flush()
    }
}

impl Drop for ProgressiveWriter {
    fn drop(&mut self) {
        // Close this handle before releasing the Arc that can delete the file.
        self.file.take();
        if !self.finished {
            self.source.fail();
        }
    }
}

fn probe_mp4(file: &File, available: u64, total: u64) -> io::Result<StartupKind> {
    let mut offset = 0u64;
    let mut has_ftyp = false;
    for _ in 0..64 {
        if offset >= MAX_HEADER_BYTES {
            return Ok(StartupKind::NeedsComplete);
        }
        if available.saturating_sub(offset) < 8 {
            return Ok(StartupKind::Pending);
        }
        let mut header = [0u8; 16];
        read_exact_at(file, &mut header[..8], offset)?;
        let short = u32::from_be_bytes(header[..4].try_into().expect("fixed header"));
        let (size, minimum) = match short {
            0 => (total - offset, 8),
            1 => {
                if available.saturating_sub(offset) < 16 {
                    return Ok(StartupKind::Pending);
                }
                read_exact_at(file, &mut header[8..], offset + 8)?;
                (
                    u64::from_be_bytes(header[8..].try_into().expect("fixed header")),
                    16,
                )
            }
            value => (u64::from(value), 8),
        };
        let Some(end) = offset.checked_add(size).filter(|end| *end <= total) else {
            return Ok(StartupKind::Unsupported);
        };
        if size < minimum {
            return Ok(StartupKind::Unsupported);
        }
        match &header[4..8] {
            b"ftyp" if offset == 0 => has_ftyp = true,
            _ if !has_ftyp => return Ok(StartupKind::Unsupported),
            b"mdat" => return Ok(StartupKind::NeedsComplete),
            b"moov" => {
                return Ok(if end <= available {
                    StartupKind::FastStart
                } else {
                    StartupKind::Pending
                });
            }
            _ => {}
        }
        if end > available {
            return Ok(StartupKind::Pending);
        }
        offset = end;
    }
    Ok(StartupKind::NeedsComplete)
}

fn read_exact_at(file: &File, mut bytes: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        let count = file.seek_read(bytes, offset)?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Spool was truncated",
            ));
        }
        offset += count as u64;
        bytes = &mut bytes[count..];
    }
    Ok(())
}

struct WorkQueue(u32);
impl Drop for WorkQueue {
    fn drop(&mut self) {
        // SAFETY: One successful MFAllocateWorkQueue has exactly this owner.
        let _ = unsafe { MFUnlockWorkQueue(self.0) };
    }
}

struct ReaderCore {
    source: SourceHandle,
    cursor: Mutex<u64>,
    epoch: AtomicU64,
    id: u64,
    queue: Arc<WorkQueue>,
}

#[derive(Clone, Copy)]
struct ReadRequest {
    // IMFByteStream's caller must keep this allocation alive until completion.
    // The integer crosses the queue; dereferencing occurs only under the
    // cursor/state locks after checking close and cancellation generations.
    destination: usize,
    offset: u64,
    count: u32,
    epoch: u64,
}

struct ReadLease {
    source: SourceHandle,
    released: AtomicBool,
}
impl ReadLease {
    fn release(&self) {
        if !self.released.swap(true, Ordering::AcqRel) {
            let mut state = lock(&self.source.shared.state);
            state.pending_reads -= 1;
            drop(state);
            self.source.shared.changed.notify_all();
        }
    }
}
impl Drop for ReadLease {
    fn drop(&mut self) {
        self.release();
    }
}

impl ReaderCore {
    fn reserve(
        &self,
        cursor: &mut u64,
        destination: *mut u8,
        count: u32,
    ) -> Result<(ReadRequest, ReadLease)> {
        if count != 0 && destination.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let mut state = lock(&self.source.shared.state);
        ensure_open(&self.source.shared, &state)?;
        if state.pending_reads == MAX_PENDING_READS {
            return Err(Error::from_hresult(MF_E_NOTACCEPTING));
        }
        let count = u64::from(count).min(self.source.shared.total - *cursor) as u32;
        let request = ReadRequest {
            destination: destination as usize,
            offset: *cursor,
            count,
            epoch: self.epoch.load(Ordering::Acquire),
        };
        *cursor += u64::from(count);
        state.pending_reads += 1;
        Ok((
            request,
            ReadLease {
                source: self.source.clone(),
                released: AtomicBool::new(false),
            },
        ))
    }

    fn copy(&self, request: ReadRequest) -> Result<u32> {
        ensure_open(&self.source.shared, &lock(&self.source.shared.state))?;
        if self.epoch.load(Ordering::Acquire) != request.epoch {
            return Err(Error::from_hresult(MF_E_OPERATION_CANCELLED));
        }
        let mut copied = 0usize;
        let mut bytes = [0u8; COPY_BYTES];
        while copied < request.count as usize {
            let count = (request.count as usize - copied).min(bytes.len());
            let offset = request.offset + copied as u64;
            {
                let mut state = lock(&self.source.shared.state);
                loop {
                    ensure_open(&self.source.shared, &state)?;
                    if self.epoch.load(Ordering::Acquire) != request.epoch {
                        return Err(Error::from_hresult(MF_E_OPERATION_CANCELLED));
                    }
                    if state.downloaded >= offset + count as u64 {
                        break;
                    }
                    let (next, _) = self
                        .source
                        .shared
                        .changed
                        .wait_timeout(state, Duration::from_millis(100))
                        .unwrap_or_else(|e| e.into_inner());
                    state = next;
                }
            }
            {
                let reader = lock(&self.source.shared.reader);
                let reader = reader
                    .as_ref()
                    .ok_or_else(|| Error::from_hresult(MF_E_SHUTDOWN))?;
                read_exact_at(reader, &mut bytes[..count], offset)
                    .map_err(|_| Error::from_hresult(E_FAIL))?;
            }
            // Serialize publication with Seek(CANCEL_PENDING_IO) and Close.
            let _cursor = lock(&self.cursor);
            let state = lock(&self.source.shared.state);
            ensure_open(&self.source.shared, &state)?;
            if self.epoch.load(Ordering::Acquire) != request.epoch {
                return Err(Error::from_hresult(MF_E_OPERATION_CANCELLED));
            }
            // SAFETY: BeginRead/Read's contract keeps the caller's count-byte
            // allocation alive through completion. copied+count is bounded by
            // that request, and cancellation/close cannot race this copy.
            unsafe {
                ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (request.destination as *mut u8).add(copied),
                    count,
                )
            };
            copied += count;
        }
        Ok(copied as u32)
    }

    fn seek(&self, origin: MFBYTESTREAM_SEEK_ORIGIN, offset: i64, flags: u32) -> Result<u64> {
        if flags & !MFBYTESTREAM_SEEK_FLAG_CANCEL_PENDING_IO != 0 {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let mut cursor = lock(&self.cursor);
        ensure_open(&self.source.shared, &lock(&self.source.shared.state))?;
        let base = if origin == msoBegin {
            0
        } else if origin == msoCurrent {
            *cursor
        } else {
            return Err(Error::from_hresult(E_INVALIDARG));
        };
        let target = i128::from(base) + i128::from(offset);
        if target < 0 || target > i128::from(self.source.shared.total) {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        *cursor = target as u64;
        if flags & MFBYTESTREAM_SEEK_FLAG_CANCEL_PENDING_IO != 0 {
            self.epoch.fetch_add(1, Ordering::AcqRel);
            self.source.shared.changed.notify_all();
        }
        Ok(*cursor)
    }
}

#[implement()]
struct ReadTicket {
    owner: u64,
    bytes: AtomicU32,
    completed: AtomicBool,
    ended: AtomicBool,
}

#[implement(IMFAsyncCallback)]
struct ReadWork {
    core: Arc<ReaderCore>,
    request: ReadRequest,
    ticket: ComObject<ReadTicket>,
    lease: ReadLease,
}
impl IMFAsyncCallback_Impl for ReadWork_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn Invoke(&self, outer: Ref<IMFAsyncResult>) -> Result<()> {
        let outer = outer
            .as_ref()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        // SAFETY: MFPutWorkItem owns the inner MFCreateAsyncResult as its state.
        let result: IMFAsyncResult = unsafe { outer.GetState()? }.cast()?;
        let outcome = self.core.copy(self.request);
        let (bytes, status) = match outcome {
            Ok(bytes) => (bytes, HRESULT(0)),
            Err(error) => (0, error.code()),
        };
        self.ticket.bytes.store(bytes, Ordering::Relaxed);
        // SAFETY: This job exclusively completes this native result object.
        unsafe { result.SetStatus(status)? };
        self.ticket.completed.store(true, Ordering::Release);
        self.lease.release();
        // SAFETY: MFInvokeCallback schedules the caller's callback on its MF
        // queue. No mutex or application reference is held across invocation.
        unsafe { MFInvokeCallback(&result) }
    }
}

#[implement(IMFByteStream)]
struct ByteStream {
    core: Arc<ReaderCore>,
}

impl IMFByteStream_Impl for ByteStream_Impl {
    fn GetCapabilities(&self) -> Result<u32> {
        let state = lock(&self.core.source.shared.state);
        ensure_open(&self.core.source.shared, &state)?;
        Ok(MFBYTESTREAM_IS_READABLE
            | MFBYTESTREAM_IS_SEEKABLE
            | MFBYTESTREAM_IS_REMOTE
            | if state.complete {
                MFBYTESTREAM_DOES_NOT_USE_NETWORK
            } else {
                MFBYTESTREAM_IS_PARTIALLY_DOWNLOADED | MFBYTESTREAM_HAS_SLOW_SEEK
            })
    }
    fn GetLength(&self) -> Result<u64> {
        ensure_open(
            &self.core.source.shared,
            &lock(&self.core.source.shared.state),
        )?;
        Ok(self.core.source.shared.total)
    }
    fn SetLength(&self, _length: u64) -> Result<()> {
        Err(Error::from_hresult(MF_E_INVALIDREQUEST))
    }
    fn GetCurrentPosition(&self) -> Result<u64> {
        let cursor = lock(&self.core.cursor);
        ensure_open(
            &self.core.source.shared,
            &lock(&self.core.source.shared.state),
        )?;
        Ok(*cursor)
    }
    fn SetCurrentPosition(&self, position: u64) -> Result<()> {
        let position = i64::try_from(position).map_err(|_| Error::from_hresult(E_INVALIDARG))?;
        self.core.seek(msoBegin, position, 0).map(|_| ())
    }
    fn IsEndOfStream(&self) -> Result<BOOL> {
        self.GetCurrentPosition()
            .map(|position| BOOL::from(position == self.core.source.shared.total))
    }
    fn Read(&self, buffer: *mut u8, count: u32, read: *mut u32) -> Result<()> {
        if read.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        // SAFETY: The COM caller supplies this required initialized out-slot.
        unsafe { *read = 0 };
        let (request, _lease) = self
            .core
            .reserve(&mut lock(&self.core.cursor), buffer, count)?;
        let bytes = self.core.copy(request)?;
        // SAFETY: The synchronous call still owns the caller's out-slot.
        unsafe { *read = bytes };
        Ok(())
    }
    fn BeginRead(
        &self,
        buffer: *mut u8,
        count: u32,
        callback: Ref<IMFAsyncCallback>,
        state: Ref<IUnknown>,
    ) -> Result<()> {
        let callback = callback
            .as_ref()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        let ticket = ComObject::new(ReadTicket {
            owner: self.core.id,
            bytes: AtomicU32::new(0),
            completed: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        });
        let object: IUnknown = ticket.to_interface();
        // SAFETY: MF retains caller callback/state and this owned result ticket.
        let result = unsafe { MFCreateAsyncResult(&object, callback, state.as_ref())? };
        // SAFETY: The new result has not been published to any queue yet.
        unsafe { result.SetStatus(ASYNC_PENDING)? };
        let mut cursor = lock(&self.core.cursor);
        let previous = *cursor;
        let (request, lease) = self.core.reserve(&mut cursor, buffer, count)?;
        let work: IMFAsyncCallback = ReadWork {
            core: Arc::clone(&self.core),
            request,
            ticket,
            lease,
        }
        .into();
        // SAFETY: The private queue retains work/result before this call returns.
        // Cursor serialization allows exact rollback if enqueueing fails.
        if let Err(error) = unsafe { MFPutWorkItem(self.core.queue.0, &work, &result) } {
            *cursor = previous;
            return Err(error);
        }
        Ok(())
    }
    fn EndRead(&self, result: Ref<IMFAsyncResult>) -> Result<u32> {
        let result = result
            .as_ref()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        // SAFETY: Read-only query; cast_object rejects foreign/non-Rust objects.
        let object = unsafe { result.GetObject()? };
        let ticket = object.cast_object::<ReadTicket>()?;
        if ticket.owner != self.core.id
            || !ticket.completed.load(Ordering::Acquire)
            || ticket.ended.swap(true, Ordering::AcqRel)
        {
            return Err(Error::from_hresult(MF_E_INVALIDREQUEST));
        }
        // SAFETY: The matching ticket was published after SetStatus completed.
        unsafe { result.GetStatus()? };
        Ok(ticket.bytes.load(Ordering::Relaxed))
    }
    fn Write(&self, _buffer: *const u8, _count: u32) -> Result<u32> {
        Err(Error::from_hresult(MF_E_INVALIDREQUEST))
    }
    fn BeginWrite(
        &self,
        _buffer: *const u8,
        _count: u32,
        _callback: Ref<IMFAsyncCallback>,
        _state: Ref<IUnknown>,
    ) -> Result<()> {
        Err(Error::from_hresult(MF_E_INVALIDREQUEST))
    }
    fn EndWrite(&self, _result: Ref<IMFAsyncResult>) -> Result<u32> {
        Err(Error::from_hresult(MF_E_INVALIDREQUEST))
    }
    fn Seek(&self, origin: MFBYTESTREAM_SEEK_ORIGIN, offset: i64, flags: u32) -> Result<u64> {
        self.core.seek(origin, offset, flags)
    }
    fn Flush(&self) -> Result<()> {
        ensure_open(
            &self.core.source.shared,
            &lock(&self.core.source.shared.state),
        )
    }
    fn Close(&self) -> Result<()> {
        self.core.source.close();
        Ok(())
    }
}

impl Drop for ByteStream {
    fn drop(&mut self) {
        self.core.source.close();
    }
}

fn ensure_open(shared: &Shared, state: &DataState) -> Result<()> {
    if state.closed {
        return Err(Error::from_hresult(MF_E_SHUTDOWN));
    }
    // Once the producer has completed, the spool is a self-contained source.
    // Starting a speculative next transfer must not cancel its active decoder;
    // explicit SourceHandle::close still shuts it down via state.closed above.
    if !state.complete && shared.cancel.load(Ordering::Acquire) {
        return Err(Error::from_hresult(MF_E_OPERATION_CANCELLED));
    }
    if state.failed {
        return Err(Error::from_hresult(E_FAIL));
    }
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests;
