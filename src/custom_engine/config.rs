//! Typed custom-engine profile and its structural validators. Validation is
//! pure: no filesystem, network or DPAPI calls, so a removable drive or a
//! relocated engine never invalidates a saved configuration. Existence and
//! canonical identity are checked at capture time; secrets are sealed before
//! persistence and never decrypted here.
use super::managed::ManagedStart;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// Template origin of a profile. Support classification is compiled, tested
/// metadata, never a trusted setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    #[default]
    Generic,
    Basalt,
}

/// The user's own launcher. The working directory defaults to the launcher's
/// parent when omitted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launcher {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
}
impl Launcher {
    pub(super) fn unset(&self) -> bool {
        *self == Self::default()
    }
}

/// How GamePause frees the GPU. Every choice is explicit; there is no
/// implicit fallback from one to another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StopMethod {
    /// A trusted local script or executable that must stop this instance.
    Command {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<String>,
    },
    /// TerminateProcess on the verified exact target; may interrupt work.
    Terminate,
    /// Basalt 0.10 or later holds and releases the GPU through its own HTTP
    /// API. The hold never stops, launches or relaunches the server, and an
    /// API failure never turns into a process stop. Starting it is a
    /// separate opt-in, see `ManagedStart`.
    BasaltApi,
}

/// Local API endpoint. The bearer token is only stored as a DPAPI-sealed
/// hex blob (per user), never as plaintext. Debug output redacts it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    /// `host:port`, localhost only.
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_bearer: Option<String>,
}
impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint")
            .field("address", &self.address)
            .field(
                "sealed_bearer",
                &self.sealed_bearer.as_ref().map(|_| "<sealed>"),
            )
            .finish()
    }
}

/// Busy evidence: every listed JSON count must be zero before pausing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BusyProbe {
    JsonAllZero {
        /// Probe request path, e.g. `/v1/requests`.
        path: String,
        /// Object key paths into the JSON body. Each must be a nonnegative
        /// numeric count; missing or malformed is not zero.
        fields: Vec<Vec<String>>,
    },
}

/// Readiness evidence after relaunch. `HttpStatus` succeeds only on 200.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadyProbe {
    HttpStatus {
        path: String,
    },
    JsonEquals {
        path: String,
        field: Vec<String>,
        expected: ProbeValue,
    },
}

/// Typed scalar for exact JSON equality; floats are deliberately excluded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProbeValue {
    Bool(bool),
    Int(i64),
    Text(String),
}

/// One configured custom engine: everything GamePause needs to stop the
/// user's exact inference process and restart it with their own launcher.
/// The provider `id` and `enabled` flag live on the provider entry, not here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomProfile {
    /// User-visible label, 1-80 characters.
    pub name: String,
    /// Template origin only; never a trusted instruction.
    #[serde(default)]
    pub preset: Preset,
    /// Absolute path of the actual GPU engine executable, not a launcher.
    /// Required for the process methods, unused by `BasaltApi`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_exe: String,
    /// Required for the process methods, unused by `BasaltApi`.
    #[serde(default, skip_serializing_if = "Launcher::unset")]
    pub launcher: Launcher,
    /// The chosen stop method. Templates start unchosen; saving requires an
    /// explicit selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<StopMethod>,
    /// Explicit opt-in for `StopMethod::Terminate` to stop verified child
    /// processes rooted at `target_exe` (needed for multi-process engines such
    /// as Basalt where the launcher spawns Python/worker descendants).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_descendants: bool,
    /// Explicit permission to pause without a busy probe. Does not override
    /// configured probe failures.
    #[serde(default)]
    pub allow_unmonitored_interrupt: bool,
    /// The user accepts that restarting with their launcher determines model
    /// residency, including loading a previously unloaded model.
    #[serde(default)]
    pub accept_launcher_model_state: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<Endpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<BusyProbe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<ReadyProbe>,
    #[serde(default = "default_startup_timeout_secs")]
    pub startup_timeout_secs: u32,
    #[serde(default = "default_stop_timeout_secs")]
    pub stop_timeout_secs: u32,
    /// Opt-in: start this Basalt server and keep it running. Only an API
    /// hold accepts it.
    #[serde(default, skip_serializing_if = "ManagedStart::unset")]
    pub managed_start: ManagedStart,
}
pub const DEFAULT_STARTUP_TIMEOUT_SECS: u32 = 180;
pub const DEFAULT_STOP_TIMEOUT_SECS: u32 = 15;
/// Accepted ranges for the two timeouts.
pub const STARTUP_TIMEOUT_RANGE: std::ops::RangeInclusive<u32> = 10..=900;
pub const STOP_TIMEOUT_RANGE: std::ops::RangeInclusive<u32> = 1..=60;
fn default_startup_timeout_secs() -> u32 {
    DEFAULT_STARTUP_TIMEOUT_SECS
}
fn default_stop_timeout_secs() -> u32 {
    DEFAULT_STOP_TIMEOUT_SECS
}

