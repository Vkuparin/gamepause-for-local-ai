//! Local launcher replay: the resolved, validated command lines GamePause
//! uses to start a captured engine and to run a configured stop command.
//! Everything here is pure or filesystem-read-only; the only process
//! creation lives in the native seam (`start_launcher`), which this module
//! feeds. Generic executable replay in `process_session` stays untouched.
//!
//! What GamePause replays, and how:
//! - `.exe`: `CreateProcessW` with an explicit `lpApplicationName` and a
//!   correctly quoted argv[0]. No implicit shell, no arguments in v1.
//! - `.bat`/`.cmd`: the system `cmd.exe` from the standard system directory
//!   (never a PATH search) with `/D /V:OFF /S /C` and the validated,
//!   doubled-quoted absolute script path. Script arguments are not
//!   supported in v1. Paths containing characters cmd.exe would interpret
//!   are rejected outright; GamePause does not promise arbitrary cmd
//!   escaping. `/V:OFF` keeps delayed expansion off even though `!` is
//!   already refused.
//! - `.ps1`: trusted Windows PowerShell 5.1 at its documented system
//!   location, with `-NoProfile -File` and the quoted absolute path. The
//!   system execution policy is honoured: never `-ExecutionPolicy Bypass`,
//!   never shell interpolation. PowerShell 7 is a later explicit
//!   interpreter selection, never auto-probed.
//!
//! No launch is ever elevated, and GamePause cannot guarantee that a
//! script reproduces the invoking user's prior environment: scripts must
//! be self-contained. Only direct, synchronous wrapper scripts are
//! supported. A wrapper may exit before the engine is ready, so a
//! successful start proves only launcher creation - the matching engine
//! identity must be observed before success is claimed. Restart loops,
//! `start`/detached/elevated/service launches and launchers that do not
//! return predictably are unsupported, and scripts are never parsed to
//! certify safety. For a known still-running wrapper a second launch is
//! never issued; a wrapper exiting with an error is not proof that no
//! child started. No Job Object is used: GamePause exiting must not kill
//! engines it restarted.
//!
//! Console signalling is deliberately not implemented in this slice.
//! `GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, 0)` broadcasts to every
//! process attached to the console, so it is never safe for
//! user-launched arbitrary terminals, and `CREATE_NEW_CONSOLE` plus
//! `CREATE_NEW_PROCESS_GROUP` do not establish an independently
//! targetable group as the draft assumed. A future handler needs a
//! proven dedicated console owned by GamePause and an explicitly tested
//! target handler (a helper must handle CTRL_BREAK itself; ignoring
//! CTRL+C alone is insufficient).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::process_session::native::file_identity;
use crate::process_session::sha256_hex;

/// Launcher file kinds GamePause replays directly. Anything else is
/// refused; there is no implicit shell fallback for unknown extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherKind {
    /// A native executable, started without a shell.
    Executable,
    /// A `.bat` script, run through the system cmd.exe.
    Batch,
    /// A `.cmd` script, run through the system cmd.exe.
    CommandScript,
    /// A `.ps1` script, run through trusted Windows PowerShell.
    PowerShellScript,
}

impl LauncherKind {
    /// Whether this kind replays through an interpreter rather than
    /// directly; interpreter kinds get the stricter path rules.
    pub fn is_script(self) -> bool {
        !matches!(self, LauncherKind::Executable)
    }
}

/// The file extension decides the kind. Comparison is ASCII case
/// insensitive, matching Windows path semantics.
pub fn launcher_kind(path: &str) -> Result<LauncherKind> {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .ok_or_else(|| anyhow::anyhow!("The launcher path has no usable file extension"))?;
    match extension.as_str() {
        "exe" => Ok(LauncherKind::Executable),
        "bat" => Ok(LauncherKind::Batch),
        "cmd" => Ok(LauncherKind::CommandScript),
        "ps1" => Ok(LauncherKind::PowerShellScript),
        other => anyhow::bail!(".{other} launchers are not supported"),
    }
}

/// Characters no launcher path may contain: they break the quoting every
/// code path relies on, whatever the interpreter.
const ALWAYS_UNSAFE: &[char] = &['"', '\r', '\n', '\0'];
/// Additional characters cmd.exe or PowerShell would interpret inside a
/// script path. Script paths carrying them are rejected, not escaped.
const SCRIPT_UNSAFE: &[char] = &['%', '!', '^', '&', '|', '<', '>'];

