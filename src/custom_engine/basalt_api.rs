//! Bounded client for the hold API of Basalt 0.10 and later. It knows four
//! requests and nothing else: read `/v1/status`, read `/health`, and send
//! `/pause` and `/wake`. Every answer is typed; an answer that is missing,
//! malformed or unexpected is a [`Fault`], never a success. Response text,
//! headers and the API key never leave this module.

use std::io::Read;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use super::config::CustomProfile;
use super::probe::{MAX_PROBE_RESPONSE_BYTES, PROBE_DEADLINE, bearer_header, is_timeout};

/// The first release whose pause cannot lose a race with an admitted request.
pub const MINIMUM_VERSION: Version = Version(0, 10, 0);
/// Unloading ends the engine's worker before the server answers.
const PAUSE_DEADLINE: Duration = Duration::from_secs(30);
/// A single-model server reloads its weights before it answers `/wake`.
pub const MINIMUM_WAKE_DEADLINE: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);
impl std::fmt::Display for Version {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}.{}", self.0, self.1, self.2)
    }
}
impl Version {
    /// `major.minor.patch`, with optional build metadata. A pre-release is
    /// refused: it can predate the behavior its number promises.
    pub fn parse(text: &str) -> Option<Self> {
        let core = text.split('+').next()?;
        let mut parts = core.split('.').map(|part| {
            (!part.is_empty() && part.len() <= 9 && part.bytes().all(|c| c.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

/// Why a request proved nothing. The text is safe for status and logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Nothing listens on the configured port.
    NotListening,
    /// More than one process listens there, or ownership could not be read.
    Listener,
    /// The saved API key could not be used; nothing was sent.
    Key,
    /// 401 or 403.
    Refused(u16),
    /// The route does not exist on this address.
    NoRoute,
    Http(u16),
    /// The connection failed or closed without a complete answer.
    Dropped,
    Timeout,
    /// An answer arrived, but not in the documented shape.
    Unexpected(&'static str),
    /// The server answers but has not registered its models yet.
    Starting,
}
impl std::fmt::Display for Fault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotListening => formatter.write_str("Basalt is unreachable: nothing listens on its address"),
            Self::Listener => formatter.write_str(
                "Basalt's address is not served by exactly one process, so the API key was not sent",
            ),
            Self::Key => formatter
                .write_str("The saved Basalt API key could not be read; enter it again"),
            Self::Refused(status) => {
                write!(formatter, "Basalt refused the API key (HTTP {status})")
            }
            Self::NoRoute => formatter.write_str(
                "This address does not offer Basalt's hold API; use the address that serves both /v1/status and /pause",
            ),
            Self::Http(status) => write!(formatter, "Basalt answered with HTTP {status}"),
            Self::Dropped => formatter
                .write_str("Basalt is unreachable: the connection closed without an answer"),
            Self::Timeout => formatter.write_str("Basalt did not answer in time"),
            Self::Unexpected(what) => {
                write!(formatter, "Basalt's state is unknown: unexpected answer ({what})")
            }
            Self::Starting => formatter.write_str("Basalt is still starting"),
        }
    }
}
impl std::error::Error for Fault {}
type Answer<T> = std::result::Result<T, Fault>;

/// Admission and residency, reported by both `/health` and `/v1/status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Residency {
    pub paused: bool,
    /// Any model, not only the one the route happens to show.
    pub loaded: bool,
    pub loading: bool,
}
impl Residency {
    /// The only evidence that the GPU is free and stays free.
    pub fn held(self) -> bool {
        self.paused && !self.loaded && !self.loading
    }
    fn parse(body: &Value) -> Answer<Self> {
        let flag = |key| match body.get(key) {
            Some(Value::Bool(value)) => Ok(Some(*value)),
            None => Ok(None),
            Some(_) => Err(Fault::Unexpected(key)),
        };
        let mut residency = Self {
            paused: flag("paused")?.unwrap_or(false),
            loaded: flag("loaded")?.ok_or(Fault::Unexpected("loaded"))?,
            loading: flag("loading")?.ok_or(Fault::Unexpected("loading"))?,
        };
        // A server with several models describes one of them at the top level.
        match body.get("loaded_models") {
            None => (),
            Some(Value::Array(models)) => residency.loaded |= !models.is_empty(),
            Some(_) => return Err(Fault::Unexpected("loaded_models")),
        }
        for model in body
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match model.pointer("/status/value").and_then(Value::as_str) {
                Some("loaded") => residency.loaded = true,
                Some("loading") => residency.loading = true,
                _ => (),
            }
        }
        Ok(residency)
    }
}

/// One `/v1/status` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub engine: Option<Version>,
    /// The server names no version because no model has been loaded yet.
    pub version_pending: bool,
    /// Epoch seconds; a new value means a new server process.
    pub started: u64,
    /// Start times of every served model. `started` describes the model the
    /// route currently shows, which changes when the shown model is unloaded.
    model_starts: Vec<u64>,
    pub residency: Residency,
    pub running: Option<u64>,
    pub queued: Option<u64>,
    /// Requests of the shown model so far, including any in progress.
    pub requests: Option<u64>,
    in_flight: Option<u64>,
    /// Epoch seconds when a request last started or finished.
    last_request_at: Option<u64>,
    /// The activity above covers everything this server did lately. With
    /// several models it describes only the one that is shown.
    covers_server: bool,
}
impl Status {
    /// How long the server has done nothing, or `None` when its answer does
    /// not prove it.
    pub fn idle_seconds(&self, now: u64) -> Option<u64> {
        let (running, queued, in_flight) = (self.running?, self.queued?, self.in_flight?);
        if running > 0 || queued > 0 || in_flight > 0 || self.residency.loading {
            return Some(0);
        }
        self.covers_server
            .then(|| now.saturating_sub(self.last_request_at.unwrap_or(self.started)))
    }
    /// Whether this is still the server that reported `started` earlier.
    pub fn same_server(&self, started: u64) -> bool {
        self.started == started || self.model_starts.contains(&started)
    }
    fn parse(body: &Value) -> Answer<Self> {
        if !body.is_object() {
            return Err(Fault::Unexpected("not an object"));
        }
        if body
            .get("service")
            .is_some_and(|service| service != "basalt")
        {
            return Err(Fault::Unexpected("service"));
        }
        let started = match body.get("started") {
            Some(value) => value
                .as_u64()
                .filter(|started| *started > 0)
                .ok_or(Fault::Unexpected("started"))?,
            None if body.get("startup").is_some() => return Err(Fault::Starting),
            None => return Err(Fault::Unexpected("started")),
        };
        let count = |key| {
            body.get("concurrency")
                .and_then(|concurrency| concurrency.get(key))
                .and_then(Value::as_u64)
        };
        let activity = |key| {
            body.get("activity")
                .and_then(|activity| activity.get(key))
                .and_then(Value::as_u64)
        };
        // A present but unreadable time must not pass for "no request yet".
        let last_known = body
            .pointer("/activity/last_request_at")
            .is_some_and(|value| value.is_null() || value.is_u64());
        let models = body.get("models").and_then(Value::as_array);
        // A server that keeps one model loaded shows the one it used last.
        let one_model = models.is_none_or(|models| models.len() <= 1)
            || (body.get("loaded_models").is_none()
                && body.get("loaded").and_then(Value::as_bool) == Some(true));
        Ok(Self {
            engine: body
                .get("engine")
                .and_then(Value::as_str)
                .and_then(Version::parse),
            version_pending: body.get("engine").is_some_and(Value::is_null),
            started,
            model_starts: body
                .get("models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|model| model.get("created").and_then(Value::as_u64))
                .collect(),
            residency: Residency::parse(body)?,
            running: count("running"),
            queued: count("queued"),
            requests: activity("requests"),
            in_flight: activity("in_flight"),
            last_request_at: activity("last_request_at"),
            covers_server: last_known && one_model,
        })
    }
}

/// What `/pause` with unload reported. `Busy` closed admission, but requests
/// that were already admitted may still use the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pause {
    Unloaded,
    Busy,
}
/// What `/wake` reported. Anything but `Awake` left the hold in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Awake,
    Busy,
    /// 503. The reason quotes nothing from the server but two numbers.
    Failed(LoadFailure),
}
/// Why the server could not load its model, as far as its answer says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadFailure {
    /// The free GPU memory is smaller than the server's settings need.
    GpuMemory {
        needs_mib: u64,
        free_mib: u64,
    },
    NoRam,
    NotLoaded,
    Unexplained,
}
impl LoadFailure {
    fn parse(body: &[u8]) -> Self {
        let Ok(body) = serde_json::from_slice::<Value>(body) else {
            return Self::Unexplained;
        };
        match body.get("status").and_then(Value::as_str) {
            Some("no ram") => return Self::NoRam,
            Some("not loaded") => return Self::NotLoaded,
            _ => (),
        }
        body.pointer("/error/message")
            .and_then(Value::as_str)
            .and_then(Self::gpu_memory)
            .unwrap_or(Self::Unexplained)
    }
    /// The engine's own words: `... needs 9720 MiB, 8947 MiB available; ...`.
    fn gpu_memory(message: &str) -> Option<Self> {
        message.match_indices(" needs ").find_map(|(at, word)| {
            let (needs, rest) = message[at + word.len()..].split_once(" MiB, ")?;
            let (free, _) = rest.split_once(" MiB available")?;
            let number = |text: &str| {
                (text.len() <= 9 && text.bytes().all(|c| c.is_ascii_digit()))
                    .then(|| text.parse::<u64>().ok())
                    .flatten()
            };
            let (needs_mib, free_mib) = (number(needs)?, number(free)?);
            (needs_mib > free_mib).then_some(Self::GpuMemory {
                needs_mib,
                free_mib,
            })
        })
    }
}
impl std::fmt::Display for LoadFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GpuMemory {
                needs_mib,
                free_mib,
            } => write!(
                formatter,
                "it is {} MiB short of GPU memory (needs {needs_mib}, has {free_mib}). \
                 Close other programs that use the GPU, or lower the server's maximum context",
                needs_mib.saturating_sub(*free_mib)
            ),
            Self::NoRam => formatter.write_str("there is not enough free memory (RAM)"),
            Self::NotLoaded => formatter.write_str("the server did not say why"),
            Self::Unexplained => formatter.write_str("the server reported an error"),
        }
    }
}

