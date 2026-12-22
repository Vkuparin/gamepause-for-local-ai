//! The supervisor's Win32 side: launch without a console, follow the exact
//! process tree, end it, close chosen programs and bound the log. It keeps a
//! handle on every tracked process, so Windows cannot give its id to another
//! process while the tree is followed.
use super::{Host, Member, memory};
use crate::{
    custom_engine::{
        CustomProfile, Launcher, ProgramToClose, answers_api, build_quiet_command,
        command_line_path, resolve_plan,
    },
    process_session::{
        Found,
        native::{
            self, Handle, created_at, image, inventory_identity, is_system_conhost, open_live,
            verify_identity,
        },
    },
};
use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    ffi::c_void,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::windows::io::AsRawHandle,
    path::Path,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        FILETIME, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HWND, INVALID_HANDLE_VALUE, LPARAM,
        SetHandleInformation, WAIT_OBJECT_0,
    },
    Security::{
        EqualSid, GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation,
        TokenUser,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        RemoteDesktop::ProcessIdToSessionId,
        SystemInformation::GetSystemTimeAsFileTime,
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList,
            OpenProcessToken, OpenThread, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, ResumeThread,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, THREAD_SUSPEND_RESUME, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
        WM_CLOSE,
    },
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        information: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

/// The server's log is rotated here, with one older file kept.
const LOG_LIMIT: u64 = 64 * 1024 * 1024;
const STOP_WAIT: Duration = Duration::from_secs(2);
const MAX_MEMBERS: usize = 512;

/// Handles of one launched tree, by process id and creation time.
type Pins = HashMap<(u32, u64), Handle>;

#[derive(Default)]
pub struct WindowsHost {
    trees: HashMap<String, Pins>,
}
// The handles are process-wide and only used through `&mut self`.
unsafe impl Send for WindowsHost {}

