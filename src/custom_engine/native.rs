//! Windows implementation of the custom-engine OS seam, plus the native
//! launcher resolver: structural validation, canonical resolution, drive
//! locality, GamePause self-targeting and interpreter selection. This is
//! the only place the custom engine touches Win32 process control
//! directly; everything above it stays pure and injectable. The generic
//! replay and sealing in `process_session` stay untouched: legacy stop
//! behaviour stays exactly as it was, and the stop command now reuses the
//! same resolved launcher path engines use.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use windows_sys::Win32::{
    Storage::FileSystem::GetDriveTypeW,
    System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW},
};

use super::launch::{
    LaunchReceipt, LauncherKind, LauncherPlan, build_command, check_path, check_working_dir,
    default_working_dir, launcher_kind,
};
use super::target::{Candidate, EngineOs, Helper, HelperState, Observation, classify, scan_name};
use crate::process_session::{Found, Launch, native};

/// The real engine OS surface. All state lives in the operating system,
/// not here; one instance per lifecycle owner.
pub struct WindowsEngineOs;

impl EngineOs for WindowsEngineOs {
    fn observe(&mut self, path: &str) -> Result<Observation> {
        let candidates: Vec<Candidate> = native::scan_images(&scan_name(path))?
            .into_iter()
            .map(|process| {
                let identity = native::file_identity(&process.path)
                    .context("Executable file identity could not be read")?;
                Ok(Candidate { process, identity })
            })
            .collect::<Result<Vec<_>>>()?;
        let configured_identity = native::file_identity(path)
            .context("Configured executable's file identity could not be read")?;
        match classify(path, configured_identity, &candidates) {
            Observation::Ambiguous(instances) => {
                let roots = super::target::collapse_same_tree_roots(self, instances)?;
                match roots.len() {
                    0 => Ok(Observation::Absent),
                    1 => Ok(Observation::One(roots.into_iter().next().unwrap())),
                    _ => Ok(Observation::Ambiguous(roots)),
                }
            }
            other => Ok(other),
        }
    }

    fn launch_details(&mut self, found: &Found) -> Result<Launch> {
        native::launch_details(found)
    }

    fn children(&mut self, parent: &Found) -> Result<Vec<Found>> {
        native::children(parent.pid, parent.created_at)
    }

    fn descendants(&mut self, root: &Found) -> Result<Vec<Found>> {
        native::descendants(root.pid, root.created_at)
    }

    fn alive(&mut self, found: &Found) -> Result<bool> {
        native::alive(found)
    }

    fn terminate(&mut self, found: &Found, expected: Option<&Launch>) -> Result<()> {
        native::terminate_exact(found, expected)
    }

    fn start_stop_command(&mut self, path: &str, working_dir: Option<&str>) -> Result<Helper> {
        // The stop command is a launcher too: resolve and validate it
        // exactly like an engine launch, then start it without a window.
        // A .bat/.cmd stop command now runs through the system cmd.exe
        // with /D /V:OFF /S /C, a .ps1 through trusted Windows PowerShell;
        // the old PATH-resolved `cmd.exe /c` form is gone. Dispatch only:
        // the receipt is confirmed later, never here.
        let plan = resolve_plan(path, working_dir)?;
        let (application, command_line) = build_command(&plan)?;
        let (pid, birth, handle) =
            native::start_launcher(&application, &command_line, &plan.working_dir, true)?;
        Ok(Helper::new(pid, birth, handle))
    }

    fn start_launcher(&mut self, plan: &LauncherPlan) -> Result<(Helper, LaunchReceipt)> {
        // Engine launches get a fresh console, minimised and without
        // taking focus - the same UX the legacy launcher used. Dispatch
        // only: the receipt proves creation, nothing more.
        let (application, command_line) = build_command(plan)?;
        let (pid, birth, handle) =
            native::start_launcher(&application, &command_line, &plan.working_dir, false)?;
        Ok((
            Helper::new(pid, birth, handle),
            LaunchReceipt {
                pid,
                created_at: birth,
                image: plan.launcher.clone(),
            },
        ))
    }

    fn helper_exited(&mut self, helper: &Helper) -> Result<HelperState> {
        Ok(match native::helper_exited(helper.handle())? {
            None => HelperState::Running,
            Some(status) => HelperState::Exited(status),
        })
    }

    fn listener_owners(&mut self, port: u16) -> Result<Vec<u32>> {
        native::listener_owners(port)
    }
}

