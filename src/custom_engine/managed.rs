//! Settings for a Basalt server that GamePause starts and keeps running.
//! Everything here is off or empty by default and pure to validate. The
//! supervision itself lives in `crate::supervisor`; the API hold never sees
//! these settings as a way to start or stop a process.
use super::config::{
    FORBIDDEN_HELPER_NAMES, LAUNCH_EXTENSIONS, Launcher, forbidden_name,
    validate_launcher_path_chars, validate_local_path,
};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

const MAX_PROGRAMS: usize = 32;
/// 16 TiB; larger numbers are typing mistakes and would never be met.
const MAX_MIB: u32 = 16 * 1024 * 1024;

/// Opt-in supervision of one Basalt server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagedStart {
    pub enabled: bool,
    /// The user's own script or program. It runs the server synchronously,
    /// so its process tree lives exactly as long as the server.
    #[serde(skip_serializing_if = "Launcher::unset")]
    pub launcher: Launcher,
    /// Start only with at least this much physical memory available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_available_ram_mib: Option<u32>,
    /// Start only while at most this much dedicated GPU memory is in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_gpu_used_mib: Option<u32>,
    /// Close the listed programs when memory is the only thing missing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub close_programs: bool,
    /// Closed from the top, one entry at a time, until enough is available.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<ProgramToClose>,
}

/// One program the user allows GamePause to close for memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramToClose {
    pub path: String,
    /// Match every executable with this file name instead of the exact path.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_name: bool,
    /// End it when it is still running 10 seconds after the close request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
}
impl ProgramToClose {
    pub fn matches(&self, path: &str) -> bool {
        if self.by_name {
            file_name(&self.path).eq_ignore_ascii_case(file_name(path))
        } else {
            crate::discovery::same_path(&self.path, path)
        }
    }
    pub fn name(&self) -> &str {
        file_name(&self.path)
    }
}

impl ManagedStart {
    pub(super) fn unset(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn validate(&self) -> Result<()> {
        if !self.launcher.unset() {
            let path = &self.launcher.path;
            validate_local_path(path, "Start script", Some(LAUNCH_EXTENSIONS))?;
            validate_launcher_path_chars(path, "Start script")?;
            if forbidden_name(path, FORBIDDEN_HELPER_NAMES) {
                bail!("Start script must not target WSL or GamePause");
            }
            if let Some(dir) = &self.launcher.working_dir {
                validate_local_path(dir, "Start folder", None)?;
            }
        } else if self.enabled {
            bail!("Choose the script or program that starts the server");
        }
        for (value, field) in [
            (self.min_available_ram_mib, "Minimum available memory"),
            (self.max_gpu_used_mib, "Maximum GPU memory in use"),
        ] {
            if value.is_some_and(|mib| mib > MAX_MIB) {
                bail!("{field} is too large");
            }
        }
        if self.min_available_ram_mib == Some(0) {
            bail!("Minimum available memory must be above 0 MiB, or blank to skip the check");
        }
        if self.close_programs && self.min_available_ram_mib.is_none() {
            bail!("Set a minimum available memory before letting GamePause close programs");
        }
        if self.programs.len() > MAX_PROGRAMS {
            bail!("At most {MAX_PROGRAMS} programs can be closed for memory");
        }
        for (index, program) in self.programs.iter().enumerate() {
            validate_local_path(&program.path, "Program to close", Some(&[".exe"]))?;
            if let Some(reason) = protected_program(&program.path) {
                bail!("{} cannot be closed for memory: {reason}", program.name());
            }
            if self.programs[..index]
                .iter()
                .any(|other| crate::discovery::same_path(&other.path, &program.path))
            {
                bail!("{} is listed twice", program.name());
            }
        }
        Ok(())
    }
}

/// Why a program may never be closed for memory, whatever the settings say.
/// Games and the configured engines depend on the rest of the settings and
/// are checked where those are known.
pub fn protected_program(path: &str) -> Option<&'static str> {
    const GAMEPAUSE: &[&str] = &["gamepause.exe", "gamepausecli.exe"];
    const ENGINES: &[&str] = &[
        "lm studio.exe",
        "llmster.exe",
        "lms.exe",
        "ollama.exe",
        "ollama app.exe",
    ];
    if forbidden_name(path, GAMEPAUSE) {
        return Some("it is GamePause");
    }
    if forbidden_name(path, ENGINES) {
        return Some("it is an AI engine");
    }
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    crate::discovery::inside(path, &windows).then_some("it belongs to Windows")
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or_default()
}