impl Host for WindowsHost {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn age(&self, member: &Member) -> Duration {
        let mut now: FILETIME = unsafe { std::mem::zeroed() };
        unsafe { GetSystemTimeAsFileTime(&mut now) };
        let now = (u64::from(now.dwHighDateTime) << 32) | u64::from(now.dwLowDateTime);
        Duration::from_secs(now.saturating_sub(member.created_at) / 10_000_000)
    }
    fn listeners(&mut self, port: u16) -> Result<Vec<u32>> {
        native::listener_owners(port)
    }
    fn answers(&mut self, profile: &CustomProfile) -> Option<bool> {
        answers_api(profile)
    }
    fn launch(
        &mut self,
        id: &str,
        launcher: &Launcher,
        log: &Path,
        record: &mut dyn FnMut(&Member) -> Result<()>,
    ) -> Result<()> {
        let (process, thread, member) = create_suspended(launcher, log)?;
        let released = record(&member).and_then(|()| {
            if unsafe { ResumeThread(thread.0) } == u32::MAX {
                bail!("Windows could not let the launcher run");
            }
            Ok(())
        });
        if released.is_err() {
            // It never ran, so ending it interrupts nothing.
            unsafe {
                TerminateProcess(process.0, 1);
                WaitForSingleObject(process.0, 2_000);
            }
            return released;
        }
        self.trees.insert(
            id.to_owned(),
            Pins::from([((member.pid, member.created_at), process)]),
        );
        Ok(())
    }
    fn resume(&mut self, member: &Member) -> Result<()> {
        resume_threads(member)
    }
    fn tree(&mut self, id: &str, known: &[Member]) -> Result<Vec<Member>> {
        follow(self.trees.entry(id.to_owned()).or_default(), known)
    }
    fn stop(&mut self, id: &str, known: &[Member]) -> Result<Vec<Member>> {
        let pins = self.trees.entry(id.to_owned()).or_default();
        let deadline = Instant::now() + STOP_WAIT;
        let mut known = known.to_vec();
        loop {
            // The launcher comes first, so it cannot start a replacement.
            let alive = follow(pins, &known)?;
            if alive.is_empty() {
                return Ok(alive);
            }
            for member in &alive {
                // Refusals show as members that stay alive.
                let _ = native::terminate_exact(&found(member), None);
            }
            if Instant::now() >= deadline {
                return follow(pins, &alive);
            }
            known = alive;
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn release(&mut self, id: &str) {
        self.trees.remove(id);
    }
    fn available_ram_mib(&mut self) -> Result<u64> {
        memory::available_ram_mib()
    }
    fn gpu_used_mib(&mut self) -> Result<u64> {
        memory::gpu_used_mib()
    }
    fn instances(&mut self, program: &ProgramToClose) -> Result<Vec<Member>> {
        let own = std::process::id();
        let session = session_of(own).context("The Windows session is unknown")?;
        let user = Token::of(unsafe { GetCurrentProcess() })?;
        let mut found = Vec::new();
        for process in processes()? {
            // A process that cannot be inspected is not one to close.
            if process.pid == own
                || !process.name.eq_ignore_ascii_case(program.name())
                || session_of(process.pid) != Some(session)
                || !user.owns_unelevated(process.pid)
            {
                continue;
            }
            if let Ok(Some((path, created_at))) = inventory_identity(process.pid)
                && created_at == process.created_at
                && program.matches(&path)
            {
                found.push(Member {
                    pid: process.pid,
                    created_at,
                    path,
                });
            }
        }
        Ok(found)
    }
    fn alive(&mut self, member: &Member) -> bool {
        native::alive(&found(member)).unwrap_or(true)
    }
    fn ask_to_close(&mut self, member: &Member) -> Result<()> {
        let Some(handle) = open_live(
            member.pid,
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
        )?
        else {
            return Ok(());
        };
        verify_identity(&handle, &found(member))?;
        let mut windows = Windows {
            pid: member.pid,
            visible: Vec::new(),
            hidden: Vec::new(),
        };
        unsafe { EnumWindows(Some(collect_window), &raw mut windows as LPARAM) };
        // A program in the tray may only have hidden windows left.
        let targets = if windows.visible.is_empty() {
            windows.hidden
        } else {
            windows.visible
        };
        let mut asked = 0;
        for window in targets {
            asked += u32::from(unsafe { PostMessageW(window, WM_CLOSE, 0, 0) } != 0);
        }
        if asked == 0 {
            bail!("it has no window that accepts a close request");
        }
        Ok(())
    }
    fn force_end(&mut self, member: &Member) -> Result<()> {
        native::terminate_exact(&found(member), None)
    }
    fn rotate_log(&mut self, log: &Path) -> Result<()> {
        rotate(log, LOG_LIMIT)
    }
}

fn found(member: &Member) -> Found {
    Found {
        pid: member.pid,
        created_at: member.created_at,
        parent: 0,
        path: member.path.clone(),
    }
}
fn exited(handle: &Handle) -> bool {
    let state = unsafe { WaitForSingleObject(handle.0, 0) };
    state == WAIT_OBJECT_0
}

// --- Launch ----------------------------------------------------------------

/// Create the launcher without a window and without letting it run. Its
/// output goes to the log and its input is empty; no other handle of this
/// process is inherited.
fn create_suspended(launcher: &Launcher, log: &Path) -> Result<(Handle, Handle, Member)> {
    let plan = resolve_plan(&launcher.path, launcher.working_dir.as_deref())?;
    let (application, line) = build_quiet_command(&plan)?;
    let output = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .context("The server's log could not be opened")?;
    let input = File::open("NUL").context("Windows has no empty input")?;
    let inherited = [
        input.as_raw_handle() as HANDLE,
        output.as_raw_handle() as HANDLE,
    ];
    for handle in inherited {
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            bail!("The server's log could not be passed on");
        }
    }
    let mut size = 0;
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
    let mut attributes = vec![0usize; size.div_ceil(size_of::<usize>()).max(1)];
    let list = attributes.as_mut_ptr().cast::<c_void>();
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
        bail!("Windows could not prepare the launch");
    }
    let application = crate::wide(&application.to_string_lossy());
    let mut line = crate::wide(&line);
    // cmd.exe refuses an extended-length working directory.
    let directory = crate::wide(&command_line_path(&plan.working_dir));
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = inherited[0];
    startup.StartupInfo.hStdOutput = inherited[1];
    startup.StartupInfo.hStdError = inherited[1];
    startup.lpAttributeList = list;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let created = unsafe {
        let created = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inherited.as_ptr().cast(),
            size_of_val(&inherited),
            std::ptr::null_mut(),
            std::ptr::null(),
        ) != 0
            && CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT,
                std::ptr::null(),
                directory.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            ) != 0;
        let error = std::io::Error::last_os_error();
        DeleteProcThreadAttributeList(list);
        if created { Ok(()) } else { Err(error) }
    };
    created.context("Windows could not start the launcher")?;
    let (handle, thread) = (Handle(process.hProcess), Handle(process.hThread));
    let identity = created_at(&handle).and_then(|created_at| {
        Ok(Member {
            pid: process.dwProcessId,
            created_at,
            path: image(&handle)?,
        })
    });
    match identity {
        Ok(member) => Ok((handle, thread, member)),
        Err(error) => {
            unsafe { TerminateProcess(handle.0, 1) };
            Err(error)
        }
    }
}

