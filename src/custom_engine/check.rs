//! Bounded read-only configuration check and allowlisted diagnostic summary
//! for custom engines (ticket-08).
//!
//! Nothing in this module acquires ownership claims, starts or stops any
//! process, writes a recovery journal, or logs raw paths, tokens, commands,
//! HTTP bodies or ports into the clipboard diagnostic DTO.

use std::time::{Instant, SystemTime};

use serde::Serialize;

use super::basalt_api::{Client, Fault, MINIMUM_VERSION};
use super::config::{CustomProfile, Preset, StopMethod};
use super::probe::{BusyObservation, Probe, ReadyObservation};
use super::target::{EngineOs, Observation, pid_in_tree};

/// Typed read-only check result for one saved custom profile at one
/// configuration revision. Checking configuration never certifies lifecycle
/// compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    pub provider_id: String,
    pub config_revision: u64,
    pub preset: Preset,
    pub observed_at: u64,
    pub elapsed_ms: u64,
    pub ok: bool,
    pub target_state: String,
    pub launcher_ok: bool,
    pub stop_ok: bool,
    pub listener_state: String,
    pub busy_state: String,
    pub busy_http_status: Option<u16>,
    pub ready_state: String,
    pub ready_http_status: Option<u16>,
    pub error_category: Option<String>,
    pub summary: String,
}

/// Strict allowlist DTO for "Copy diagnostic summary". Constructed solely
/// from typed report fields — never paths, usernames, commands, environment,
/// bearer tokens, HTTP bodies, prompts, PIDs, or ports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiagnosticSummaryDto {
    pub gamepause_version: &'static str,
    pub preset: Preset,
    pub config_revision: u64,
    pub local_test_status: String,
    pub target_state: String,
    pub launcher_ok: bool,
    pub stop_ok: bool,
    pub listener_state: String,
    pub busy_state: String,
    pub busy_http_status: Option<u16>,
    pub ready_state: String,
    pub ready_http_status: Option<u16>,
    pub elapsed_ms: u64,
    pub error_category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
}

impl CheckReport {
    /// Build an allowlisted clipboard summary DTO from this check report and
    /// optional local test status / user-entered engine version.
    pub fn diagnostic_dto(
        &self,
        local_test_status: &str,
        engine_version: Option<&str>,
    ) -> DiagnosticSummaryDto {
        let engine_version = engine_version
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| {
                v.chars()
                    .filter(|c| !c.is_control())
                    .take(64)
                    .collect::<String>()
            })
            .filter(|v| !v.is_empty());
        DiagnosticSummaryDto {
            gamepause_version: env!("CARGO_PKG_VERSION"),
            preset: self.preset,
            config_revision: self.config_revision,
            local_test_status: local_test_status.to_string(),
            target_state: self.target_state.clone(),
            launcher_ok: self.launcher_ok,
            stop_ok: self.stop_ok,
            listener_state: self.listener_state.clone(),
            busy_state: self.busy_state.clone(),
            busy_http_status: self.busy_http_status,
            ready_state: self.ready_state.clone(),
            ready_http_status: self.ready_http_status,
            elapsed_ms: self.elapsed_ms,
            error_category: self.error_category.clone(),
            engine_version,
        }
    }
}