/// Structural validation shared by engines and stop commands. It refuses
/// relative paths, device and UNC paths, embedded NULs, quoting breakers,
/// and - for interpreter kinds - shell metacharacters. Existence, drive
/// locality and canonical identity are resolved by the native layer
/// immediately before use.
pub fn check_path(path: &str, script: bool) -> Result<()> {
    if path.is_empty() {
        bail!("The launcher path is empty");
    }
    if path.contains(ALWAYS_UNSAFE) {
        bail!("The launcher path contains a quote, line break or NUL character");
    }
    if path.starts_with('\\') || path.starts_with('/') {
        bail!("Device and UNC paths are not supported");
    }
    if !Path::new(path).is_absolute() {
        bail!("The launcher path must be absolute");
    }
    if script && path.contains(SCRIPT_UNSAFE) {
        bail!(
            "The script path contains characters the shell would interpret; \
             move the script to a path without them"
        );
    }
    Ok(())
}

/// The default working directory of a launch: the launcher's own parent,
/// never GamePause's install folder. A launcher living inside the
/// install folder is refused outright as "GamePause itself".
pub fn default_working_dir(launcher: &Path) -> Result<PathBuf> {
    launcher
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .context("The launcher path has no parent directory")
}

/// A configured working directory must be absolute, local, NUL-free and
/// an existing directory. Shell metacharacters are allowed here: the
/// directory never becomes part of a parsed command line.
pub fn check_working_dir(dir: &str) -> Result<()> {
    check_path(dir, false)?;
    let metadata = std::fs::metadata(dir)
        .with_context(|| format!("The working directory {dir} does not exist"))?;
    if !metadata.is_dir() {
        bail!("The working directory {dir} is not a directory");
    }
    Ok(())
}

/// A fully resolved launch plan. It deliberately carries no command line:
/// the command is built on demand by [`build_command`] and never stored,
/// logged or sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherPlan {
    /// What the launcher file is.
    pub kind: LauncherKind,
    /// Canonical absolute path of the launcher file itself.
    pub launcher: PathBuf,
    /// Absolute, existing working directory for the launch.
    pub working_dir: PathBuf,
    /// The resolved system interpreter (cmd.exe or powershell.exe) for
    /// script kinds; None for direct executables.
    pub interpreter: Option<PathBuf>,
}

/// Ordinary spelling of a launcher path for a command line that another
/// program parses. `std::fs::canonicalize` yields Windows paths with a
/// `\\?\` extended-length prefix; cmd.exe and PowerShell cannot parse that
/// prefix and refuse the script, so the command line uses the normal form.
/// The path is already fully resolved, so stripping the prefix re-introduces
/// no path-resolution risk. `CreateProcessW` itself still receives the
/// canonical application path, which it understands.
pub(crate) fn command_line_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => text.into_owned(),
    }
}

/// Build the (lpApplicationName, lpCommandLine) pair for a plan. The
/// returned command line is exact: quoted argv[0], validated quoting, no
/// arguments. Callers must never log or seal it.
pub fn build_command(plan: &LauncherPlan) -> Result<(PathBuf, String)> {
    // The launcher path is canonical and on Windows carries a `\\?\`
    // extended-length prefix that cmd.exe and PowerShell cannot parse, so
    // the command line uses the ordinary spelling (see command_line_path).
    let launcher_arg = command_line_path(&plan.launcher);
    match plan.kind {
        LauncherKind::Executable => Ok((plan.launcher.clone(), format!("\"{launcher_arg}\""))),
        LauncherKind::Batch | LauncherKind::CommandScript => {
            let cmd = plan
                .interpreter
                .as_ref()
                .context("The batch launcher has no resolved interpreter")?;
            // /D disables registry autorun, /V:OFF keeps delayed expansion
            // off, and /S makes cmd strip exactly the outermost quote pair
            // - the documented robust form for a quoted absolute path.
            // The path itself is already validated free of shell
            // metacharacters, so no further escaping is attempted.
            Ok((
                cmd.clone(),
                format!(
                    "\"{}\" /D /V:OFF /S /C \"\"{launcher_arg}\"\"",
                    cmd.display()
                ),
            ))
        }
        LauncherKind::PowerShellScript => {
            let powershell = plan
                .interpreter
                .as_ref()
                .context("The PowerShell launcher has no resolved interpreter")?;
            // No profile, no execution-policy override, no interpolation:
            // the machine policy decides, and the path is only quoted.
            Ok((
                powershell.clone(),
                format!(
                    "\"{}\" -NoProfile -File \"{launcher_arg}\"",
                    powershell.display()
                ),
            ))
        }
    }
}

/// The same command with batch echo off, for a launch whose output is kept:
/// echoed lines can contain the secrets of the script's own command lines.
pub fn build_quiet_command(plan: &LauncherPlan) -> Result<(PathBuf, String)> {
    let (application, line) = build_command(plan)?;
    let line = match plan.kind {
        LauncherKind::Batch | LauncherKind::CommandScript => {
            line.replacen("\" /D ", "\" /Q /D ", 1)
        }
        LauncherKind::Executable | LauncherKind::PowerShellScript => line,
    };
    Ok((application, line))
}

