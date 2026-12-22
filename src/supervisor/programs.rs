//! The two start conditions, and closing the programs the user listed when
//! available memory is the only one that is not met.
use super::{CONDITION_INTERVAL, Member, Notice, Server, Supervisor, Turn};
use crate::custom_engine::{CustomProfile, ProgramToClose};
use std::time::{Duration, Instant};

/// Time a closed program gets before memory is measured again.
const SETTLE: Duration = Duration::from_secs(5);
/// Time it gets to exit by itself before it may be ended.
const PATIENCE: Duration = Duration::from_secs(10);

/// One pass through the list. It never blocks: every tick moves it on.
pub(super) struct Closing {
    current: Option<Current>,
    /// Entries of which every instance exited.
    closed: Vec<String>,
    /// Available memory before the first program was asked, and lately.
    before: u64,
    latest: u64,
}
struct Current {
    program: ProgramToClose,
    instances: Vec<Member>,
    asked: Instant,
    forced: Option<Instant>,
}

impl Supervisor {
    /// The condition that is not met, in words, or `None` when the server may
    /// start. An unreadable value is not met.
    pub(super) fn unmet(
        &mut self,
        id: &str,
        profile: &CustomProfile,
        server: &mut Server,
        turn: &mut Turn<'_>,
        now: Instant,
    ) -> Option<String> {
        if server.closing.is_none()
            && let Some((at, reason)) = &server.checked
            && now.duration_since(*at) < CONDITION_INTERVAL
        {
            return Some(reason.clone());
        }
        let reason = self.check(id, profile, server, turn, now);
        server.checked = reason.clone().map(|reason| (now, reason));
        reason
    }

    fn check(
        &mut self,
        id: &str,
        profile: &CustomProfile,
        server: &mut Server,
        turn: &mut Turn<'_>,
        now: Instant,
    ) -> Option<String> {
        let settings = &profile.managed_start;
        if let Some(limit) = settings.max_gpu_used_mib {
            let reason = match self.host.gpu_used_mib() {
                Ok(used) if used <= u64::from(limit) => None,
                Ok(used) => Some(format!(
                    "{used} MiB of GPU memory is in use, at most {limit} MiB is allowed"
                )),
                Err(_) => Some(format!(
                    "GPU memory use could not be read, at most {limit} MiB is allowed"
                )),
            };
            if reason.is_some() {
                self.finish_closing(profile, server);
                return reason;
            }
        }
        let limit = settings.min_available_ram_mib?;
        let Ok(available) = self.host.available_ram_mib() else {
            self.finish_closing(profile, server);
            return Some(format!(
                "available memory could not be read, {limit} MiB is needed"
            ));
        };
        if let Some(closing) = &mut server.closing {
            closing.latest = available;
        }
        if available >= u64::from(limit) {
            return None;
        }
        let short = format!("{available} MiB of memory is available, {limit} MiB is needed");
        if settings.close_programs
            && let Some(name) = self.close_next(id, profile, server, turn, available, now)
        {
            return Some(format!("{short}; closing {name}"));
        }
        self.finish_closing(profile, server);
        Some(short)
    }

    /// Move the list on by one step. Returns the program being closed, or
    /// `None` when there is nothing more to try now.
    fn close_next(
        &mut self,
        id: &str,
        profile: &CustomProfile,
        server: &mut Server,
        turn: &mut Turn<'_>,
        available: u64,
        now: Instant,
    ) -> Option<String> {
        if let Some(closing) = &mut server.closing
            && let Some(current) = &mut closing.current
        {
            let name = current.program.name().to_owned();
            let waited = now.duration_since(current.forced.unwrap_or(current.asked));
            if waited < SETTLE {
                return Some(name);
            }
            let alive: Vec<_> = current
                .instances
                .iter()
                .filter(|member| self.host.alive(member))
                .cloned()
                .collect();
            if !alive.is_empty() && current.program.force && current.forced.is_none() {
                if waited < PATIENCE {
                    return Some(name);
                }
                if !(turn.still_clear)() {
                    return None;
                }
                for member in &alive {
                    if let Err(error) = self.host.force_end(member) {
                        self.log.push(format!("{name} was not ended: {error}"));
                    }
                }
                self.log
                    .push(format!("{name} did not exit in 10 s and was told to end"));
                current.forced = Some(now);
                return Some(name);
            }
            if alive.is_empty() {
                self.log.push(format!("{name} was closed to free memory"));
                closing.closed.push(name);
            } else {
                self.log
                    .push(format!("{name} was asked to close but still runs"));
            }
            closing.current = None;
        }
        for program in &profile.managed_start.programs {
            if self.records.tried(id, program) {
                continue;
            }
            // Something may have started since the last scan, and closing a
            // program cannot be undone.
            if !(turn.still_clear)() {
                return None;
            }
            let name = program.name().to_owned();
            // Recorded first, so a crash cannot make this repeat.
            if self.records.mark_tried(id, program).is_err() {
                return None;
            }
            let instances = match self.closable(program, turn) {
                Ok(instances) => instances,
                Err(error) => {
                    self.log.push(format!("{name} was not closed: {error}"));
                    continue;
                }
            };
            if instances.is_empty() {
                continue;
            }
            for member in &instances {
                if let Err(error) = self.host.ask_to_close(member) {
                    self.log
                        .push(format!("{name} could not be asked to close: {error}"));
                }
            }
            let closing = server.closing.get_or_insert_with(|| Closing {
                current: None,
                closed: Vec::new(),
                before: available,
                latest: available,
            });
            closing.current = Some(Current {
                program: program.clone(),
                instances,
                asked: now,
                forced: None,
            });
            return Some(name);
        }
        None
    }

    /// Running instances of the entry, without games, AI engines and
    /// anything that serves or belongs to a configured server.
    fn closable(
        &mut self,
        program: &ProgramToClose,
        turn: &Turn<'_>,
    ) -> anyhow::Result<Vec<Member>> {
        let mut serving = Vec::new();
        for (_, port) in turn.config.api_hold_ports() {
            serving.extend(self.host.listeners(port)?);
        }
        let mut found = self.host.instances(program)?;
        found.retain(|member| {
            !serving.contains(&member.pid)
                && !self.records.runs(&member.path)
                && turn.config.close_conflict(&member.path, false).is_none()
                && !(turn.is_game)(&member.path)
        });
        Ok(found)
    }

    /// End the pass and say what it did.
    pub(super) fn finish_closing(&mut self, profile: &CustomProfile, server: &mut Server) {
        let Some(mut closing) = server.closing.take() else {
            return;
        };
        if let Some(current) = closing.current.take()
            && !current
                .instances
                .iter()
                .any(|member| self.host.alive(member))
        {
            closing.closed.push(current.program.name().to_owned());
        }
        if closing.closed.is_empty() {
            return;
        }
        let text = format!(
            "Closed {} for {}. About {} MiB of memory became available.",
            closing.closed.join(", "),
            profile.name,
            closing.latest.saturating_sub(closing.before)
        );
        self.log.push(text.clone());
        self.notices.push(Notice {
            failure: false,
            text,
        });
    }
}