impl DiagnosticSummaryDto {
    pub fn to_clipboard_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

/// The read-only check for an engine held through its own API: one request to
/// `/v1/status`, sent only while a single process listens on the address.
fn check_api_hold<O: EngineOs>(
    os: &mut O,
    provider_id: &str,
    config_revision: u64,
    profile: &CustomProfile,
    started: Instant,
    observed_at: u64,
) -> CheckReport {
    let answer = Client::new(profile)
        .map_err(|_| Fault::NotListening)
        .and_then(
            |client| match os.listener_owners(client.port()).as_deref() {
                Ok([_]) => client.status().and_then(|mut status| {
                    status.engine = client.version(&status)?;
                    Ok(status)
                }),
                Ok([]) => Err(Fault::NotListening),
                _ => Err(Fault::Listener),
            },
        );
    let mut report = CheckReport {
        provider_id: provider_id.into(),
        config_revision,
        preset: profile.preset,
        observed_at,
        elapsed_ms: started.elapsed().as_millis() as u64,
        ok: false,
        target_state: "unknown".into(),
        launcher_ok: true,
        stop_ok: true,
        listener_state: "matched".into(),
        busy_state: "skipped".into(),
        busy_http_status: None,
        ready_state: "skipped".into(),
        ready_http_status: None,
        error_category: None,
        summary: String::new(),
    };
    match answer {
        Ok(status) => {
            report.target_state = "running".into();
            report.ready_http_status = Some(200);
            report.ready_state = if status.residency.loaded {
                "ready"
            } else {
                "not_ready"
            }
            .into();
            report.busy_state = match (status.running, status.queued) {
                (Some(0), Some(0)) => "idle",
                (Some(_), Some(_)) => "busy",
                _ => "unknown",
            }
            .into();
            match status.engine {
                Some(version) if version >= MINIMUM_VERSION => {
                    report.ok = true;
                    report.summary = if status.version_pending {
                        "Basalt answered and accepted the key. It names its version once a model has been loaded.".into()
                    } else {
                        format!("Basalt {version} answered and accepted the key.")
                    };
                    if status.residency.paused {
                        report.summary.push_str(
                            " It is already paused by another controller, so GamePause would leave it alone.",
                        );
                    }
                    report.summary.push_str(" Nothing was changed.");
                }
                other => {
                    report.error_category = Some("version_refused".into());
                    report.summary = format!(
                        "{} API holds require version {MINIMUM_VERSION} or later.",
                        other.map_or_else(
                            || "Basalt did not report its version.".into(),
                            |version| format!("Basalt {version} is too old."),
                        )
                    );
                }
            }
        }
        Err(Fault::NotListening) => {
            report.ok = true;
            report.target_state = "absent".into();
            report.listener_state = "not_listening".into();
            report.summary = "Not running; start it normally to test.".into();
        }
        Err(fault) => {
            let (category, http) = match fault {
                Fault::Listener => {
                    report.listener_state = "conflict".into();
                    ("listener_conflict", None)
                }
                Fault::Key => ("key_unreadable", None),
                Fault::Refused(status) => ("auth_refused", Some(status)),
                Fault::NoRoute => ("no_hold_api", Some(404)),
                Fault::Http(status) => ("http_status", Some(status)),
                Fault::Timeout => ("timeout", None),
                Fault::Starting => ("starting", Some(200)),
                Fault::Unexpected(_) => ("unexpected_answer", Some(200)),
                Fault::Dropped | Fault::NotListening => ("unreachable", None),
            };
            report.error_category = Some(category.into());
            report.ready_http_status = http;
            report.summary = format!("{fault}.");
        }
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    report
}

/// Run a strictly read-only configuration check against one saved profile.
/// Acquires no claims, starts/stops nothing, and writes no journal.
pub fn check_profile<O: EngineOs>(
    os: &mut O,
    provider_id: &str,
    config_revision: u64,
    profile: &CustomProfile,
) -> CheckReport {
    let started = Instant::now();
    let observed_at = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    if profile.validate().is_err() {
        return CheckReport {
            provider_id: provider_id.into(),
            config_revision,
            preset: profile.preset,
            observed_at,
            elapsed_ms: started.elapsed().as_millis() as u64,
            ok: false,
            target_state: "invalid".into(),
            launcher_ok: false,
            stop_ok: false,
            listener_state: "skipped".into(),
            busy_state: "skipped".into(),
            busy_http_status: None,
            ready_state: "skipped".into(),
            ready_http_status: None,
            error_category: Some("invalid_config".into()),
            summary: "Configuration is structurally invalid; review the required fields.".into(),
        };
    }

    if profile.holds_through_api() {
        return check_api_hold(
            os,
            provider_id,
            config_revision,
            profile,
            started,
            observed_at,
        );
    }

    let launcher_ok = os
        .resolve_launcher(
            &profile.launcher.path,
            profile.launcher.working_dir.as_deref(),
        )
        .is_ok();
    let stop_ok = match &profile.stop {
        Some(StopMethod::Command { path, working_dir }) => {
            os.resolve_launcher(path, working_dir.as_deref()).is_ok()
        }
        Some(StopMethod::Terminate) => true,
        Some(StopMethod::BasaltApi) | None => false,
    };

    let mut error_category: Option<String> = None;
    let mut notes: Vec<String> = Vec::new();
    if !launcher_ok {
        error_category = Some("launcher_unavailable".into());
        notes.push("Startup script is missing or cannot be resolved.".into());
    }
    if !stop_ok {
        error_category.get_or_insert_with(|| "stop_unavailable".into());
        notes.push("Stop script is missing or stop method is not configured.".into());
    }

    let (target_state, running_root) = match os.observe(&profile.target_exe) {
        Ok(Observation::Absent) => ("absent".to_string(), None),
        Ok(Observation::One(found)) => ("running".to_string(), Some(found)),
        Ok(Observation::Ambiguous(_)) => {
            error_category.get_or_insert_with(|| "ambiguous_target".into());
            notes.push(
                "Multiple processes match the engine executable; stop other instances.".into(),
            );
            ("ambiguous".to_string(), None)
        }
        Ok(Observation::Unknown(_)) | Err(_) => {
            error_category.get_or_insert_with(|| "target_unknown".into());
            notes.push(
                "Engine process identity could not be verified; select the exact executable."
                    .into(),
            );
            ("unknown".to_string(), None)
        }
    };

    let port = profile.endpoint.as_ref().and_then(|e| {
        crate::config::normalized_endpoint(&e.address)
            .ok()
            .and_then(|norm| {
                norm.rsplit_once(':')
                    .and_then(|(_, p)| p.parse::<u16>().ok())
            })
    });
    let listener_state = match port {
        None => "not_configured".to_string(),
        Some(port) => match os.listener_owners(port) {
            Ok(owners) if owners.is_empty() => "not_listening".to_string(),
            Ok(owners) => match running_root.as_ref() {
                Some(root)
                    if owners.len() == 1 && pid_in_tree(os, root, owners[0]).unwrap_or(false) =>
                {
                    "matched".to_string()
                }
                _ => {
                    error_category.get_or_insert_with(|| "listener_conflict".into());
                    notes.push(
                        "Configured port is owned by a process outside the engine's process tree; \
                         check the endpoint port."
                            .into(),
                    );
                    "conflict".to_string()
                }
            },
            Err(_) => {
                error_category.get_or_insert_with(|| "listener_unknown".into());
                notes.push("Endpoint listener ownership could not be verified.".into());
                "unknown".to_string()
            }
        },
    };

    let mut busy_state = "skipped".to_string();
    let mut busy_http_status = None;
    let mut ready_state = "skipped".to_string();
    let mut ready_http_status = None;

    if let Some(root) = running_root.as_ref() {
        if profile.busy.is_none() {
            busy_state = "unmonitored".into();
            notes.push("Idle status unavailable (no busy probe configured).".into());
        } else if let Ok(probe) = Probe::new(profile) {
            let check = probe.busy_in_tree(profile, os, root);
            busy_http_status = check.diagnostic.http_status;
            match check.observation {
                BusyObservation::Idle => busy_state = "idle".into(),
                BusyObservation::Busy => {
                    busy_state = "busy".into();
                    notes.push("Engine is currently busy generating.".into());
                }
                BusyObservation::Unmonitored => {
                    busy_state = "unmonitored".into();
                    notes.push("Idle status unavailable (no busy probe configured).".into());
                }
                BusyObservation::Unknown(cat) => {
                    busy_state = "unknown".into();
                    error_category
                        .get_or_insert_with(|| format!("busy_{cat:?}").to_ascii_lowercase());
                    notes.push(format!(
                        "Busy probe failed ({cat:?}); check port, path or bearer credentials."
                    ));
                }
            }
        } else {
            busy_state = "unknown".into();
            error_category.get_or_insert_with(|| "invalid_endpoint".into());
        }

        if profile.ready.is_none() {
            ready_state = "process_only".into();
        } else if let Ok(probe) = Probe::new(profile) {
            let check = probe.ready_in_tree(profile, os, root);
            ready_http_status = check.diagnostic.http_status;
            match check.observation {
                ReadyObservation::Ready => ready_state = "ready".into(),
                ReadyObservation::NotReady => {
                    ready_state = "not_ready".into();
                    notes.push("Engine is running but not ready yet.".into());
                }
                ReadyObservation::ProcessOnly => ready_state = "process_only".into(),
                ReadyObservation::Unknown(cat) => {
                    ready_state = "unknown".into();
                    error_category
                        .get_or_insert_with(|| format!("ready_{cat:?}").to_ascii_lowercase());
                    notes.push(format!(
                        "Readiness probe failed ({cat:?}); check port, path or bearer credentials."
                    ));
                }
            }
        } else {
            ready_state = "unknown".into();
            error_category.get_or_insert_with(|| "invalid_endpoint".into());
        }
    } else if target_state == "absent" {
        notes.insert(0, "Not running; start it normally to test.".into());
    }

    let ok = launcher_ok
        && stop_ok
        && error_category.is_none()
        && matches!(target_state.as_str(), "absent" | "running");

    let summary = if notes.is_empty() {
        if ready_state == "process_only" {
            "Configuration check passed (process running; readiness probe not configured). Not a lifecycle test.".into()
        } else {
            "Configuration check passed (engine observed and probes answered). Not a lifecycle test.".into()
        }
    } else {
        notes.join(" ")
    };

    CheckReport {
        provider_id: provider_id.into(),
        config_revision,
        preset: profile.preset,
        observed_at,
        elapsed_ms: started.elapsed().as_millis() as u64,
        ok,
        target_state,
        launcher_ok,
        stop_ok,
        listener_state,
        busy_state,
        busy_http_status,
        ready_state,
        ready_http_status,
        error_category,
        summary,
    }
}