/// Structural limits for saved profiles.
const MAX_NAME_CHARS: usize = 80;
const MAX_PATH_CHARS: usize = 4096;
const MAX_ENDPOINT_CHARS: usize = 512;
const MAX_PROBE_PATH_CHARS: usize = 512;
const MAX_BUSY_FIELDS: usize = 16;
const MAX_FIELD_DEPTH: usize = 8;
const MAX_FIELD_KEY_CHARS: usize = 128;
const MAX_PROBE_TEXT_CHARS: usize = 256;
const MAX_SEALED_BEARER_CHARS: usize = 4096;

/// Executables that are generic hosts rather than an engine instance.
const FORBIDDEN_TARGET_NAMES: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "powershell_ise.exe",
    "pwsh.exe",
    "conhost.exe",
    "windowsterminal.exe",
    "openconsole.exe",
    "wsl.exe",
    "wslhost.exe",
    "bash.exe",
    "sh.exe",
    "python.exe",
    "python3.exe",
    "pythonw.exe",
    "node.exe",
    "deno.exe",
    "bun.exe",
    "cscript.exe",
    "wscript.exe",
    "mshta.exe",
    "dotnet.exe",
    "svchost.exe",
    "services.exe",
    "gamepause.exe",
    "gamepausecli.exe",
];
/// Launch and stop helpers get the same WSL and self-targeting refusals.
pub(super) const FORBIDDEN_HELPER_NAMES: &[&str] = &[
    "wsl.exe",
    "wslhost.exe",
    "gamepause.exe",
    "gamepausecli.exe",
];

impl CustomProfile {
    /// The engine is held through its own API; no process is ever touched.
    pub fn holds_through_api(&self) -> bool {
        self.stop == Some(StopMethod::BasaltApi)
    }

    /// Both profiles hold the same server through its API; only the name, key
    /// or timeouts may differ.
    pub fn same_hold(&self, other: &Self) -> bool {
        let address = |profile: &Self| {
            profile
                .endpoint
                .as_ref()
                .and_then(|endpoint| crate::config::normalized_endpoint(&endpoint.address).ok())
        };
        self.holds_through_api()
            && other.holds_through_api()
            && address(self).is_some()
            && address(self) == address(other)
    }

