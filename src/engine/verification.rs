//! The round-trip test: pause and restore the loaded models once, under the
//! same durable recovery as a real pause, and report each step.

use super::Engine;
use crate::{
    control::Activity, lmstudio::Backend, provider::Backend as ProviderBackend, recovery::Intent,
};
use anyhow::{Result, bail};
/// Per-step outcome of the P2-1 round-trip verify, so the dashboard and the
/// `gamepause verify` CLI can render exactly what happened at each stage
/// (capture / unload / verify-unloaded / restore / field-compare).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VerifyStep {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}
/// The result of one round-trip verify run.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VerifyReport {
    pub steps: Vec<VerifyStep>,
    pub ok: bool,
    pub summary: String,
}
impl<B: Backend> Engine<B> {
    /// Round-trip the live models through the same durable journal as gaming.
    /// The caller supplies a fail-closed game/quit guard checked between stages.
    pub fn verify_round_trip(&mut self, cancelled: &mut dyn FnMut() -> bool) -> VerifyReport {
        let mut steps = Vec::new();
        let mut phase = "guard";
        let result = (|| -> Result<()> {
            if self.servers.in_flight(&self.config) {
                bail!("A server is still starting; run the test when it is running");
            }
            self.refresh_installed();
            let test_lm = self.config.lm_enabled() && !self.lm_missing && !self.lm_idle;
            let test_ollama = self.config.ollama_enabled();
            let test_hermes = self.config.hermes_enabled();
            let servers = self
                .config
                .providers
                .iter()
                .filter(|provider| provider.enabled() && provider.api_hold().is_some())
                .map(|provider| (provider.id().to_owned(), provider.display_name().to_owned()))
                .collect::<Vec<_>>();
            if self.config.mode != "active"
                || !(test_lm || test_ollama || test_hermes || !servers.is_empty())
                || self.disabled
                || self.paused_by_hand()
                || self.pending()
            {
                bail!(
                    "Verification unavailable in observe/disabled/paused mode or while recovery is pending"
                );
            }
            if cancelled() {
                bail!(
                    "Verification unavailable while a game is running or detection is unavailable"
                );
            }
            self.set_activity(Activity::Verifying);
            if !test_lm {
                if test_ollama {
                    self.verify_ollama(&mut steps, cancelled)?;
                }
                if test_hermes {
                    self.verify_hermes(&mut steps, cancelled)?;
                }
                for (id, name) in &servers {
                    self.verify_hold(id, name, &mut steps, cancelled)?;
                }
                return Ok(());
            }
            phase = "capture";
            let snapshot = self.backend.capture()?;
            snapshot.validate_recovery()?;
            self.intent = Intent::Pause;
            // The adapter payload stays schema 2 inside the guarded schema-3 envelope.
            self.state = Some(snapshot);
            self.save()?;
            steps.push(VerifyStep {
                name: "capture".into(),
                ok: true,
                detail: "Snapshot persisted before unloading".into(),
            });
            let unloaded = self.pause_scoped(cancelled, true);
            steps.push(VerifyStep {
                name: "unload".into(),
                ok: unloaded.is_ok(),
                detail: unloaded
                    .as_ref()
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "Captured models unloaded".into()),
            });
            // Even a partial unload must be recovered; retain the original failure.
            let check = if unloaded.is_ok() {
                self.backend.resident_keys().and_then(|models| {
                    if !models.is_empty() {
                        bail!("Models still loaded after unload");
                    }
                    Ok(())
                })
            } else {
                Ok(())
            };
            if unloaded.is_ok() {
                steps.push(VerifyStep {
                    name: "verify-unloaded".into(),
                    ok: check.is_ok(),
                    detail: check
                        .as_ref()
                        .err()
                        .map(|e| format!("{e:#}"))
                        .unwrap_or_else(|| "Inventory empty".into()),
                });
            }
            let recovered = self.restore_checked(cancelled, true).and_then(|()| {
                if self.pending() {
                    bail!("Game detected; restoration deferred, recovery pending");
                }
                Ok(())
            });
            steps.push(VerifyStep {
                name: "restore".into(),
                ok: recovered.is_ok(),
                detail: recovered
                    .as_ref()
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "Models and original server state restored".into()),
            });
            steps.push(VerifyStep {
                name: "verify-fields".into(),
                ok: recovered.is_ok(),
                detail: recovered
                    .as_ref()
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| {
                        "Load configuration verified before clearing recovery".into()
                    }),
            });
            unloaded?;
            check?;
            recovered?;
            if test_ollama {
                self.verify_ollama(&mut steps, cancelled)?;
            }
            if test_hermes {
                self.verify_hermes(&mut steps, cancelled)?;
            }
            for (id, name) in &servers {
                self.verify_hold(id, name, &mut steps, cancelled)?;
            }
            Ok(())
        })();
        self.verify_scope = None;
        if let Err(error) = result {
            if steps.is_empty() {
                steps.push(VerifyStep {
                    name: phase.into(),
                    ok: false,
                    detail: format!("{error:#}"),
                });
            }
            self.last_error = format!("{error:#}");
            self.set_activity(Activity::PartialFailure);
        }
        let ok = !steps.is_empty() && steps.iter().all(|s| s.ok);
        if ok {
            self.last_error.clear();
        }
        let summary = if ok {
            "Round-trip verify passed".into()
        } else {
            format!(
                "Round-trip verify failed{}: {}",
                if self.pending() {
                    " — recovery pending"
                } else {
                    ""
                },
                self.last_error
            )
        };
        let report = VerifyReport { steps, ok, summary };
        self.verify_report = Some(report.clone());
        report
    }
    /// Ollama's half of the round-trip test: capture, unload with verified
    /// absence, then reload and verify identity, context and residency.
    fn verify_ollama(
        &mut self,
        steps: &mut Vec<VerifyStep>,
        cancelled: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        self.verify_scope = Some(super::VerifyScope::Kind(crate::provider::Kind::Ollama));
        let unloaded = self.pause_scoped(cancelled, false);
        let captured = self.recovery.as_ref().and_then(|journal| {
            journal
                .providers
                .iter()
                .find_map(|entry| match &entry.payload {
                    crate::recovery::Payload::Ollama(snapshot) => Some(snapshot.clone()),
                    _ => None,
                })
        });
        steps.push(VerifyStep {
            name: "ollama-unload".into(),
            ok: unloaded.is_ok(),
            detail: match (&unloaded, &captured) {
                (Err(error), _) => format!("{error:#}"),
                (Ok(()), Some(snapshot)) if snapshot.absent => {
                    "Ollama is not running; nothing to test".into()
                }
                (Ok(()), Some(snapshot)) if snapshot.units() == 0 => {
                    "No Ollama models are loaded; nothing to test".into()
                }
                (Ok(()), Some(snapshot)) => format!(
                    "{} model(s) unloaded and verified absent. {}",
                    snapshot.units(),
                    snapshot.note()
                )
                .trim_end()
                .into(),
                (Ok(()), None) => "No Ollama capture was recorded".into(),
            },
        });
        // Even a partial unload must be recovered; retain the original failure.
        let recovered = self.restore_checked(cancelled, false).and_then(|()| {
            if self.pending() {
                bail!("Game detected; restoration deferred, recovery pending");
            }
            Ok(())
        });
        steps.push(VerifyStep {
            name: "ollama-restore".into(),
            ok: recovered.is_ok(),
            detail: recovered
                .as_ref()
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_else(|| {
                    "Restorable models reloaded; identity, context and residency verified".into()
                }),
        });
        unloaded?;
        recovered
    }
    fn verify_hermes(
        &mut self,
        steps: &mut Vec<VerifyStep>,
        cancelled: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        self.verify_scope = Some(super::VerifyScope::Kind(crate::provider::Kind::Hermes));
        let paused = self.pause_scoped(cancelled, false);
        steps.push(VerifyStep {
            name: "hermes-pause".into(),
            ok: paused.is_ok(),
            detail: paused
                .as_ref()
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_else(|| {
                    "Managed runtime paused and absence verified; an absent runtime is left alone"
                        .into()
                }),
        });
        let restored = self.restore_checked(cancelled, false).and_then(|()| {
            if self.pending() {
                bail!("Hermes recovery is still pending");
            }
            Ok(())
        });
        steps.push(VerifyStep {
            name: "hermes-restore".into(),
            ok: restored.is_ok(),
            detail: restored
                .as_ref()
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_else(|| {
                    "Original runtime state and captured model content/context verified".into()
                }),
        });
        paused?;
        restored
    }
    /// One API-held server: pause with verified unload, then release. A server
    /// that is not running has nothing to test; one that another controller
    /// holds fails the test, because GamePause does not control it.
    fn verify_hold(
        &mut self,
        id: &str,
        name: &str,
        steps: &mut Vec<VerifyStep>,
        cancelled: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        use crate::custom_engine::HoldStage;
        self.verify_scope = Some(super::VerifyScope::Custom(id.into()));
        let paused = self.pause_scoped(cancelled, false);
        let stage = self.recovery.as_ref().and_then(|journal| {
            journal
                .providers
                .iter()
                .find_map(|entry| match &entry.payload {
                    crate::recovery::Payload::Basalt(hold) if entry.binding.id == id => {
                        Some(hold.stage)
                    }
                    _ => None,
                })
        });
        let foreign = stage == Some(HoldStage::Foreign);
        let absent = stage == Some(HoldStage::Absent);
        steps.push(VerifyStep {
            name: format!("{id}-pause"),
            ok: paused.is_ok() && !foreign,
            detail: match &paused {
                Err(error) => format!("{error:#}"),
                Ok(()) if foreign => {
                    format!("Another controller already holds {name}; it was left alone")
                }
                Ok(()) if absent => format!("{name} is not running; nothing to test"),
                Ok(()) => format!("{name} reports paused with nothing loaded"),
            },
        });
        let restored = self.restore_checked(cancelled, false).and_then(|()| {
            if self.pending() {
                bail!("{name} recovery is still pending");
            }
            Ok(())
        });
        steps.push(VerifyStep {
            name: format!("{id}-restore"),
            ok: restored.is_ok(),
            detail: match &restored {
                Err(error) => format!("{error:#}"),
                Ok(()) if foreign || absent => "Nothing was released".into(),
                Ok(()) => format!("{name} accepts requests again"),
            },
        });
        paused?;
        restored?;
        if foreign {
            bail!("Another controller holds {name}; release it there first");
        }
        Ok(())
    }
    /// Scoped live pause-and-restore test for one saved, enabled custom engine
    /// binding ID. Uses the exact same coordinator, durable journal, ownership
    /// claims and game guards as real gameplay; leaves all other providers
    /// untouched and clears `verify_scope` on every exit.
    pub fn verify_custom_engine(
        &mut self,
        id: &str,
        cancelled: &mut dyn FnMut() -> bool,
    ) -> VerifyReport {
        let mut steps = Vec::new();
        let mut phase = "guard";
        let mut process_only = false;
        let mut api_hold = false;
        let result = (|| -> Result<()> {
            if self.servers.in_flight(&self.config) {
                bail!("A server is still starting; run the test when it is running");
            }
            if self.config.mode != "active"
                || self.disabled
                || self.paused_by_hand()
                || self.pending()
            {
                bail!(
                    "Custom engine test unavailable in observe/disabled/paused mode or while \
                     recovery is pending"
                );
            }
            let Some(crate::config::Provider::Custom {
                enabled, profile, ..
            }) = self.config.providers.iter().find(|p| p.id() == id)
            else {
                bail!("Saved custom engine profile was not found");
            };
            if !enabled {
                bail!("Enable and save this custom engine before running a live test");
            }
            profile.validate_enabled()?;
            api_hold = profile.holds_through_api();
            process_only = profile.ready.is_none() && !api_hold;
            if cancelled() {
                bail!(
                    "Custom engine test unavailable while a game is running or detection is \
                     unavailable"
                );
            }
            self.set_activity(Activity::Verifying);
            self.verify_scope = Some(super::VerifyScope::Custom(id.into()));

            phase = "custom-pause";
            let paused = self.pause_scoped(cancelled, false);
            let absent = self.recovery.as_ref().is_some_and(|journal| {
                journal.providers.iter().all(|entry| match &entry.payload {
                    crate::recovery::Payload::Custom(snap) => {
                        snap.stage == crate::custom_engine::Stage::Absent
                    }
                    crate::recovery::Payload::Basalt(snap) => {
                        snap.stage == crate::custom_engine::HoldStage::Absent
                    }
                    _ => true,
                })
            });
            let foreign = self.held_elsewhere();
            steps.push(VerifyStep {
                name: "custom-pause".into(),
                ok: paused.is_ok() && !absent && !foreign,
                detail: match &paused {
                    Err(error) => format!("{error:#}"),
                    Ok(()) if foreign => {
                        "Another controller already holds this server; it was left alone".into()
                    }
                    Ok(()) if absent => {
                        "Engine is not running; start it normally before running a live test".into()
                    }
                    Ok(()) if api_hold => "Server reports paused with nothing loaded".into(),
                    Ok(()) => "Engine stopped and absence verified".into(),
                },
            });

            // If any journal entry was created (including absent or partial pause),
            // reconcile/restore it through the normal guarded restore path.
            if self.pending() {
                phase = "custom-restore";
                let restored = self.restore_checked(cancelled, false).and_then(|()| {
                    if self.pending() {
                        bail!("Game detected or restore incomplete; recovery retained");
                    }
                    Ok(())
                });
                steps.push(VerifyStep {
                    name: "custom-restore".into(),
                    ok: restored.is_ok() && !absent && !foreign,
                    detail: match &restored {
                        Err(error) => format!("{error:#}"),
                        Ok(()) if foreign => "Nothing was released".into(),
                        Ok(()) if absent => {
                            "Nothing was stopped or restarted because the engine was not running"
                                .into()
                        }
                        Ok(()) if api_hold => "Server accepts requests again".into(),
                        Ok(()) if process_only => {
                            "Launcher restarted and matching process verified (readiness probe \
                             not configured)"
                                .into()
                        }
                        Ok(()) => {
                            "Launcher restarted; matching process and readiness probe verified"
                                .into()
                        }
                    },
                });
                paused?;
                restored?;
                if absent {
                    bail!("Engine was not running; start it normally to run a live test");
                }
                if foreign {
                    bail!("Another controller holds this server; release it there first");
                }
            } else {
                paused?;
            }
            Ok(())
        })();
        self.verify_scope = None;
        if let Err(error) = result {
            if steps.is_empty() {
                steps.push(VerifyStep {
                    name: phase.into(),
                    ok: false,
                    detail: format!("{error:#}"),
                });
            }
            self.last_error = format!("{error:#}");
            self.set_activity(Activity::PartialFailure);
        }
        let ok = !steps.is_empty() && steps.iter().all(|s| s.ok);
        if ok {
            self.last_error.clear();
        }
        let summary = if ok {
            if process_only {
                "Local test passed (process-verified only; no readiness probe configured)".into()
            } else {
                "Local test passed".into()
            }
        } else {
            format!(
                "Local test did not pass{}: {}",
                if self.pending() {
                    " — recovery pending"
                } else {
                    ""
                },
                self.last_error
            )
        };
        VerifyReport { steps, ok, summary }
    }
}
