//! Synchronous facade over cancellable Windows byte-pipe I/O.
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_IO_PENDING, WAIT_TIMEOUT},
    Storage::FileSystem::{FILE_FLAG_OVERLAPPED, ReadFile, SECURITY_IDENTIFICATION, WriteFile},
    System::IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
};

pub(super) struct Pipe {
    file: File,
    read_ms: AtomicU32,
    write_ms: AtomicU32,
    pub(super) poll_reads: bool,
    pub(super) deadline: Option<Instant>,
}

enum Transfer<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

fn millis(duration: Duration) -> u32 {
    duration
        .as_nanos()
        .div_ceil(1_000_000)
        .min((u32::MAX - 1) as u128) as u32
}

fn timeout(duration: Option<Duration>) -> io::Result<u32> {
    match duration {
        None => Ok(u32::MAX),
        Some(Duration::ZERO) => Err(io::ErrorKind::InvalidInput.into()),
        Some(d) => Ok(millis(d)),
    }
}

impl Pipe {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(path)?;
        Ok(Self {
            file,
            read_ms: AtomicU32::new(u32::MAX),
            write_ms: AtomicU32::new(u32::MAX),
            poll_reads: false,
            deadline: None,
        })
    }

    pub(super) fn read_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.read_ms.store(timeout(value)?, Relaxed);
        Ok(())
    }

    pub(super) fn write_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.write_ms.store(timeout(value)?, Relaxed);
        Ok(())
    }

    fn transfer(&mut self, buffer: Transfer<'_>) -> io::Result<usize> {
        let (size, timeout) = match &buffer {
            Transfer::Read(buf) => (buf.len(), &self.read_ms),
            Transfer::Write(buf) => (buf.len(), &self.write_ms),
        };
        if size == 0 {
            return Ok(0);
        }
        let mut ms = timeout.load(Relaxed);
        if let Some(deadline) = self.deadline {
            ms = ms.min(millis(deadline.saturating_duration_since(Instant::now())));
            if ms == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        let handle = self.file.as_raw_handle();
        let size = size.min(u32::MAX as usize) as u32;
        let mut op = OVERLAPPED::default();
        let mut done = 0;
        // SAFETY: &mut self serializes transfers on this unshared file handle,
        // so the handle itself signals completion. The caller's slice and op
        // must stay live through completion, even if cancellation loses a race.
        unsafe {
            let ok = match buffer {
                Transfer::Read(buf) => ReadFile(handle, buf.as_mut_ptr(), size, &mut done, &mut op),
                Transfer::Write(buf) => WriteFile(handle, buf.as_ptr(), size, &mut done, &mut op),
            };
            if ok != 0 {
                return Ok(done as usize);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(err);
            }
            if GetOverlappedResultEx(handle, &op, &mut done, ms, 0) != 0 {
                return Ok(done as usize);
            }
            let err = io::Error::last_os_error();
            CancelIoEx(handle, &op);
            GetOverlappedResult(handle, &op, &mut done, 1);
            if err.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(err)
        }
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.poll_reads && !buf.is_empty() {
            let mut available = 0;
            // This stream has a single reader, so bytes reported by PeekNamedPipe
            // cannot be consumed by another task before ReadFile.
            if unsafe {
                windows_sys::Win32::System::Pipes::PeekNamedPipe(
                    self.file.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut available,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if available == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
        }
        self.transfer(Transfer::Read(buf))
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(Transfer::Write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        // No userspace buffering. FlushFileBuffers would wait for the peer to read.
        Ok(())
    }
}