/// A client for one profile's saved address and key.
#[derive(Clone)]
pub struct Client {
    endpoint: String,
    port: u16,
    profile: CustomProfile,
    wake_deadline: Duration,
}
impl Client {
    pub fn new(profile: &CustomProfile) -> anyhow::Result<Self> {
        use anyhow::Context;
        let address = profile.endpoint.as_ref().context("Basalt has no address")?;
        let endpoint = crate::config::normalized_endpoint(&address.address)
            .context("Basalt's address is not local")?;
        let port = endpoint
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse().ok())
            .context("Basalt's address has no valid port")?;
        Ok(Self {
            endpoint,
            port,
            profile: profile.clone(),
            wake_deadline: MINIMUM_WAKE_DEADLINE
                .max(Duration::from_secs(u64::from(profile.startup_timeout_secs))),
        })
    }
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    #[cfg(test)]
    pub fn wake_deadline(&self) -> Duration {
        self.wake_deadline
    }
    pub fn status(&self) -> Answer<Status> {
        Status::parse(&self.read("/v1/status")?)
    }
    /// The version that holds, or what a server that cannot name its version
    /// yet proves in its own API description. `None` means neither.
    ///
    /// Basalt takes the version from the engine, which does not exist before
    /// the first model is loaded. Version 0.9 describes the same `/pause`, so
    /// a request field that came with 0.10.0 has to be there too.
    pub fn version(&self, status: &Status) -> Answer<Option<Version>> {
        if status.engine.is_some() || !status.version_pending || status.residency.loaded {
            return Ok(status.engine);
        }
        let api = match self.read("/openapi.json") {
            Ok(api) => api,
            Err(Fault::NoRoute | Fault::Unexpected(_)) => return Ok(None),
            Err(fault) => return Err(fault),
        };
        let pauses = api.pointer("/paths/~1pause/post").is_some()
            && api
                .pointer("/components/schemas/PauseRequest/properties/unload")
                .is_some();
        let recent = api
            .pointer("/components/schemas")
            .and_then(Value::as_object)
            .is_some_and(|schemas| {
                schemas.values().any(|schema| {
                    schema
                        .pointer("/properties/reasoning_budget_tokens")
                        .is_some()
                })
            });
        Ok((pauses && recent).then_some(MINIMUM_VERSION))
    }
    pub fn health(&self) -> Answer<Residency> {
        Residency::parse(&self.read("/health")?)
    }
    pub fn pause(&self) -> Answer<Pause> {
        let (status, body) = self.send("/pause", Some(r#"{"unload":true}"#), PAUSE_DEADLINE)?;
        let body = success(status, &body)?;
        if body.get("status").and_then(Value::as_str) != Some("paused") {
            return Err(Fault::Unexpected("status"));
        }
        match body.get("unload").and_then(Value::as_str) {
            Some("unloaded" | "not loaded") => Ok(Pause::Unloaded),
            Some("busy") => Ok(Pause::Busy),
            _ => Err(Fault::Unexpected("unload")),
        }
    }
    pub fn wake(&self) -> Answer<Wake> {
        let (status, body) = self.send("/wake", Some("{}"), self.wake_deadline)?;
        match status {
            409 => Ok(Wake::Busy),
            503 => Ok(Wake::Failed(LoadFailure::parse(&body))),
            _ => match success(status, &body)?
                .get("status")
                .and_then(Value::as_str)
            {
                Some("awake") => Ok(Wake::Awake),
                _ => Err(Fault::Unexpected("status")),
            },
        }
    }
    fn read(&self, path: &'static str) -> Answer<Value> {
        let (status, body) = self.send(path, None, PROBE_DEADLINE)?;
        success(status, &body)
    }
    /// One request on a short-lived worker, so the caller's deadline covers
    /// connect, headers and body together. No proxy, redirect or retry.
    fn send(
        &self,
        path: &'static str,
        body: Option<&'static str>,
        deadline: Duration,
    ) -> Answer<(u16, Vec<u8>)> {
        let key = bearer_header(&self.profile)
            .ok()
            .flatten()
            .ok_or(Fault::Key)?;
        let url = format!("http://{}{path}", self.endpoint);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(exchange(&url, &key, body, deadline));
        });
        receiver.recv_timeout(deadline).unwrap_or_else(|error| {
            Err(match error {
                mpsc::RecvTimeoutError::Timeout => Fault::Timeout,
                mpsc::RecvTimeoutError::Disconnected => Fault::Dropped,
            })
        })
    }
}

