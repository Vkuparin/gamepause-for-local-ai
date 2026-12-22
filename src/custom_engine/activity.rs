//! One read-only look at how busy an API-held server is, for programs that
//! want to use the GPU only while nobody uses the model. Never evidence for a
//! pause or a release.

use serde::Serialize;

use super::basalt_api::{Client, Fault, Status};
use super::config::CustomProfile;

/// How much a server is used, as it reported itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ServerActivity {
    /// `false` when nothing listens on the server's address.
    pub listening: bool,
    pub running: Option<u64>,
    pub queued: Option<u64>,
    /// Seconds since a request last started or finished.
    pub idle_seconds: Option<u64>,
    /// Requests served so far; a different number means new use.
    pub requests: Option<u64>,
}
impl ServerActivity {
    const STOPPED: Self = Self {
        listening: false,
        running: None,
        queued: None,
        idle_seconds: None,
        requests: None,
    };
    fn new(status: &Status, now: u64) -> Self {
        Self {
            listening: true,
            running: status.running,
            queued: status.queued,
            idle_seconds: status.idle_seconds(now),
            requests: status.requests,
        }
    }
}

/// Send one `GET /v1/status`, only while exactly one process listens on the
/// address. `None` when the answer proves nothing.
pub fn read_activity(profile: &CustomProfile) -> Option<ServerActivity> {
    let client = Client::new(profile).ok()?;
    let owners = || crate::process_session::native::listener_owners(client.port()).ok();
    match owners()?.as_slice() {
        [] => Some(ServerActivity::STOPPED),
        [pid] => {
            let status = client.status().ok()?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs();
            // The answer belongs to this process only if it still listens.
            (owners()? == [*pid]).then(|| ServerActivity::new(&status, now))
        }
        _ => None,
    }
}

/// Whether the server on this address answers API requests at all, so that a
/// hold can go through the API. `None` when that could not be found out.
pub fn answers_api(profile: &CustomProfile) -> Option<bool> {
    match Client::new(profile).ok()?.status() {
        // A gateway or a server that is not ready yet, not the hold API.
        Err(Fault::Http(502..=504)) => Some(false),
        Ok(_) | Err(Fault::Refused(_) | Fault::NoRoute | Fault::Http(_) | Fault::Unexpected(_)) => {
            Some(true)
        }
        Err(Fault::NotListening | Fault::Dropped | Fault::Timeout | Fault::Starting) => Some(false),
        Err(Fault::Listener | Fault::Key) => None,
    }
}