/// Resolve a launcher reference into a validated plan, immediately before
/// use: structural rules, existence, canonical spelling, drive locality,
/// GamePause self-targeting, the working directory and the system
/// interpreter. Nothing is started here; the plan is pure data until the
/// native seam acts on it.
pub fn resolve_plan(launcher: &str, working_dir: Option<&str>) -> Result<LauncherPlan> {
    let kind = launcher_kind(launcher)?;
    check_path(launcher, kind.is_script())?;
    let canonical = std::fs::canonicalize(launcher)
        .with_context(|| format!("The launcher {launcher} does not exist or cannot be resolved"))?;
    if !canonical.is_file() {
        bail!("The launcher {launcher} is not a file");
    }
    check_local_drive(&canonical)?;
    refuse_gamepause_itself(&canonical)?;
    let working_dir = match working_dir {
        Some(dir) => {
            check_working_dir(dir)?;
            let canonical = std::fs::canonicalize(dir)
                .with_context(|| format!("The working directory {dir} cannot be resolved"))?;
            check_local_drive(&canonical)?;
            canonical
        }
        None => {
            let parent = default_working_dir(&canonical)?;
            check_local_drive(&parent)?;
            parent
        }
    };
    refuse_install_folder(&working_dir)?;
    let interpreter = match kind {
        LauncherKind::Executable => None,
        LauncherKind::Batch | LauncherKind::CommandScript => Some(system_program("cmd.exe")?),
        LauncherKind::PowerShellScript => Some(system_powershell()?),
    };
    Ok(LauncherPlan {
        kind,
        launcher: canonical,
        working_dir,
        interpreter,
    })
}

/// `GetDriveTypeW` return values. windows-sys does not export these
/// constants, so the documented Win32 numbers are declared here, matching
/// the existing pattern in `discovery::paths`.
const DRIVE_UNKNOWN: u32 = 0;
const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

/// The drive holding a canonical path must be local: fixed, removable or
/// ramdisk. Network drives, optical media and undetermined roots are
/// refused before any launch, because replay must not depend on remote
/// storage or on a drive GamePause cannot name.
fn check_local_drive(path: &Path) -> Result<()> {
    let root = drive_root(path).context("The path has no determinable drive root")?;
    let wide = crate::wide(&root);
    let drive = unsafe { GetDriveTypeW(wide.as_ptr()) };
    match drive {
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK => Ok(()),
        DRIVE_REMOTE => {
            bail!("Network drives are not supported; move the launcher to local storage")
        }
        DRIVE_CDROM => bail!("Optical media are not supported; move the launcher to local storage"),
        DRIVE_UNKNOWN | DRIVE_NO_ROOT_DIR => {
            bail!("The drive type could not be determined; the launcher was refused")
        }
        other => bail!("Unsupported drive type {other}; the launcher was refused"),
    }
}

/// The drive root ("C:\") of a path, with any extended-length prefix
/// stripped. Returns None for UNC paths (`\\?\UNC\...` or `\\server\...`)
/// and any path without a local `X:` drive prefix.
pub(super) fn drive_root(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if text
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
    {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    Some(format!("{}:\\", bytes[0] as char))
}

/// The launcher must not be GamePause itself, decided by file identity so
/// renames, junctions and short-name spellings cannot slip past a path
/// comparison. Launching the app that owns the lifecycle is a misconfiguration,
/// never an engine.
fn refuse_gamepause_itself(launcher: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("GamePause cannot determine its own executable")?;
    let launcher_identity = native::file_identity(&launcher.to_string_lossy())?
        .context("The launcher's file identity could not be read")?;
    let exe_identity = native::file_identity(&exe.to_string_lossy())?
        .context("GamePause's own file identity could not be read")?;
    if launcher_identity == exe_identity {
        bail!("The launcher targets GamePause itself; it is not an engine");
    }
    Ok(())
}

/// A launch must never use GamePause's install folder as its working
/// directory: the app owns that folder and must not depend on its
/// contents or write into it through a launcher.
fn refuse_install_folder(working_dir: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("GamePause cannot determine its own executable")?;
    let install = exe
        .parent()
        .context("GamePause has no install folder to compare against")?;
    let install =
        std::fs::canonicalize(install).context("GamePause's install folder cannot be resolved")?;
    if working_dir == install || working_dir.starts_with(&install) {
        bail!("The working directory is inside GamePause's install folder; pick another one");
    }
    Ok(())
}

/// Resolve a system program by name from the standard system directory -
/// never a PATH search, which a hostile directory could answer first.
fn system_program(name: &str) -> Result<PathBuf> {
    let mut buffer = [0u16; 260];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize > buffer.len() {
        return Err(std::io::Error::last_os_error())
            .context("The system directory could not be resolved");
    }
    let directory = String::from_utf16_lossy(&buffer[..length as usize]);
    let program = PathBuf::from(directory).join(name);
    if !program.is_file() {
        bail!("{name} was not found in the system directory and cannot be used");
    }
    Ok(program)
}

/// Trusted Windows PowerShell 5.1 at its documented system location. The
/// machine execution policy is honoured: callers never override it, and
/// PowerShell 7 is never auto-probed.
fn system_powershell() -> Result<PathBuf> {
    let mut buffer = [0u16; 260];
    let length = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize > buffer.len() {
        return Err(std::io::Error::last_os_error())
            .context("The Windows directory could not be resolved");
    }
    let directory = String::from_utf16_lossy(&buffer[..length as usize]);
    let powershell = PathBuf::from(directory)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if !powershell.is_file() {
        bail!("Windows PowerShell was not found at the system location");
    }
    Ok(powershell)
}
