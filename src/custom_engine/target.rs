//! Custom-engine process boundary: observation, exact capture, dispatch-only
//! stop and absence confirmation. The coordinator decides; this layer only
//! proves. Nothing here waits for a process to exit, and no failure path
//! ever turns "unknown" into "absent".

use std::path::Path;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

use super::config::{CustomProfile, StopMethod};
use super::launch::{LaunchReceipt, LauncherEvidence, LauncherPlan, capture_evidence};
use crate::process_session::{Found, Launch};

/// What the engine executable path currently resolves to, decided without
/// guessing: one verified instance, absence, or an ambiguity that blocks
/// capture and automatic stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    /// Exactly one process whose executable is the configured file.
    One(Found),
    /// No process matches; there is nothing to stop.
    Absent,
    /// More than one distinct process matches; refuse rather than guess.
    Ambiguous(Vec<Found>),
    /// The evidence is not trustworthy: enumeration failed, identity is
    /// unreadable, or a same-named process is a different file.
    Unknown(String),
}

/// A running instance with everything needed to stop exactly it: the
/// verified identity plus the sealed start details captured at the same
/// moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Captured {
    pub found: Found,
    pub launch: Launch,
}

/// Receipt for a stop command GamePause started: pid, creation time and the
/// owned process handle. Dropping closes the handle; the caller must keep
/// the receipt alive until the command's exit status is confirmed.
#[derive(Debug)]
pub struct Helper {
    pid: u32,
    created_at: u64,
    handle: HANDLE,
}
// SAFETY: `handle` is an owned Win32 kernel process handle (or null in unit
// fakes), never a thread-affine UI handle (HWND); moving it between threads
// and closing it on Drop is sound.
unsafe impl Send for Helper {}

impl Helper {
    pub(crate) fn new(pid: u32, created_at: u64, handle: HANDLE) -> Self {
        Self {
            pid,
            created_at,
            handle,
        }
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn created_at(&self) -> u64 {
        self.created_at
    }
    pub(crate) fn handle(&self) -> HANDLE {
        self.handle
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

/// Exit status of a started stop command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperState {
    Running,
    Exited(u32),
}

/// What a stop dispatch produced. Neither variant waits for the process to
/// exit; confirmation is a later, bounded check.
#[derive(Debug)]
pub enum StopResult {
    /// The captured instance was already absent; nothing was touched.
    AlreadyGone,
    /// Termination was requested of one exact process.
    TerminateIssued,
    /// A stop command was started; the receipt must be kept until its exit
    /// is confirmed.
    CommandIssued(Helper),
}

/// Confirmation state after a stop dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    /// The stop helper or terminating process is still running; recovery is retained.
    Running,
    /// The stop command exited 0, but the captured instance is still alive;
    /// callers may keep waiting up to `stop_timeout_secs` before failing.
    CommandExitedStillRunning,
    /// The instance is provably gone.
    Stopped,
}

/// A running process whose file name matches the configured executable,
/// plus its executable's file identity. `None` means the identity could not
/// be read (file gone, deleted or access denied), which is never proof
/// either way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub process: Found,
    pub identity: Option<(u64, u64)>,
}

/// The only OS surface the custom-engine lifecycle uses. Inject a fake in
/// tests; Windows supplies the real one. A method that cannot prove
/// something returns Err; the boundary never converts unknown into absent.
pub trait EngineOs {
    /// Current residency of the configured executable path.
    fn observe(&mut self, path: &str) -> Result<Observation>;
    /// Start details (command line, working directory) of a live instance.
    fn launch_details(&mut self, found: &Found) -> Result<Launch>;
    /// Live direct children of a process verified by parent PID and creation order.
    fn children(&mut self, parent: &Found) -> Result<Vec<Found>>;
    /// Full verified descendant tree of a root process (BFS order; reverse for
    /// leaf-to-root shutdown). Defaults to direct children for simple fakes.
    fn descendants(&mut self, root: &Found) -> Result<Vec<Found>> {
        self.children(root)
    }
    /// Whether the exact instance is still alive.
    fn alive(&mut self, found: &Found) -> Result<bool>;
    /// Request termination of one exact instance, checking the sealed start
    /// details when expected. Dispatch only; this never waits.
    fn terminate(&mut self, found: &Found, expected: Option<&Launch>) -> Result<()>;
    /// Start a stop command and return its receipt.
    fn start_stop_command(&mut self, path: &str, working_dir: Option<&str>) -> Result<Helper>;
    /// Start one resolved launcher plan as a new engine process and return
    /// its helper plus a sanitized receipt. Dispatch only: the receipt
    /// proves the launcher was created, never that the engine became ready
    /// and never that a retry is safe. The matching engine identity must
    /// be observed before success is claimed.
    fn start_launcher(&mut self, plan: &LauncherPlan) -> Result<(Helper, LaunchReceipt)>;
    /// Exit status of a started stop command.
    fn helper_exited(&mut self, helper: &Helper) -> Result<HelperState>;
    /// Process ids listening on a local port right now.
    fn listener_owners(&mut self, port: u16) -> Result<Vec<u32>>;
    /// Resolve a launcher or stop script path and capture its read-only
    /// fingerprint without starting anything.
    fn resolve_launcher(
        &mut self,
        path: &str,
        working_dir: Option<&str>,
    ) -> Result<(LauncherPlan, LauncherEvidence)> {
        let plan = super::native::resolve_plan(path, working_dir)?;
        let evidence = capture_evidence(&plan)?;
        Ok((plan, evidence))
    }
}