/// Resume a launcher whose GamePause ended between creating and resuming it.
/// A thread that already runs is not affected.
fn resume_threads(member: &Member) -> Result<()> {
    let Some(process) = open_live(
        member.pid,
        PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
    )?
    else {
        return Ok(());
    };
    if created_at(&process)? != member.created_at || exited(&process) {
        return Ok(());
    }
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == INVALID_HANDLE_VALUE {
        bail!("Could not list threads");
    }
    let snapshot = Handle(raw);
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut more = unsafe { Thread32First(snapshot.0, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == member.pid {
            let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if raw.is_null() {
                bail!("The launcher could not be resumed");
            }
            let thread = Handle(raw);
            if unsafe { ResumeThread(thread.0) } == u32::MAX {
                bail!("The launcher could not be resumed");
            }
        }
        more = unsafe { Thread32Next(snapshot.0, &mut entry) } != 0;
    }
    native::enumeration_finished(unsafe { GetLastError() })
}

// --- Process tree ----------------------------------------------------------

struct Listed {
    pid: u32,
    parent: u32,
    created_at: u64,
    name: String,
}
/// Every process with its creation time, without opening any of them: an id
/// reused by a protected process must not read as "unknown".
fn processes() -> Result<Vec<Listed>> {
    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    let mut bytes = 1024 * 1024;
    let buffer = loop {
        let mut buffer = vec![0u64; bytes / size_of::<u64>()];
        let mut needed = 0;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
                &mut needed,
            )
        };
        match status {
            0 => break buffer,
            LENGTH_MISMATCH if bytes < MAX_BYTES => bytes *= 2,
            _ => bail!("Could not list running processes"),
        }
    };
    parse_processes(&buffer)
}
/// `SYSTEM_PROCESS_INFORMATION` entries of 64-bit Windows.
#[cfg(target_pointer_width = "64")]
fn parse_processes(buffer: &[u64]) -> Result<Vec<Listed>> {
    const ENTRY: usize = 0x60;
    let base = buffer.as_ptr().cast::<u8>();
    let length = size_of_val(buffer);
    let mut listed = Vec::new();
    let mut offset = 0usize;
    loop {
        if offset.checked_add(ENTRY).is_none_or(|end| end > length) {
            bail!("The process list is incomplete");
        }
        // Inside the buffer, as checked above; unaligned reads are allowed.
        let (next, created_at, name_bytes, name_at, pid, parent) = unsafe {
            let at = base.add(offset);
            (
                at.cast::<u32>().read_unaligned() as usize,
                at.add(0x20).cast::<u64>().read_unaligned(),
                at.add(0x38).cast::<u16>().read_unaligned() as usize,
                at.add(0x40).cast::<usize>().read_unaligned(),
                at.add(0x50).cast::<usize>().read_unaligned() as u32,
                at.add(0x58).cast::<usize>().read_unaligned() as u32,
            )
        };
        let start = name_at.wrapping_sub(base as usize);
        let name = if name_at != 0
            && start
                .checked_add(name_bytes)
                .is_some_and(|end| end <= length)
        {
            let units: Vec<u16> = (0..name_bytes / 2)
                .map(|unit| unsafe { base.add(start + unit * 2).cast::<u16>().read_unaligned() })
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            String::new()
        };
        listed.push(Listed {
            pid,
            parent,
            created_at,
            name,
        });
        if next == 0 {
            return Ok(listed);
        }
        offset += next;
    }
}

