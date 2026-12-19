//! Per-user named pipe transport for the hold interface: one JSON line in, one
//! JSON line out, one client at a time. The pipe refuses remote clients and
//! admits only the current Windows user and SYSTEM. Every wait is bounded, so
//! a client that stalls cannot keep the interface from the next one.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};

/// Longest accepted request line.
pub const MAX_REQUEST: usize = 4096;
/// Longest answer a client reads.
const MAX_REPLY: usize = 64 * 1024;
/// Time one client gets for each of: sending its request, taking the answer,
/// closing its end.
const CLIENT_DEADLINE: Duration = Duration::from_secs(2);
/// How long a client waits for its turn.
const BUSY_DEADLINE: Duration = Duration::from_secs(10);

struct Owned(HANDLE);
// Kernel handles carry no thread affinity.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
fn event() -> Result<Owned> {
    let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if handle.is_null() {
        return Err(Error::last_os_error());
    }
    Ok(Owned(handle))
}

/// The current user's SID in text form.
fn user_sid() -> Result<String> {
    let mut raw = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(Error::last_os_error());
    }
    let token = Owned(raw);
    let mut bytes = 0;
    unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut bytes) };
    if bytes == 0 || bytes > 65536 {
        return Err(Error::from(ErrorKind::InvalidData));
    }
    let mut data = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let mut text = std::ptr::null_mut();
    unsafe {
        if GetTokenInformation(
            token.0,
            TokenUser,
            data.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        ) == 0
            || ConvertSidToStringSidW((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)
                == 0
        {
            return Err(Error::last_os_error());
        }
        let length = (0..).take_while(|index| *text.add(*index) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(sid)
    }
}
/// The one pipe every program of this Windows user can find.
pub fn name() -> Result<String> {
    Ok(format!(r"\\.\pipe\GamePause.Hold.v1.{}", user_sid()?))
}

/// Create the only instance of the pipe, open to this user and SYSTEM.
fn create(name: &str) -> Result<Owned> {
    let sddl = crate::wide(&format!("D:P(A;;GA;;;{})(A;;GA;;;SY)", user_sid()?));
    let mut descriptor = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let raw = unsafe {
        CreateNamedPipeW(
            crate::wide(name).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            MAX_REPLY as u32,
            MAX_REQUEST as u32,
            0,
            &attributes,
        )
    };
    let error = Error::last_os_error();
    unsafe { LocalFree(descriptor) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(error);
    }
    Ok(Owned(raw))
}

/// Serves requests until dropped.
pub struct Server {
    stop: Arc<Owned>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Server {
    /// Fails when the pipe already exists, for example because another
    /// GamePause instance of the same user serves it.
    pub fn start(
        name: &str,
        mut handle: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(event()?);
        let connection = Connection {
            pipe: create(name)?,
            done: event()?,
            stop: stop.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("hold-interface".into())
            .spawn(move || {
                loop {
                    let result = connection
                        .accept()
                        .and_then(|()| connection.serve(&mut handle));
                    unsafe { DisconnectNamedPipe(connection.pipe.0) };
                    // The short wait matters only if accepting keeps failing.
                    let pause = if result.is_ok() { 0 } else { 5 };
                    if unsafe { WaitForSingleObject(connection.stop.0, pause) } == WAIT_OBJECT_0 {
                        break;
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        unsafe { SetEvent(self.stop.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Connection {
    pipe: Owned,
    done: Owned,
    stop: Arc<Owned>,
}
impl Connection {
    /// Run one overlapped call to completion, the deadline or shutdown. It
    /// returns only once Windows has finished with the caller's buffer.
    fn run(
        &self,
        deadline: Option<Instant>,
        start: impl FnOnce(&mut OVERLAPPED) -> i32,
    ) -> Result<usize> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.done.0,
            ..Default::default()
        };
        unsafe { ResetEvent(self.done.0) };
        if start(&mut overlapped) == 0 {
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => return Ok(0),
                ERROR_IO_PENDING => (),
                error => return Err(Error::from_raw_os_error(error as i32)),
            }
        }
        let wait = deadline.map_or(INFINITE, |deadline| {
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32
        });
        let waited =
            unsafe { WaitForMultipleObjects(2, [self.stop.0, self.done.0].as_ptr(), 0, wait) };
        let finished = waited == WAIT_OBJECT_0 + 1;
        let mut moved = 0;
        let ok = unsafe {
            if !finished {
                CancelIoEx(self.pipe.0, &overlapped);
            }
            GetOverlappedResult(self.pipe.0, &overlapped, &mut moved, 1)
        };
        let error = Error::last_os_error();
        if !finished {
            return Err(Error::from(if waited == WAIT_OBJECT_0 {
                ErrorKind::Interrupted
            } else {
                ErrorKind::TimedOut
            }));
        }
        if ok == 0 {
            Err(error)
        } else {
            Ok(moved as usize)
        }
    }
    fn accept(&self) -> Result<()> {
        self.run(None, |overlapped| unsafe {
            ConnectNamedPipe(self.pipe.0, overlapped)
        })
        .map(drop)
    }
    fn read(&self, buffer: &mut [u8], deadline: Instant) -> Result<usize> {
        self.run(Some(deadline), |overlapped| unsafe {
            ReadFile(
                self.pipe.0,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                overlapped,
            )
        })
    }
    fn serve(&self, handle: &mut impl FnMut(&[u8]) -> Vec<u8>) -> Result<()> {
        let deadline = Instant::now() + CLIENT_DEADLINE;
        let mut request = Vec::new();
        let mut buffer = [0u8; MAX_REQUEST];
        let line = loop {
            let count = self.read(&mut buffer, deadline)?;
            if count == 0 {
                return Err(Error::from(ErrorKind::UnexpectedEof));
            }
            request.extend_from_slice(&buffer[..count]);
            if let Some(end) = request.iter().position(|byte| *byte == b'\n') {
                break &request[..end];
            }
            if request.len() >= MAX_REQUEST {
                // Too long to be a request; answered as malformed.
                break &[][..];
            }
        };
        let mut reply = handle(line);
        reply.push(b'\n');
        let deadline = Instant::now() + CLIENT_DEADLINE;
        let mut sent = 0;
        while sent < reply.len() {
            let rest = &reply[sent..];
            sent += self.run(Some(deadline), |overlapped| unsafe {
                WriteFile(
                    self.pipe.0,
                    rest.as_ptr(),
                    rest.len() as u32,
                    std::ptr::null_mut(),
                    overlapped,
                )
            })?;
        }
        // Disconnecting discards what the client has not read yet, so wait
        // until it closes its end.
        let deadline = Instant::now() + CLIENT_DEADLINE;
        while self
            .read(&mut buffer, deadline)
            .is_ok_and(|count| count > 0)
        {}
        Ok(())
    }
}

/// Send one request line and return the answer line.
pub fn request(name: &str, line: &str) -> Result<String> {
    use std::os::windows::fs::OpenOptionsExt;
    let started = Instant::now();
    let mut pipe = loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            // The server may learn who is calling, never act as the caller.
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(name)
        {
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && started.elapsed() < BUSY_DEADLINE =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => break other?,
        }
    };
    pipe.write_all(format!("{line}\n").as_bytes())?;
    let mut reply = Vec::new();
    let mut buffer = [0u8; 4096];
    let end = loop {
        let count = pipe.read(&mut buffer)?;
        if count == 0 || reply.len() > MAX_REPLY {
            return Err(Error::from(ErrorKind::UnexpectedEof));
        }
        reply.extend_from_slice(&buffer[..count]);
        if let Some(end) = reply.iter().position(|byte| *byte == b'\n') {
            break end;
        }
    };
    reply.truncate(end);
    String::from_utf8(reply).map_err(|_| Error::from(ErrorKind::InvalidData))
}
