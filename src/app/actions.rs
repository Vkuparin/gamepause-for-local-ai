//! Applies one queued action on the control thread: settings, game registration
//! and the manual pause/restore commands. Tracked requests are completed or
//! rejected in one place, around the action itself.

use super::{
    Action, OptionalBackend, SharedState, confirmed_restore,
    detection::{BackgroundDetection, action_evidence, recovery_scanner},
    recovery_games, restore_outcome,
};
use crate::{
    commands::{Outcome, Waiting},
    config::{Config, write_json},
    control::{ControlState, CoreCommand},
    discovery::Game,
    engine::Engine,
    gameplay::{GameEvidence, RestoreFeedback},
    processes::Scanner,
};
use anyhow::{Context, Result, bail};
#[cfg(test)]
pub(super) fn apply_action(
    action: Action,
    engine: &mut Engine<OptionalBackend>,
    folder: &std::path::Path,
    scanner: &mut Scanner,
    games: &[Game],
    now: f64,
    state: &SharedState,
) -> Result<bool> {
    apply_action_detected(action, engine, folder, scanner, games, now, state, None)
}
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_action_detected(
    action: Action,
    engine: &mut Engine<OptionalBackend>,
    folder: &std::path::Path,
    scanner: &mut Scanner,
    games: &[Game],
    now: f64,
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<bool> {
    if let Action::Tracked { id, action } = action {
        return apply_tracked(
            id, *action, engine, folder, scanner, games, now, state, detection,
        );
    }
    let core = match action {
        Action::Pause => Some(CoreCommand::Pause),
        Action::Resume => Some(CoreCommand::Resume),
        Action::Restore => Some(CoreCommand::Restore),
        _ => None,
    };
    if let Some(command) = core
        && !core_allowed(command, engine, games, state, detection)?
    {
        return Ok(false);
    }
    match action {
        Action::Tracked { .. } => unreachable!(),
        // Consumed by the watcher loop, which owns the answer's lifetime.
        Action::PauseForGame { .. } => (),
        Action::RemoveCustom { path, name } => {
            let updated = remove_custom(&engine.config, &path, &name)?;
            return Ok(save_settings(
                updated, engine, folder, scanner, games, state,
            ));
        }
        Action::AdvancedSettings(updated) => {
            if !engine.config.advanced_settings_visible {
                bail!("Advanced settings is hidden; stale settings command refused");
            }
            return Ok(save_settings(
                *updated, engine, folder, scanner, games, state,
            ));
        }
        Action::AdvancedVisibility(visible) => {
            let mut updated = engine.config.clone();
            updated.advanced_settings_visible = visible;
            return Ok(save_settings(
                updated, engine, folder, scanner, games, state,
            ));
        }
        Action::Appearance(appearance) => {
            if !engine.config.advanced_settings_visible {
                bail!("Advanced settings is hidden; stale appearance preference refused");
            }
            let mut updated = engine.config.clone();
            updated.appearance = appearance;
            write_json(&folder.join("config.json"), &updated)?;
            engine.config.appearance = appearance;
            engine.backend.config.appearance = appearance;
            if let Ok(mut shared) = state.lock() {
                shared.config.appearance = appearance;
                shared.settings_error.clear();
                shared.revision += 1;
                shared.settings_revision += 1;
            }
        }
        Action::NotificationPreferences { visual, sound } => {
            if !engine.config.advanced_settings_visible {
                bail!("Advanced settings is hidden; stale notification preference refused");
            }
            let mut updated = engine.config.clone();
            updated.notifications_enabled = visual;
            updated.sound_enabled = sound;
            return Ok(save_settings(
                updated, engine, folder, scanner, games, state,
            ));
        }
        Action::Settings(updated) => {
            return Ok(save_settings(
                *updated, engine, folder, scanner, games, state,
            ));
        }
        Action::Disable => {
            let mut updated = engine.config.clone();
            updated.automation_enabled = !updated.automation_enabled;
            return Ok(save_settings(
                updated, engine, folder, scanner, games, state,
            ));
        }
        Action::Pause => {
            engine.remember_games(engine.gameplay.remembered_games())?;
            engine.gameplay.revoke();
            engine.request_manual_pause();
        }
        Action::StopForUpdate => {
            if !detection_ready(state) {
                bail!("Wait for successful game detection before stopping AI for updates");
            }
            engine.request_update_stop()?;
            engine.remember_games(engine.gameplay.remembered_games())?;
            engine.gameplay.revoke();
        }
        Action::Resume => {
            engine.end_update_stop();
            engine.manual_pause = false;
            engine.release_holds();
        }
        Action::Restore => manual_restore(engine, games, now, state, detection)?,
        Action::ReplaceLMLoadout(offer) => {
            if !detection_ready(state)
                || state
                    .lock()
                    .map(|s| !s.pausing_games.is_empty() || s.commands.settings_pending)
                    .unwrap_or(true)
            {
                bail!(
                    "Wait for reliable detection and no running games before replacing LM Studio models"
                );
            }
            engine.approve_lm_replacement(&offer)?;
            manual_restore(engine, games, now, state, detection)?;
        }
        Action::ConfirmedRestore { offer_id, ignored } => confirm_gameplay_restore(
            offer_id, &ignored, engine, folder, scanner, games, now, state, detection,
        )?,
        Action::RetryGameplayRestore => {
            retry_gameplay_restore(engine, games, now, state, detection)?
        }
        Action::Doctor => {
            if !engine.config.advanced_settings_visible {
                bail!("Advanced settings is hidden; stale diagnostics command refused");
            }
            let report = crate::diagnostics::doctor(&engine.config, folder);
            if let Ok(mut shared) = state.lock() {
                shared.doctor_report = Some(report);
                shared.revision += 1;
            }
        }
        Action::Verify => {
            verify_round_trip(engine, games, state, detection)?;
            return Ok(true);
        }
        Action::CheckCustomEngine { id, revision } => {
            check_custom_engine(engine, &id, revision, state)?;
        }
        Action::VerifyCustomEngine { id, revision } => {
            verify_custom_engine(engine, &id, revision, games, state, detection)?;
            return Ok(true);
        }
        Action::Refresh => return Ok(true),
        Action::Quit | Action::PowerChanged | Action::HoldsChanged => (),
    }
    Ok(false)
}
/// Whether discovery and detection are both good enough to act on gameplay.
fn detection_ready(state: &SharedState) -> bool {
    state
        .lock()
        .map(|s| s.discovery_ready && s.detection_ok && s.discovery_errors.is_empty())
        .unwrap_or(false)
}
/// Validates and saves replacement settings, then swaps them into the engine,
/// backend and scanner. Returns whether they were saved; the reason for a
/// failure is left in `settings_error`.
fn save_settings(
    updated: Config,
    engine: &mut Engine<OptionalBackend>,
    folder: &std::path::Path,
    scanner: &mut Scanner,
    games: &[Game],
    state: &SharedState,
) -> bool {
    engine.gameplay.invalidate_offer();
    let result = (|| -> Result<()> {
        updated.validate()?;
        if updated.providers != engine.config.providers
            && let Some(program) = updated.programs_to_close().find(|program| {
                games
                    .iter()
                    .any(|game| crate::discovery::inside(&program.path, &game.path))
            })
        {
            bail!(
                "{} cannot be closed for memory: it is an installed game",
                program.name()
            );
        }
        if engine.pending() {
            engine.validate_recovery_edit(&updated)?;
        }
        let replacement = Scanner::new(updated.clone())?;
        write_json(&folder.join("config.json"), &updated)?;
        if !engine.provider_pending(crate::provider::Kind::LMStudio)
            && updated.providers != engine.config.providers
        {
            engine.backend.claims = Default::default();
        }
        engine.backend.reset(updated.clone());
        engine.config = updated;
        engine.settings_changed();
        *scanner = replacement;
        Ok(())
    })();
    if let Ok(mut shared) = state.lock() {
        shared.settings_error = result
            .as_ref()
            .err()
            .map(|e| format!("Could not save settings: {e:#}"))
            .unwrap_or_default();
        shared.config = engine.config.clone();
        shared.revision += 1;
        if result.is_ok() {
            shared.settings_revision += 1;
        }
    }
    result.is_ok()
}
/// The manual Restore command, under the normal game guard.
fn manual_restore(
    engine: &mut Engine<OptionalBackend>,
    games: &[Game],
    now: f64,
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<()> {
    if engine.config.mode == "observe" {
        return Ok(());
    }
    if !state.lock().map(|s| s.discovery_ready).unwrap_or(false) {
        return Ok(());
    }
    engine.end_update_stop();
    engine.manual_pause = false;
    engine.release_holds();
    let mut guard = recovery_scanner(&engine.config)?;
    let guard_games = recovery_games(engine, games);
    let config = engine.config.clone();
    let result = engine.restore(&mut || {
        action_evidence(detection, &mut guard, &config, &guard_games, true)
            .is_none_or(|evidence| evidence.pausing())
    });
    engine.restore_failed = true;
    engine.attempt(result, now);
    Ok(())
}
/// The answer to a gameplay restore offer, with any "ignore in future" choices.
#[allow(clippy::too_many_arguments)]
fn confirm_gameplay_restore(
    offer_id: u64,
    ignored: &[String],
    engine: &mut Engine<OptionalBackend>,
    folder: &std::path::Path,
    scanner: &mut Scanner,
    games: &[Game],
    now: f64,
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<()> {
    let ready = detection_ready(state);
    let known = recovery_games(engine, games);
    let mut guard = recovery_scanner(&engine.config)?;
    let feedback = confirmed_restore(
        engine,
        offer_id,
        ignored,
        now,
        ready,
        &mut |config| action_evidence(detection, &mut guard, config, &known, ready),
        &mut |config| {
            write_json(&folder.join("config.json"), config)?;
            if let Ok(mut shared) = state.lock() {
                shared.config = config.clone();
                shared.revision += 1;
                shared.settings_revision += 1;
            }
            Ok(())
        },
    );
    engine.backend.config = engine.config.clone();
    *scanner = Scanner::new(engine.config.clone())?;
    if let Ok(mut shared) = state.lock() {
        shared.restore_feedback = Some(feedback);
        shared.restore_offer = engine.gameplay.offer();
        shared.coexistence = engine.gameplay.active();
        shared.config = engine.config.clone();
        shared.revision += 1;
    }
    Ok(())
}
/// Retries a gameplay restore that was approved earlier and is still pending.
fn retry_gameplay_restore(
    engine: &mut Engine<OptionalBackend>,
    games: &[Game],
    now: f64,
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<()> {
    let ready = detection_ready(state);
    if !ready || !engine.pending() || !engine.gameplay.active() || engine.activity.busy() {
        if !ready {
            engine.gameplay.revoke();
        }
        if let Ok(mut shared) = state.lock() {
            let feedback = shared.restore_feedback.get_or_insert_with(Default::default);
            feedback.accepted = false;
            feedback.restoration =
                "Gameplay retry is unavailable; no model operation performed.".into();
        }
        return Ok(());
    }
    let known = recovery_games(engine, games);
    let mut guard = recovery_scanner(&engine.config)?;
    let config = engine.config.clone();
    let result = engine
        .restore_gameplay(&mut || action_evidence(detection, &mut guard, &config, &known, ready));
    let outcome = restore_outcome(engine, &result);
    engine.restore_failed = true;
    engine.attempt(result, now);
    if let Ok(mut shared) = state.lock() {
        let feedback = shared.restore_feedback.get_or_insert_with(Default::default);
        feedback.accepted = true;
        feedback.restoration = outcome;
    }
    Ok(())
}
/// The Advanced round-trip test; publishes its report for the dashboard.
fn verify_round_trip(
    engine: &mut Engine<OptionalBackend>,
    games: &[Game],
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<()> {
    if !engine.config.advanced_settings_visible {
        bail!("Advanced settings is hidden; stale test command refused");
    }
    let ready = state
        .lock()
        .map(|s| s.discovery_ready && s.discovery_errors.is_empty())
        .unwrap_or(false);
    let guard_games = recovery_games(engine, games);
    let mut guard = recovery_scanner(&engine.config)?;
    let config = engine.config.clone();
    let report = engine.verify_round_trip(&mut || {
        !ready
            || action_evidence(detection, &mut guard, &config, &guard_games, ready)
                .is_none_or(|evidence| evidence.gaming())
    });
    if let Ok(mut shared) = state.lock() {
        shared.verifying = false;
        shared.pending = engine.pending();
        shared.verify_report = Some(report.clone());
        shared.message = report.summary.clone();
        shared.revision += 1;
    }
    Ok(())
}
/// Read-only custom-engine configuration check on the worker thread. Never
/// holds the shared lock across OS/HTTP work, never takes claims or mutates.
fn check_custom_engine(
    engine: &Engine<OptionalBackend>,
    id: &str,
    revision: u64,
    state: &SharedState,
) -> Result<()> {
    if !engine.config.advanced_settings_visible {
        bail!("Advanced settings is hidden; stale check command refused");
    }
    if engine.activity.busy() {
        bail!("Control work is currently active; wait before checking this engine");
    }
    let current_rev = state
        .lock()
        .map(|s| s.settings_revision)
        .unwrap_or(u64::MAX);
    if current_rev != revision {
        bail!("Settings changed before the check ran; check the saved configuration again");
    }
    let profile = engine
        .config
        .providers
        .iter()
        .find_map(|p| match p {
            crate::config::Provider::Custom {
                id: pid, profile, ..
            } if pid == id => Some((**profile).clone()),
            _ => None,
        })
        .context("Saved custom engine profile was not found")?;
    let mut os = crate::custom_engine::WindowsEngineOs;
    let report = crate::custom_engine::check_profile(&mut os, id, revision, &profile);
    if let Ok(mut shared) = state.lock() {
        // Never overwrite newer settings with a stale check result.
        if shared.settings_revision == revision {
            shared.custom_checks.insert(id.to_string(), report);
            shared.revision += 1;
        }
    }
    Ok(())
}
/// Scoped live pause-and-restore test for one saved, enabled custom engine ID.
fn verify_custom_engine(
    engine: &mut Engine<OptionalBackend>,
    id: &str,
    revision: u64,
    games: &[Game],
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<()> {
    if !engine.config.advanced_settings_visible {
        bail!("Advanced settings is hidden; stale test command refused");
    }
    let (ready, current_rev) = state
        .lock()
        .map(|s| {
            (
                s.discovery_ready && s.discovery_errors.is_empty(),
                s.settings_revision,
            )
        })
        .unwrap_or((false, u64::MAX));
    if current_rev != revision {
        bail!("Settings changed; review and save the profile before testing");
    }
    let guard_games = recovery_games(engine, games);
    let mut guard = recovery_scanner(&engine.config)?;
    let config = engine.config.clone();
    let report = engine.verify_custom_engine(id, &mut || {
        !ready
            || action_evidence(detection, &mut guard, &config, &guard_games, ready)
                .is_none_or(|evidence| evidence.gaming())
    });
    if let Ok(mut shared) = state.lock() {
        shared.verifying = false;
        shared.pending = engine.pending();
        shared.provider_statuses = engine.provider_statuses.clone();
        shared
            .custom_verify_reports
            .insert(id.to_string(), (revision, report.clone()));
        shared.message = report.summary.clone();
        shared.revision += 1;
    }
    Ok(())
}
pub fn remove_custom(config: &Config, path: &str, name: &str) -> Result<Config> {
    let index = config
        .extra_games
        .iter()
        .position(|game| crate::discovery::same_path(&game.path, path) && game.name == name)
        .context("Selected custom game changed or was removed; select it again")?;
    let mut updated = config.clone();
    updated.extra_games.remove(index);
    updated.validate()?;
    Ok(updated)
}

/// Runs a tracked request and reports its outcome to the command tracker. This is
/// the one place a request is completed, rejected or left waiting.
#[allow(clippy::too_many_arguments)]
fn apply_tracked(
    id: u64,
    action: Action,
    engine: &mut Engine<OptionalBackend>,
    folder: &std::path::Path,
    scanner: &mut Scanner,
    games: &[Game],
    now: f64,
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<bool> {
    let settings = action.changes_settings();
    let refresh = matches!(action, Action::Refresh);
    let before = engine.config.clone();
    let waiting = match action {
        Action::Pause => Some(Waiting::Pause),
        Action::StopForUpdate => Some(Waiting::Update),
        Action::Restore
        | Action::ConfirmedRestore { .. }
        | Action::RetryGameplayRestore
        | Action::ReplaceLMLoadout(_) => Some(Waiting::Restore),
        _ => None,
    };
    let success = match &action {
        Action::RemoveCustom { name, .. } => format!("Removed custom game \"{name}\"; saved."),
        Action::Settings(_)
        | Action::AdvancedSettings(_)
        | Action::AdvancedVisibility(_)
        | Action::NotificationPreferences { .. }
        | Action::Appearance(_)
        | Action::Disable => "Settings saved.".into(),
        Action::Resume => "The pause was ended. AI resumes when no game needs the GPU.".into(),
        Action::Doctor => "Diagnostics finished. See Advanced > Diagnostics.".into(),
        Action::CheckCustomEngine { .. } => "Configuration check finished.".into(),
        Action::PauseForGame { .. } => "Pausing AI for this game.".into(),
        _ => "Command completed.".into(),
    };
    let gameplay = matches!(
        action,
        Action::ConfirmedRestore { .. } | Action::RetryGameplayRestore
    );
    let verify = matches!(action, Action::Verify | Action::VerifyCustomEngine { .. });
    // A single engine's test has its own report; the round-trip test's may be
    // absent or from an earlier run.
    let verify_custom_id = match &action {
        Action::VerifyCustomEngine { id, .. } => Some(id.clone()),
        _ => None,
    };
    let doctor = matches!(action, Action::Doctor);
    let check_custom_id = match &action {
        Action::CheckCustomEngine { id, .. } => Some(id.clone()),
        _ => None,
    };
    if let Ok(mut shared) = state.lock() {
        shared.settings_error.clear();
        shared
            .commands
            .update(id, Outcome::Working, "Processing request...");
    }
    let result = apply_action_detected(
        action, engine, folder, scanner, games, now, state, detection,
    );
    if let Ok(mut shared) = state.lock() {
        if doctor {
            shared.doctor_pending = false;
        }
        if let Some(ref cid) = check_custom_id {
            shared.custom_check_pending.remove(cid);
        }
        if settings {
            shared.commands.settings_pending = false;
        }
        if verify && result.is_err() {
            shared.verifying = false;
        }
        let failure = result
            .as_ref()
            .err()
            .map(|e| format!("Command failed: {e:#}"))
            .or_else(|| (!shared.settings_error.is_empty()).then(|| shared.settings_error.clone()));
        if let Some(failure) = failure {
            shared.commands.update(id, Outcome::Failed, failure);
            shared.settings_error.clear();
        } else if refresh {
            // run() binds this request to the next dispatch generation.
        } else if gameplay {
            let text = shared
                .restore_feedback
                .as_ref()
                .map(RestoreFeedback::text)
                .unwrap_or_default();
            let failed = !engine.last_error.is_empty()
                || shared
                    .restore_feedback
                    .as_ref()
                    .is_some_and(|feedback| feedback.preference_failure)
                || !shared
                    .restore_feedback
                    .as_ref()
                    .is_some_and(|feedback| feedback.accepted);
            shared.commands.update(
                id,
                if failed {
                    Outcome::Failed
                } else if engine.pending() {
                    Outcome::Working
                } else {
                    Outcome::Completed
                },
                text,
            );
            if !failed && engine.pending() {
                let exclusions = shared
                    .restore_feedback
                    .as_ref()
                    .map(|f| f.exclusions.clone())
                    .unwrap_or_default();
                shared.commands.waiting = Some((id, Waiting::GameplayRestore(exclusions)));
            }
        } else if verify {
            let report = match &verify_custom_id {
                Some(engine) => shared.custom_verify_reports.get(engine).map(|(_, r)| r),
                None => shared.verify_report.as_ref(),
            };
            if let Some(report) = report {
                let summary = crate::dashboard::render_verify_report(report);
                let outcome = if report.ok {
                    Outcome::Completed
                } else {
                    Outcome::Failed
                };
                shared.commands.update(id, outcome, summary);
            }
        } else if let Some(waiting) = waiting {
            shared.commands.waiting = Some((id, waiting));
        } else {
            let unchanged = settings && before == engine.config;
            shared.commands.update(
                id,
                if unchanged {
                    Outcome::NoChange
                } else {
                    Outcome::Completed
                },
                if unchanged {
                    "Settings unchanged.".into()
                } else {
                    success
                },
            );
        }
    }
    result
}
/// Whether a manual command is still allowed, judged from engine evidence and a
/// fresh, exclusion-free scan. A refusal leaves its reason in `settings_error`.
fn core_allowed(
    command: CoreCommand,
    engine: &Engine<OptionalBackend>,
    games: &[Game],
    state: &SharedState,
    detection: Option<&BackgroundDetection>,
) -> Result<bool> {
    // Revalidate against engine evidence and a fresh, exclusion-free scan.
    // A queued UI click cannot create/release a hold by toggling stale state.
    let ready = detection_ready(state);
    let mut guard = recovery_scanner(&engine.config)?;
    let current = action_evidence(
        detection,
        &mut guard,
        &engine.config,
        &recovery_games(engine, games),
        ready,
    );
    let controls = ControlState {
        activity: engine.activity,
        active_mode: engine.config.mode == "active",
        provider_enabled: engine.config.any_provider_enabled(),
        detection_ready: ready && !engine.disabled && current.is_some(),
        gaming: current.as_ref().is_some_and(GameEvidence::pausing),
        pending: engine.pending(),
        manual_hold: engine.paused_by_hand(),
        gameplay_restore: false,
        coexistence: engine.gameplay.active(),
    };
    let availability = controls.availability();
    if !availability.allows(command) {
        if let Ok(mut shared) = state.lock() {
            shared.settings_error = availability.reason.into();
        }
        return Ok(false);
    }
    Ok(true)
}