/// The living members of a launched tree, the launcher first. New children
/// are found through every member, including one that exited since the last
/// look: its handle kept its id from being reused.
fn follow(pins: &mut Pins, known: &[Member]) -> Result<Vec<Member>> {
    let mut paths: HashMap<(u32, u64), String> = known
        .iter()
        .map(|member| ((member.pid, member.created_at), member.path.clone()))
        .collect();
    let mut order: Vec<(u32, u64)> = known
        .iter()
        .map(|member| (member.pid, member.created_at))
        .collect();
    let running = processes()?;
    for key in &order {
        if pins.contains_key(key)
            || !running
                .iter()
                .any(|listed| (listed.pid, listed.created_at) == *key)
        {
            continue;
        }
        if let Some(handle) = open_live(
            key.0,
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
        )? && created_at(&handle)? == key.1
        {
            pins.insert(*key, handle);
        }
    }
    // Whatever a member that is gone by now has started is in the next list,
    // which is read with every id pinned, so its edges are exact.
    let gone: Vec<_> = pins
        .iter()
        .filter(|(_, handle)| exited(handle))
        .map(|(key, _)| *key)
        .collect();
    let running = processes()?;
    let mut index = 0;
    while index < order.len() {
        let parent = order[index];
        index += 1;
        if !pins.contains_key(&parent) {
            continue;
        }
        for child in &running {
            let key = (child.pid, child.created_at);
            if child.parent != parent.0
                || child.pid == parent.0
                || child.created_at < parent.1
                || order.contains(&key)
            {
                continue;
            }
            let Some(handle) = open_live(
                child.pid,
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            )?
            else {
                continue;
            };
            if created_at(&handle)? != child.created_at {
                continue;
            }
            let path = match image(&handle) {
                Ok(path) => path,
                Err(_) if exited(&handle) => String::new(),
                Err(error) => return Err(error),
            };
            // The console host of a windowless launch exits with it.
            if is_system_conhost(&path) {
                continue;
            }
            if order.len() >= MAX_MEMBERS {
                bail!("The started server has too many processes");
            }
            paths.insert(key, path);
            pins.insert(key, handle);
            order.push(key);
        }
    }
    pins.retain(|key, _| !gone.contains(key));
    Ok(order
        .into_iter()
        .filter(|key| pins.contains_key(key))
        .map(|key| Member {
            pid: key.0,
            created_at: key.1,
            path: paths.remove(&key).unwrap_or_default(),
        })
        .collect())
}

// --- Programs to close -----------------------------------------------------

fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

/// The user of a process and whether it runs elevated.
struct Token {
    user: Vec<usize>,
    elevated: bool,
}
impl Token {
    fn of(process: HANDLE) -> Result<Self> {
        let mut raw = std::ptr::null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
            bail!("The process owner is unknown");
        }
        let token = Handle(raw);
        let mut bytes = 0;
        unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut bytes) };
        if bytes == 0 || bytes > 65536 {
            bail!("The process owner is unknown");
        }
        let mut user = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 1 };
        let mut size = 0;
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                user.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            )
        } == 0
            || unsafe {
                GetTokenInformation(
                    token.0,
                    TokenElevation,
                    (&raw mut elevation).cast(),
                    size_of::<TOKEN_ELEVATION>() as u32,
                    &mut size,
                )
            } == 0
        {
            bail!("The process owner is unknown");
        }
        Ok(Self {
            user,
            elevated: elevation.TokenIsElevated != 0,
        })
    }
    fn owns_unelevated(&self, pid: u32) -> bool {
        let Ok(Some(process)) = open_live(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
            return false;
        };
        let Ok(other) = Token::of(process.0) else {
            return false;
        };
        let sid = |token: &Self| unsafe { (*token.user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        !other.elevated && unsafe { EqualSid(sid(self), sid(&other)) } != 0
    }
}

struct Windows {
    pid: u32,
    visible: Vec<HWND>,
    hidden: Vec<HWND>,
}
unsafe extern "system" fn collect_window(window: HWND, found: LPARAM) -> i32 {
    unsafe {
        // Valid for the synchronous EnumWindows call that passed it.
        let found = &mut *(found as *mut Windows);
        let mut owner = 0u32;
        GetWindowThreadProcessId(window, &mut owner);
        if owner == found.pid && GetWindow(window, GW_OWNER).is_null() {
            if IsWindowVisible(window) != 0 {
                found.visible.push(window);
            } else {
                found.hidden.push(window);
            }
        }
    }
    1
}

// --- Log -------------------------------------------------------------------

/// Copy the log to `<name>.old.log` and empty it. The server keeps writing
/// through its own append handle, which continues at the new end.
fn rotate(log: &Path, limit: u64) -> Result<()> {
    let length = match std::fs::metadata(log) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if length < limit {
        return Ok(());
    }
    let mut source = OpenOptions::new().read(true).write(true).open(log)?;
    // It can have grown past the limit while GamePause was not running.
    source.seek(SeekFrom::Start(length - limit))?;
    let mut old = File::create(log.with_extension("old.log"))?;
    std::io::copy(&mut (&source).take(limit), &mut old)?;
    source.set_len(0)?;
    Ok(())
}

#[cfg(test)]
mod tests;