/// Sanitized proof that a launcher process was created: identity only,
/// never arguments, environment, script content or command text. A
/// receipt says nothing about engine readiness and nothing about whether
/// a retry is safe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchReceipt {
    /// Process id of the created launcher process.
    pub pid: u32,
    /// Windows creation time of that process, as a filetime value.
    pub created_at: u64,
    /// Canonical path of the launcher file that was started.
    pub image: PathBuf,
}

/// Immutable fingerprint of a launcher file, captured read-only at
/// selection time. Scripts get a bounded content hash (first 1 MiB plus
/// total size, so edits anywhere are caught); executables get file
/// identity plus metadata instead of a content read. Recovery refuses
/// changed evidence rather than replaying silently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    /// Total file size in bytes.
    pub size: u64,
    /// Last-write time as Unix seconds.
    pub modified: u64,
    /// Bounded SHA-256 hex content hash for script kinds; None for executables.
    pub content: Option<String>,
    /// Volume serial plus file index; the same file across renames and
    /// replacements keeps this stable. Required: unreadable identity is
    /// a refusal, never a guess.
    pub identity: (u64, u64),
}

const MAX_HASH_BYTES: u64 = 1024 * 1024;

impl FileFingerprint {
    /// Whether two fingerprints represent the same unchanged file. Scripts up
    /// to [`MAX_HASH_BYTES`] are verified by full-file SHA-256 content, byte
    /// size, and NTFS file identity (so restoring the exact original script
    /// content works even if the editor updates mtime); executables and scripts
    /// above the hash cap also require matching modification time.
    pub fn matches(&self, other: &Self) -> bool {
        if self.size != other.size
            || self.identity != other.identity
            || self.content != other.content
        {
            return false;
        }
        if self.content.is_none() || self.size > MAX_HASH_BYTES {
            self.modified == other.modified
        } else {
            true
        }
    }
}

/// Everything recovery needs to prove a launcher is still the exact file
/// that was selected: resolved path, working directory and fingerprint.
/// It contains no script content and no command text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherEvidence {
    /// Canonical absolute launcher path at capture time.
    pub launcher: PathBuf,
    /// Absolute working directory at capture time.
    pub working_dir: PathBuf,
    /// The read-only fingerprint of the launcher file.
    pub fingerprint: FileFingerprint,
}

impl LauncherEvidence {
    pub fn matches(&self, other: &Self) -> bool {
        self.launcher == other.launcher
            && self.working_dir == other.working_dir
            && self.fingerprint.matches(&other.fingerprint)
    }
}

/// Capture launcher evidence without starting anything: metadata, file
/// identity and - for scripts - a bounded content hash. Any unreadable
/// part is an error; incomplete evidence is refused, not guessed.
pub fn capture_evidence(plan: &LauncherPlan) -> Result<LauncherEvidence> {
    let metadata = std::fs::metadata(&plan.launcher).with_context(|| {
        format!(
            "The launcher {} could not be inspected",
            plan.launcher.display()
        )
    })?;
    let size = metadata.len();
    let modified = metadata
        .modified()
        .context("The launcher modification time could not be read")?
        .duration_since(UNIX_EPOCH)
        .context("The launcher modification time is before the Unix epoch")?
        .as_secs();
    let identity = file_identity(&plan.launcher.to_string_lossy())
        .context("The launcher file identity could not be read")?
        .context("The launcher file is gone; evidence capture is refused")?;
    let content = if plan.kind.is_script() {
        Some(content_fingerprint(&plan.launcher, size)?)
    } else {
        // Executables are fingerprinted by identity and metadata; reading
        // their content is neither bounded nor meaningful.
        None
    };
    Ok(LauncherEvidence {
        launcher: plan.launcher.clone(),
        working_dir: plan.working_dir.clone(),
        fingerprint: FileFingerprint {
            size,
            modified,
            content,
            identity,
        },
    })
}

/// Refuse replay when the launcher is no longer the captured file. Any
/// difference - path, working directory, size, timestamp, content hash
/// or file identity - means the selection must be resolved again, never
/// replayed silently.
pub fn verify_evidence(stored: &LauncherEvidence, plan: &LauncherPlan) -> Result<()> {
    let current = capture_evidence(plan)?;
    if !current.matches(stored) {
        bail!(
            "The launcher evidence changed since capture; replay is refused \
             until the change is resolved"
        );
    }
    Ok(())
}

/// Bounded SHA-256 content hash: the first 1 MiB (read to completion) plus
/// the total file size in little-endian bytes, using Windows CNG SHA-256 so
/// persisted evidence is cryptographic and stable across Rust toolchains.
fn content_fingerprint(path: &Path, size: u64) -> Result<String> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("The script {} could not be read", path.display()))?;
    let mut buffer = Vec::new();
    file.take(MAX_HASH_BYTES)
        .read_to_end(&mut buffer)
        .with_context(|| format!("The script {} could not be read", path.display()))?;
    buffer.extend_from_slice(&size.to_le_bytes());
    sha256_hex(&buffer)
}