fn success(status: u16, body: &[u8]) -> Answer<Value> {
    match status {
        200 => serde_json::from_slice(body).map_err(|_| Fault::Unexpected("not JSON")),
        401 | 403 => Err(Fault::Refused(status)),
        404 | 405 => Err(Fault::NoRoute),
        _ => Err(Fault::Http(status)),
    }
}

fn exchange(
    url: &str,
    key: &str,
    body: Option<&str>,
    deadline: Duration,
) -> Answer<(u16, Vec<u8>)> {
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout(deadline)
        .timeout_read(deadline)
        .build();
    let authorization = format!("Bearer {key}");
    let sent = match body {
        Some(body) => agent
            .post(url)
            .set("Authorization", &authorization)
            .set("Content-Type", "application/json")
            .send_string(body),
        None => agent.get(url).set("Authorization", &authorization).call(),
    };
    let response = match sent {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(transport)) => {
            return Err(if is_timeout(&transport) {
                Fault::Timeout
            } else {
                Fault::Dropped
            });
        }
    };
    let status = response.status();
    let mut bytes = Vec::new();
    let read = response
        .into_reader()
        .take((MAX_PROBE_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut bytes);
    // Only a 200 and the reason in a 503 are read for content.
    if status == 200 {
        read.map_err(|_| Fault::Dropped)?;
        if bytes.len() > MAX_PROBE_RESPONSE_BYTES {
            return Err(Fault::Unexpected("too large"));
        }
    }
    Ok((status, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn idle(change: impl FnOnce(&mut Value)) -> Option<u64> {
        let mut body = json!({
            "engine": "0.10.0", "started": 1_000, "loaded": true, "loading": false,
            "concurrency": {"running": 0, "queued": 0},
            "activity": {"requests": 3, "in_flight": 0, "last_request_at": 1_500},
            "models": [{"id": "one"}],
        });
        change(&mut body);
        Status::parse(&body).unwrap().idle_seconds(2_000)
    }

    #[test]
    fn idle_time_is_reported_only_when_the_answer_proves_it() {
        assert_eq!(idle(|_| ()), Some(500));
        // No request since the server started.
        assert_eq!(
            idle(|body| body["activity"]["last_request_at"] = Value::Null),
            Some(1_000)
        );
        for (part, key) in [
            ("concurrency", "running"),
            ("concurrency", "queued"),
            ("activity", "in_flight"),
        ] {
            assert_eq!(idle(|body| body[part][key] = json!(1)), Some(0), "{key}");
            assert_eq!(idle(|body| body[part][key] = Value::Null), None, "{key}");
        }
        assert_eq!(idle(|body| body["loading"] = json!(true)), Some(0));
        assert_eq!(idle(|body| body["activity"] = json!({})), None);
        assert_eq!(
            idle(|body| body["activity"]["last_request_at"] = json!("soon")),
            None
        );
        // One of several models is shown; it stands for the server only while
        // it is the one that is loaded.
        let two = json!([{"id": "one"}, {"id": "two"}]);
        assert_eq!(idle(|body| body["models"] = two.clone()), Some(500));
        assert_eq!(
            idle(|body| {
                body["models"] = two.clone();
                body["loaded"] = json!(false);
            }),
            None
        );
        assert_eq!(
            idle(|body| {
                body["models"] = two.clone();
                body["loaded_models"] = json!(["one", "two"]);
            }),
            None
        );
    }
}