/// Decide what the executable path resolves to. Candidates must already
/// share the configured file name; file identity (volume serial plus file
/// index) decides whether they are the configured file, a renamed or
/// replaced copy, or an unrelated file. A missing configured file with no
/// running process is Absent; anything unprovable is Unknown.
pub fn classify(
    configured_path: &str,
    configured_identity: Option<(u64, u64)>,
    candidates: &[Candidate],
) -> Observation {
    let configured = crate::discovery::canonical(configured_path);
    let is_configured = |candidate: &Candidate| -> bool {
        let identity = match candidate.identity {
            Some(identity) => identity,
            // Unreadable identity: not provable either way.
            None => return false,
        };
        match configured_identity {
            Some(expected) => identity == expected,
            // The configured file is gone; only the canonical spelling of
            // the same path may count as the same file.
            None => crate::discovery::canonical(&candidate.process.path) == configured,
        }
    };
    let matching: Vec<Found> = candidates
        .iter()
        .filter(|candidate| is_configured(candidate))
        .map(|candidate| candidate.process.clone())
        .collect();
    // A same-named process at the configured path that is provably a
    // different file is a conflict: it must block, never be ignored.
    let suspicious = candidates.iter().any(|candidate| {
        !is_configured(candidate)
            && crate::discovery::canonical(&candidate.process.path) == configured
    });
    if suspicious {
        return Observation::Unknown(
            "a same-named process resolves to a different file".to_string(),
        );
    }
    match matching.len() {
        0 => Observation::Absent,
        1 => Observation::One(matching.into_iter().next().unwrap()),
        _ => Observation::Ambiguous(matching),
    }
}

/// When multiple live processes share the configured executable's file
/// identity (for example Basalt's launcher `basalt.exe serve ...` and its
/// descendant worker `basalt.exe --serve --model ...`), collapse any match
/// that sits inside another match's verified descendant tree. Two independent
/// instances still return two roots and remain `Observation::Ambiguous`.
pub fn collapse_same_tree_roots<O: EngineOs + ?Sized>(
    os: &mut O,
    matches: Vec<Found>,
) -> Result<Vec<Found>> {
    if matches.len() <= 1 {
        return Ok(matches);
    }
    let mut nested = std::collections::HashSet::new();
    for candidate in &matches {
        for desc in os.descendants(candidate)? {
            nested.insert((desc.pid, desc.created_at));
        }
    }
    let roots: Vec<Found> = matches
        .into_iter()
        .filter(|m| !nested.contains(&(m.pid, m.created_at)))
        .collect();
    Ok(roots)
}

/// Whether `owner_pid` is either `root.pid` itself or a verified descendant
/// inside `root`'s process tree. Used to validate engines like Basalt whose
/// HTTP listener runs in a child `python.exe` while refusing proxies or
/// external supervisors outside the tree.
pub fn pid_in_tree<O: EngineOs + ?Sized>(os: &mut O, root: &Found, owner_pid: u32) -> Result<bool> {
    if owner_pid == root.pid {
        return Ok(true);
    }
    Ok(os
        .descendants(root)?
        .iter()
        .any(|child| child.pid == owner_pid))
}

/// Whether a live observation is still the captured instance: pid, creation
/// time and executable path must all agree. Any drift means hold, never
/// stop something else.
pub fn same_instance(found: &Found, captured: &Found) -> bool {
    found.pid == captured.pid
        && found.created_at == captured.created_at
        && crate::discovery::same_path(&found.path, &captured.path)
}

