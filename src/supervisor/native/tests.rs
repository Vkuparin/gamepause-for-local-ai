//! Real processes, all of them harmless: `ping` of this computer behind a
//! script, and a child of this test program with a hidden window.
use super::*;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, MSG,
};

static SERIAL: AtomicU64 = AtomicU64::new(0);

struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!(
            "gamepause-launch-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(folder.join("work")).unwrap();
        Self(folder)
    }
    fn script(&self, text: &str) -> Launcher {
        let path = self.0.join("start server.cmd");
        std::fs::write(&path, text.replace('\n', "\r\n")).unwrap();
        Launcher {
            path: path.to_string_lossy().into_owned(),
            working_dir: Some(self.0.join("work").to_string_lossy().into_owned()),
        }
    }
    fn log(&self) -> PathBuf {
        self.0.join("managed-x.log")
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}
const LONG: &str = "ping -n 60 127.0.0.1 >nul";

#[test]
fn a_launched_tree_is_logged_followed_and_stopped() {
    let folder = Folder::new();
    let launcher = folder.script(&format!(
        "echo secret-in-a-command>nul\necho here: %CD%\necho problem 1>&2\n{LONG}\n"
    ));
    let mut host = WindowsHost::default();
    let mut root = None;
    host.launch("x", &launcher, &folder.log(), &mut |member| {
        root = Some(member.clone());
        Ok(())
    })
    .unwrap();
    let mut known = vec![root.unwrap()];
    assert!(host.age(&known[0]) < Duration::from_secs(20));
    until("the script's child", || {
        known = host.tree("x", &known).unwrap();
        known.len() == 2
    });
    assert!(known[1].path.to_ascii_lowercase().ends_with(r"\ping.exe"));
    let log = std::fs::read_to_string(folder.log()).unwrap();
    assert!(log.contains("here: ") && log.contains(r"\work"), "{log}");
    assert!(log.contains("problem"), "{log}");
    // Batch echo is off, so command lines never reach the log.
    assert!(!log.contains("secret-in-a-command"), "{log}");
    // A restarted GamePause has only the record.
    let mut later = WindowsHost::default();
    assert_eq!(later.tree("x", &known).unwrap(), known);
    // The launcher ends, its child is still followed.
    native::terminate_exact(&found(&known[0]), None).unwrap();
    until("the launcher's end", || {
        later.tree("x", &known).unwrap() == known[1..]
    });
    assert!(host.stop("x", &known).unwrap().is_empty());
    assert!(later.tree("x", &known).unwrap().is_empty());
}

#[test]
fn a_launch_that_was_not_recorded_never_runs() {
    let folder = Folder::new();
    let launcher = folder.script("echo it ran\n");
    let mut host = WindowsHost::default();
    let mut created = None;
    let failed = host.launch("x", &launcher, &folder.log(), &mut |member| {
        created = Some(member.clone());
        bail!("disk full")
    });
    assert!(failed.is_err());
    assert!(!host.alive(&created.unwrap()));
    assert_eq!(std::fs::read_to_string(folder.log()).unwrap(), "");
}

#[test]
fn a_launch_left_suspended_is_resumed_from_its_record() {
    let folder = Folder::new();
    let launcher = folder.script("echo it ran\n");
    let (process, thread, member) = create_suspended(&launcher, &folder.log()).unwrap();
    drop((process, thread));
    let mut host = WindowsHost::default();
    assert_eq!(
        host.tree("x", std::slice::from_ref(&member)).unwrap().len(),
        1
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(std::fs::read_to_string(folder.log()).unwrap(), "");
    host.resume(&member).unwrap();
    until("the script's end", || !host.alive(&member));
    assert!(
        std::fs::read_to_string(folder.log())
            .unwrap()
            .contains("it ran")
    );
    // Gone, and its id may already belong to someone else.
    host.resume(&member).unwrap();
}

#[test]
fn a_reused_process_id_is_not_the_recorded_process() {
    let own = processes()
        .unwrap()
        .into_iter()
        .find(|listed| listed.pid == std::process::id())
        .unwrap();
    let member = Member {
        pid: own.pid,
        created_at: own.created_at - 1,
        path: "x".into(),
    };
    let mut host = WindowsHost::default();
    assert!(
        host.tree("x", std::slice::from_ref(&member))
            .unwrap()
            .is_empty()
    );
    // System processes cannot be opened, which must not read as unknown.
    assert!(
        host.tree("x", &[Member { pid: 4, ..member }])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_full_log_is_moved_aside_while_the_server_writes_on() {
    use std::io::Write;
    let folder = Folder::new();
    let log = folder.log();
    let mut server = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    server.write_all(b"0123456789").unwrap();
    rotate(&log, 11).unwrap();
    assert!(!folder.0.join("managed-x.old.log").exists());
    // Only the newest part of an oversized log is kept.
    rotate(&log, 4).unwrap();
    server.write_all(b"new").unwrap();
    let read = |name: &str| std::fs::read_to_string(folder.0.join(name)).unwrap();
    assert_eq!(read("managed-x.old.log"), "6789");
    assert_eq!(read("managed-x.log"), "new");
    rotate(&log, 3).unwrap();
    assert_eq!(read("managed-x.old.log"), "new");
}

/// Child process of the next test: one hidden window, until it is closed.
#[test]
#[ignore = "child process of a_program_is_asked_to_close_and_can_be_ended"]
fn closable_child() {
    let class = crate::wide("STATIC");
    unsafe {
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        assert!(!window.is_null());
        println!("ready");
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            if message.message == WM_CLOSE && std::env::var_os("GAMEPAUSE_TEST_STUBBORN").is_none()
            {
                return;
            }
            if message.message != WM_CLOSE {
                DispatchMessageW(&message);
            }
        }
    }
}
fn spawn_child(stubborn: bool) -> std::process::Child {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "supervisor::native::tests::closable_child",
            "--ignored",
            "--nocapture",
        ])
        .stdout(Stdio::piped());
    if stubborn {
        command.env("GAMEPAUSE_TEST_STUBBORN", "1");
    }
    let mut child = command.spawn().unwrap();
    let mut seen = String::new();
    let output = child.stdout.as_mut().unwrap();
    while !seen.contains("ready") {
        let mut byte = [0];
        assert_eq!(output.read(&mut byte).unwrap(), 1, "{seen}");
        seen.push(byte[0] as char);
    }
    child
}

#[test]
fn a_program_is_asked_to_close_and_can_be_ended() {
    let path = std::env::current_exe().unwrap();
    let program = ProgramToClose {
        path: path.to_string_lossy().into_owned(),
        by_name: false,
        force: true,
    };
    let mut host = WindowsHost::default();
    for stubborn in [false, true] {
        let mut child = spawn_child(stubborn);
        // Never this program itself, although it is the same executable.
        let found = host.instances(&program).unwrap();
        assert!(found.iter().all(|member| member.pid != std::process::id()));
        // An elevated test run offers nothing, which is the rule.
        if let Some(member) = found.iter().find(|member| member.pid == child.id()) {
            host.ask_to_close(member).unwrap();
            if stubborn {
                std::thread::sleep(Duration::from_millis(300));
                assert!(host.alive(member));
                host.force_end(member).unwrap();
            }
            until("the program's end", || !host.alive(member));
        } else {
            assert!(Token::of(unsafe { GetCurrentProcess() }).unwrap().elevated);
            child.kill().unwrap();
        }
        child.wait().unwrap();
    }
    let elsewhere = ProgramToClose {
        path: r"Z:\Other\nothing-runs-this.exe".into(),
        ..program
    };
    assert!(host.instances(&elsewhere).unwrap().is_empty());
}
