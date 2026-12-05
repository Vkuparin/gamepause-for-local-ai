//! Windows implementation of the custom-engine OS seam, plus the native
//! stop-command starter. This is the only place the custom engine touches
//! Win32 process control directly; everything above it stays pure and
//! injectable. The generic replay and sealing in `process_session` are
//! untouched: legacy stop behaviour stays exactly as it was.

use anyhow::{Context, Result};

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
        Ok(classify(path, configured_identity, &candidates))
    }

    fn launch_details(&mut self, found: &Found) -> Result<Launch> {
        native::launch_details(found)
    }

    fn children(&mut self, pid: u32) -> Result<Vec<Found>> {
        native::children(pid)
    }

    fn alive(&mut self, found: &Found) -> Result<bool> {
        native::alive(found)
    }

    fn terminate(&mut self, found: &Found, expected: Option<&Launch>) -> Result<()> {
        native::terminate_exact(found, expected)
    }

    fn start_stop_command(&mut self, path: &str, working_dir: Option<&str>) -> Result<Helper> {
        // The command runs through cmd.exe without a window and stays
        // alive as a receipt; dispatch only, never a confirmation.
        let (pid, birth, handle) = native::start_helper(path, working_dir)?;
        Ok(Helper::new(pid, birth, handle))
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