/// Capture the single verified instance, or refuse. Ambiguous and unknown
/// observations are never captured, and unreadable start details are a
/// refusal too. Absence is the only observation that yields None.
pub fn capture_target<O: EngineOs + ?Sized>(
    os: &mut O,
    profile: &CustomProfile,
) -> Result<Option<Captured>> {
    match os.observe(&profile.target_exe)? {
        Observation::One(found) => {
            let launch = os
                .launch_details(&found)
                .context("The instance's start details are unreadable; it was left running")?;
            Ok(Some(Captured { found, launch }))
        }
        Observation::Absent => Ok(None),
        Observation::Ambiguous(instances) => bail!(
            "{} processes match the engine executable; an ambiguous target is not captured",
            instances.len()
        ),
        Observation::Unknown(reason) => {
            bail!("The engine instance cannot be verified: {reason}; nothing was captured")
        }
    }
}

/// Stop exactly the captured instance: dispatch only. Absence is a no-op;
/// a changed or unprovable target is refused without touching anything.
/// Termination requests the exit of the exact pid; nothing here waits for
/// it — the coordinator confirms with a later bounded check.
pub fn stop_target<O: EngineOs + ?Sized>(
    os: &mut O,
    profile: &CustomProfile,
    captured: &Captured,
) -> Result<StopResult> {
    let live = match os.observe(&profile.target_exe)? {
        Observation::One(found) => found,
        Observation::Absent => return Ok(StopResult::AlreadyGone),
        Observation::Ambiguous(instances) => bail!(
            "{} processes now match the engine; stop refused, the instance was left running",
            instances.len()
        ),
        Observation::Unknown(reason) => {
            bail!("The engine cannot be verified before stop: {reason}; nothing was touched")
        }
    };
    if !same_instance(&live, &captured.found) {
        bail!("The engine instance changed since capture; stop refused");
    }
    let stop = profile
        .stop
        .as_ref()
        .context("No stop method is configured")?;
    match stop {
        StopMethod::Command { path, working_dir } => {
            let helper = os.start_stop_command(path, working_dir.as_deref())?;
            Ok(StopResult::CommandIssued(helper))
        }
        StopMethod::BasaltApi => {
            bail!("This engine is held through its API; its process is never stopped")
        }
        StopMethod::Terminate => {
            let descendants = os.descendants(&live)?;
            if !descendants.is_empty() {
                if !profile.stop_descendants {
                    bail!(
                        "The engine has live child processes; automatic termination is refused \
                         unless stopping verified child processes is explicitly enabled"
                    );
                }
                // Stop verified descendants leaf-to-root first, checking each
                // exact (pid, created_at, path) on its live handle before killing.
                for child in descendants.iter().rev() {
                    os.terminate(child, None)?;
                }
            }
            os.terminate(&live, Some(&captured.launch))?;
            Ok(StopResult::TerminateIssued)
        }
    }
}

/// Confirm a stop-command dispatch with a later bounded check. The command
/// must have exited 0 and the instance itself must be gone; any other exit
/// status, a still-running instance or unprovable evidence holds recovery
/// and never falls through to termination.
pub fn confirm_stop<O: EngineOs + ?Sized>(
    os: &mut O,
    profile: &CustomProfile,
    captured: &Captured,
    helper: &Helper,
) -> Result<Confirmation> {
    match os.helper_exited(helper)? {
        HelperState::Running => return Ok(Confirmation::Running),
        HelperState::Exited(0) => {}
        HelperState::Exited(code) => bail!(
            "The stop command exited with status {code}; recovery is retained and termination \
             was not attempted"
        ),
    }
    // The command's exit status proves nothing on its own: the instance
    // itself must be gone before stop is claimed. If it is still shutting
    // down after exit 0, report CommandExitedStillRunning so the adapter can
    // bound the wait by stop_timeout_secs without ever falling back to kill.
    match os.observe(&profile.target_exe)? {
        Observation::Absent => Ok(Confirmation::Stopped),
        Observation::One(found) if same_instance(&found, &captured.found) => {
            Ok(Confirmation::CommandExitedStillRunning)
        }
        Observation::One(_) => {
            bail!("A different instance now holds the engine path; recovery is retained")
        }
        Observation::Ambiguous(instances) => bail!(
            "{} processes match the engine after the stop command; recovery is retained",
            instances.len()
        ),
        Observation::Unknown(reason) => bail!(
            "The engine cannot be verified after the stop command: {reason}; recovery is \
             retained"
        ),
    }
}

/// Confirm a termination dispatch with a later bounded check: the exact
/// captured instance must be gone. A live instance, a reused pid or an
/// unprovable check all hold recovery.
pub fn confirm_gone<O: EngineOs + ?Sized>(os: &mut O, captured: &Captured) -> Result<Confirmation> {
    if os.alive(&captured.found)? {
        return Ok(Confirmation::Running);
    }
    Ok(Confirmation::Stopped)
}

/// Lowercase file name used to scan running processes for an executable
/// path. Shared so observation and capture never disagree on the name.
pub fn scan_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| path.to_ascii_lowercase())
}