    /// Structural rules for a profile saved in settings. File existence is
    /// deliberately not checked: a removable or relocated drive must not
    /// invalidate the whole configuration. Capture refuses unavailable
    /// paths at run time.
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        self.validate_timeouts()?;
        if self.holds_through_api() {
            return self.validate_api_hold();
        }
        if !self.managed_start.unset() {
            bail!("Only a Basalt server held through its API can be started by GamePause");
        }
        validate_local_path(&self.target_exe, "Engine program", Some(&[".exe"]))?;
        if forbidden_name(&self.target_exe, FORBIDDEN_TARGET_NAMES) {
            bail!(
                "Engine program must be the actual engine executable, not a shell, \
                 interpreter, service host or GamePause binary"
            );
        }
        validate_local_path(
            &self.launcher.path,
            "Startup script",
            Some(LAUNCH_EXTENSIONS),
        )?;
        validate_launcher_path_chars(&self.launcher.path, "Startup script")?;
        if forbidden_name(&self.launcher.path, FORBIDDEN_HELPER_NAMES) {
            bail!("Startup script must not target WSL or GamePause");
        }
        if let Some(dir) = &self.launcher.working_dir {
            validate_local_path(dir, "Startup working directory", None)?;
        }
        match &self.stop {
            Some(StopMethod::Command { path, working_dir }) => {
                validate_local_path(path, "Stop script", Some(LAUNCH_EXTENSIONS))?;
                validate_launcher_path_chars(path, "Stop script")?;
                if forbidden_name(path, FORBIDDEN_HELPER_NAMES) {
                    bail!("Stop script must not target WSL or GamePause");
                }
                if crate::discovery::same_path(path, &self.launcher.path) {
                    bail!("Stop script must differ from the startup script");
                }
                if let Some(dir) = working_dir {
                    validate_local_path(dir, "Stop working directory", None)?;
                }
            }
            Some(StopMethod::Terminate | StopMethod::BasaltApi) => {}
            None => bail!("Choose a stop method before saving"),
        }
        if let Some(endpoint) = &self.endpoint {
            validate_endpoint(endpoint)?;
        }
        if (self.busy.is_some() || self.ready.is_some()) && self.endpoint.is_none() {
            bail!("A probe requires an endpoint");
        }
        if let Some(BusyProbe::JsonAllZero { path, fields }) = &self.busy {
            validate_probe_path(path)?;
            validate_busy_fields(fields)?;
        }
        match &self.ready {
            Some(ReadyProbe::HttpStatus { path }) => validate_probe_path(path)?,
            Some(ReadyProbe::JsonEquals {
                path,
                field,
                expected,
            }) => {
                validate_probe_path(path)?;
                validate_field_path(field)?;
                if let ProbeValue::Text(text) = expected
                    && (text.chars().count() > MAX_PROBE_TEXT_CHARS
                        || text.chars().any(char::is_control))
                {
                    bail!("Ready probe expected text is too long or contains control characters");
                }
            }
            None => {}
        }
        Ok(())
    }

    /// An API hold needs a local address and a sealed key, and nothing that
    /// describes a process: those fields would silently do nothing.
    fn validate_api_hold(&self) -> Result<()> {
        let Some(endpoint) = &self.endpoint else {
            bail!("Enter the address Basalt listens on, such as 127.0.0.1:8080");
        };
        validate_endpoint(endpoint)?;
        if endpoint.sealed_bearer.is_none() {
            bail!("Enter the API key Basalt was started with");
        }
        if !self.target_exe.is_empty()
            || !self.launcher.unset()
            || self.stop_descendants
            || self.busy.is_some()
            || self.ready.is_some()
        {
            bail!("An API hold does not use an engine program, scripts or probes; remove them");
        }
        self.managed_start.validate()
    }

    fn validate_timeouts(&self) -> Result<()> {
        if !STARTUP_TIMEOUT_RANGE.contains(&self.startup_timeout_secs) {
            bail!("Startup timeout must be between 10 and 900 seconds");
        }
        if !STOP_TIMEOUT_RANGE.contains(&self.stop_timeout_secs) {
            bail!("Stop timeout must be between 1 and 60 seconds");
        }
        Ok(())
    }

    /// Rules enforced when the provider is enabled: the user must accept that
    /// the launcher determines model residency, and either a busy probe or
    /// explicit unmonitored interruption must be configured.
    pub fn validate_enabled(&self) -> Result<()> {
        self.validate()?;
        if self.holds_through_api() {
            return Ok(());
        }
        if !self.accept_launcher_model_state {
            bail!("Confirm that restarting with your launcher may change model state");
        }
        if self.busy.is_none() && !self.allow_unmonitored_interrupt {
            bail!("Configure a busy probe or explicitly allow pausing without an idle check");
        }
        Ok(())
    }
}
pub(super) const LAUNCH_EXTENSIONS: &[&str] = &[".bat", ".cmd", ".ps1", ".exe"];

fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        bail!("Engine name is not set");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        bail!("Engine name is too long");
    }
    if name.chars().any(|c| c.is_control()) {
        bail!("Engine name must not contain control characters");
    }
    Ok(())
}

/// Structural path rules shared by targets, launchers, stop scripts and
/// working directories. Existence is deliberately not checked.
pub(super) fn validate_local_path(
    value: &str,
    field: &str,
    extensions: Option<&[&str]>,
) -> Result<()> {
    if value.is_empty() {
        bail!("{field} is not set");
    }
    if value.chars().count() > MAX_PATH_CHARS {
        bail!("{field} is too long");
    }
    if value.chars().any(|c| c.is_control()) {
        bail!("{field} must not contain control characters");
    }
    let bytes = value.as_bytes();
    // Absolute local drive path only: no UNC, device or drive-relative forms.
    let drive_root = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if !drive_root {
        bail!("{field} must be an absolute local path");
    }
    if value.replace('\\', "/").contains("//") {
        bail!("{field} must not contain empty path segments");
    }
    if value
        .split(['\\', '/'])
        .any(|part| matches!(part, "." | ".."))
    {
        bail!("{field} must not contain relative path segments");
    }
    if let Some(extensions) = extensions {
        let tail = value.rsplit(['\\', '/']).next().unwrap_or_default();
        let Some(extension) = tail.rsplit_once('.').map(|(_, extension)| extension) else {
            bail!("{field} has no file extension");
        };
        if !extensions.iter().any(|allowed| {
            allowed
                .trim_start_matches('.')
                .eq_ignore_ascii_case(extension)
        }) {
            bail!("{field} must use one of the supported extensions");
        }
    }
    Ok(())
}

pub(super) fn validate_launcher_path_chars(path: &str, field: &str) -> Result<()> {
    let kind = super::launch::launcher_kind(path)?;
    super::launch::check_path(path, kind.is_script())
        .map_err(|err| anyhow::anyhow!("{field}: {err}"))
}

pub(super) fn forbidden_name(path: &str, names: &[&str]) -> bool {
    let tail = path.rsplit(['\\', '/']).next().unwrap_or_default();
    names.iter().any(|name| name.eq_ignore_ascii_case(tail))
}

fn validate_endpoint(endpoint: &Endpoint) -> Result<()> {
    if endpoint.address.chars().count() > MAX_ENDPOINT_CHARS {
        bail!("Endpoint address is too long");
    }
    // Reuses the built-in rule: localhost/127.0.0.1 only, numeric port, no
    // scheme, credentials, path or IPv6.
    crate::config::normalized_endpoint(&endpoint.address)?;
    if let Some(sealed) = &endpoint.sealed_bearer {
        // Format only; unsealing happens at probe time and a failed unseal
        // is a probe error, never a configuration or termination permission.
        if sealed.is_empty()
            || sealed.len() > MAX_SEALED_BEARER_CHARS
            || !sealed.len().is_multiple_of(2)
            || !sealed.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            bail!("Bearer token is malformed");
        }
    }
    Ok(())
}

/// Request path rules: one leading `/`, no scheme, authority, query,
/// fragment, backslashes, controls, `.`/`..` segments or percent escapes.
pub(super) fn validate_probe_path(value: &str) -> Result<()> {
    if value.chars().count() > MAX_PROBE_PATH_CHARS {
        bail!("Probe path is too long");
    }
    if !value.starts_with('/') {
        bail!("Probe path must start with a single '/'");
    }
    if value.chars().any(|c| {
        !c.is_ascii() || c.is_control() || c.is_whitespace() || matches!(c, '\\' | '?' | '#' | '%')
    }) {
        bail!("Probe path contains unsupported characters");
    }
    let body = &value[1..];
    if !body.is_empty()
        && body
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        bail!("Probe path contains an empty or relative segment");
    }
    Ok(())
}

fn validate_busy_fields(fields: &[Vec<String>]) -> Result<()> {
    if fields.is_empty() {
        bail!("Busy probe needs at least one field");
    }
    if fields.len() > MAX_BUSY_FIELDS {
        bail!("Busy probe has too many fields");
    }
    let mut seen = std::collections::HashSet::new();
    for field in fields {
        validate_field_path(field)?;
        if !seen.insert(field.clone()) {
            bail!("Busy probe has duplicate fields");
        }
    }
    Ok(())
}

fn validate_field_path(field: &[String]) -> Result<()> {
    if field.is_empty() || field.len() > MAX_FIELD_DEPTH {
        bail!("Probe field is empty or nested too deeply");
    }
    if field.iter().any(|key| {
        key.is_empty()
            || key.chars().count() > MAX_FIELD_KEY_CHARS
            || key.chars().any(|c| c.is_control())
    }) {
        bail!("Probe field keys must be nonempty and free of control characters");
    }
    Ok(())
}
