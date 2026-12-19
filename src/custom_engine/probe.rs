//! Bounded, read-only HTTP observations of custom inference engines.
//!
//! One synchronous helper per configured endpoint: a single GET per round
//! with an operation-wide deadline, a 256 KiB response cap, proxies and
//! redirects disabled, and the tracked process's listener re-checked around
//! every request. Observation only — nothing here stops, unloads, loads or
//! tests an engine, and no failure is ever idle or unmonitored permission.
//! Typed category, status and timing are kept for diagnostics; response
//! bodies, headers and tokens never leave this module.

use std::error::Error as _;
use std::io::Read;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use serde_json::Value;

use super::config::{BusyProbe, CustomProfile, ProbeValue, ReadyProbe, validate_probe_path};
use super::target::EngineOs;
use crate::process_session::Found;

/// Response cap: 256 KiB. The reader asks for cap+1 bytes, so an oversized
/// body is detected without reading all of it.
pub const MAX_PROBE_RESPONSE_BYTES: usize = 256 * 1024;

/// Default operation-wide deadline: connect, headers and body together.
pub const PROBE_DEADLINE: Duration = Duration::from_millis(2500);

/// No round may ever exceed this, however it is configured.
pub const MAX_PROBE_DEADLINE: Duration = Duration::from_secs(5);

/// Busy evidence for one round. Only [`BusyObservation::Idle`] may
/// authorize a pause; every other value removes that permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusyObservation {
    /// Every configured count was present, valid and zero.
    Idle,
    /// At least one configured count was positive.
    Busy,
    /// No usable evidence: the configured probe errored, answered
    /// malformed or unprovable data, or the listener was not the tracked
    /// process. Never idle, and never a permission in disguise.
    Unknown(ProbeCategory),
    /// The profile has no busy probe. This is not a permission: the saved
    /// explicit `allow_unmonitored_interrupt` decides whether pausing may
    /// proceed without one, and a configured probe's error never becomes
    /// this.
    Unmonitored,
}

/// Readiness evidence for one round. [`ReadyObservation::Ready`] means the
/// configured probe passed; it is not proof the model is resident or the
/// process healthy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyObservation {
    /// The configured probe passed (HTTP 200, or exact typed equality).
    Ready,
    /// The server answered with HTTP 503 Service Unavailable (loading) or a
    /// correct-typed JSON mismatch: it is up and says it cannot serve yet.
    NotReady,
    /// No usable evidence: a failure that says nothing about engine state.
    Unknown(ProbeCategory),
    /// The profile has no readiness probe; process observation is the only
    /// evidence available.
    ProcessOnly,
}

/// Why a round produced no usable evidence. Typed and diagnostic only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeCategory {
    /// The configured path failed its structural rules.
    InvalidPath,
    /// The endpoint listener was not exactly the tracked process, or the
    /// listener query failed.
    ListenerMismatch,
    /// The configured bearer could not be unsealed or was not safe to send.
    Bearer,
    /// The connection or transport failed without a documented meaning
    /// (refused, reset, and the like).
    Transport,
    /// The operation-wide deadline elapsed.
    Timeout,
    /// The server answered with a non-200 status.
    HttpStatus,
    /// The server answered with a redirect; it was not followed.
    Redirect,
    /// The 200 body exceeded the response cap.
    ResponseTooLarge,
    /// The 200 body was not valid JSON for the configured probe.
    MalformedPayload,
    /// A configured field was absent from the body.
    MissingField,
    /// A configured field was present but not a valid count/value.
    InvalidField,
}

/// Which configured probe a round ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeKind {
    Busy,
    Ready,
}

/// One observation, safe for diagnostics: typed category, status and
/// timing only. Never headers, bodies, tokens or probe paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeObservation {
    pub engine: String,
    /// Normalized `127.0.0.1:port`; no scheme, path or credentials.
    pub endpoint: String,
    pub kind: ProbeKind,
    /// None only for a successful round or an absent probe.
    pub category: Option<ProbeCategory>,
    /// The HTTP status, when the server answered with one.
    pub http_status: Option<u16>,
    /// Unix seconds when the round completed.
    pub observed_at: u64,
}

/// One busy round: the observation plus its diagnostic record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusyCheck {
    pub observation: BusyObservation,
    pub diagnostic: ProbeObservation,
}

/// One readiness round: the observation plus its diagnostic record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyCheck {
    pub observation: ReadyObservation,
    pub diagnostic: ProbeObservation,
}

/// Why a round produced no evidence: the diagnostic category plus the
/// HTTP status when the server answered with one.
struct ProbeFailure {
    category: ProbeCategory,
    http_status: Option<u16>,
}

/// The outcome of one round, before probe-kind evaluation.
enum Round {
    /// A 200 response; the capped body was read.
    Body(Vec<u8>),
    /// The round produced no usable evidence.
    Failed(ProbeFailure),
}

/// One bounded GET result: the HTTP status plus the body bytes that were
/// read (empty unless the status was 200).
struct Bounded {
    status: u16,
    body: Vec<u8>,
}

/// A bounded observation helper for one profile's configured endpoint.
/// Every round is a single GET with an operation-wide deadline; nothing
/// here retries, polls or mutates the engine.
#[derive(Debug)]
pub struct Probe {
    /// Normalized `127.0.0.1:port`.
    endpoint: String,
    port: u16,
    deadline: Duration,
}

impl Probe {
    /// Build from a saved profile. The endpoint must already normalize to
    /// a localhost `host:port`; a remote, malformed or credentialed
    /// endpoint is refused here, so no round can ever reach a listener
    /// that is not the configured local one.
    pub fn new(profile: &CustomProfile) -> Result<Self> {
        let endpoint = profile
            .endpoint
            .as_ref()
            .context("Profile has no endpoint")?;
        let endpoint = crate::config::normalized_endpoint(&endpoint.address)
            .context("Custom engine endpoint is not a local address")?;
        let port = endpoint
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse::<u16>().ok())
            .context("Custom engine endpoint has no valid port")?;
        Ok(Self {
            endpoint,
            port,
            deadline: PROBE_DEADLINE,
        })
    }

    /// Override the operation-wide deadline for rounds. Larger values are
    /// clamped: no round may exceed [`MAX_PROBE_DEADLINE`].
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline.min(MAX_PROBE_DEADLINE);
        self
    }

    /// The operation-wide deadline in effect for rounds.
    pub fn deadline(&self) -> Duration {
        self.deadline
    }

    /// One busy round for the profile's configured `json_all_zero` probe.
    /// Only [`BusyObservation::Idle`] may authorize a pause. A profile
    /// without a busy probe reports [`BusyObservation::Unmonitored`]; a
    /// configured probe's error never becomes that, and no failure is
    /// ever idle.
    pub fn busy(
        &self,
        profile: &CustomProfile,
        os: &mut dyn EngineOs,
        expected_pid: u32,
    ) -> BusyCheck {
        self.busy_target(profile, os, expected_pid, None)
    }

    /// Busy round that accepts a listener owned by `root` OR any verified
    /// descendant in `root`'s process tree (e.g. Basalt's Python HTTP server
    /// child). Refuses listeners outside the tree (proxies / supervisors).
    pub fn busy_in_tree(
        &self,
        profile: &CustomProfile,
        os: &mut dyn EngineOs,
        root: &Found,
    ) -> BusyCheck {
        self.busy_target(profile, os, root.pid, Some(root))
    }

    fn busy_target(
        &self,
        profile: &CustomProfile,
        os: &mut dyn EngineOs,
        expected_pid: u32,
        tree_root: Option<&Found>,
    ) -> BusyCheck {
        let Some(BusyProbe::JsonAllZero { path, fields }) = profile.busy.as_ref() else {
            return BusyCheck {
                observation: BusyObservation::Unmonitored,
                diagnostic: self.diagnostic(profile, ProbeKind::Busy, None, None),
            };
        };
        match self.round(profile, path, os, expected_pid, tree_root) {
            Round::Body(body) => {
                let value = match serde_json::from_slice::<Value>(&body) {
                    Ok(value) => value,
                    Err(_) => {
                        let category = ProbeCategory::MalformedPayload;
                        return BusyCheck {
                            observation: BusyObservation::Unknown(category),
                            diagnostic: self.diagnostic(
                                profile,
                                ProbeKind::Busy,
                                Some(category),
                                Some(200),
                            ),
                        };
                    }
                };
                let observation = evaluate_all_zero(&value, fields);
                let category = match observation {
                    BusyObservation::Unknown(category) => Some(category),
                    _ => None,
                };
                BusyCheck {
                    observation,
                    diagnostic: self.diagnostic(profile, ProbeKind::Busy, category, Some(200)),
                }
            }
            Round::Failed(failure) => {
                let category = failure.category;
                BusyCheck {
                    // No busy failure is ever idle: an unavailable,
                    // mismatched or malformed answer removes the evidence a
                    // pause would need, it never provides it.
                    observation: BusyObservation::Unknown(category),
                    diagnostic: self.diagnostic(
                        profile,
                        ProbeKind::Busy,
                        Some(category),
                        failure.http_status,
                    ),
                }
            }
        }
    }

    /// One readiness round for the profile's configured probe. `Ready`
    /// means the configured probe passed; it is not proof of model
    /// residency or process liveness. A profile without a readiness probe
    /// reports [`ReadyObservation::ProcessOnly`].
    pub fn ready(
        &self,
        profile: &CustomProfile,
        os: &mut dyn EngineOs,
        expected_pid: u32,
    ) -> ReadyCheck {
        self.ready_target(profile, os, expected_pid, None)
    }

    /// Readiness round that accepts a listener owned by `root` OR any verified
    /// descendant in `root`'s process tree (e.g. Basalt's Python HTTP server).
    pub fn ready_in_tree(
        &self,
        profile: &CustomProfile,
        os: &mut dyn EngineOs,
        root: &Found,
    ) -> ReadyCheck {
        self.ready_target(profile, os, root.pid, Some(root))
    }

    fn ready_target(
        &self,
        profile: &CustomProfile,
        os: &mut dyn EngineOs,
        expected_pid: u32,
        tree_root: Option<&Found>,
    ) -> ReadyCheck {
        let Some(ready) = profile.ready.as_ref() else {
            return ReadyCheck {
                observation: ReadyObservation::ProcessOnly,
                diagnostic: self.diagnostic(profile, ProbeKind::Ready, None, None),
            };
        };
        let (path, expectation) = match ready {
            ReadyProbe::HttpStatus { path } => (path.as_str(), None),
            ReadyProbe::JsonEquals {
                path,
                field,
                expected,
            } => (path.as_str(), Some((field.as_slice(), expected))),
        };
        match self.round(profile, path, os, expected_pid, tree_root) {
            Round::Body(body) => {
                let observation = match expectation {
                    // The only documented success is HTTP 200.
                    None => ReadyObservation::Ready,
                    Some((field, expected)) => match serde_json::from_slice::<Value>(&body) {
                        Ok(value) => evaluate_equals(&value, field, expected),
                        Err(_) => ReadyObservation::Unknown(ProbeCategory::MalformedPayload),
                    },
                };
                let category = match observation {
                    ReadyObservation::Unknown(category) => Some(category),
                    _ => None,
                };
                ReadyCheck {
                    observation,
                    diagnostic: self.diagnostic(profile, ProbeKind::Ready, category, Some(200)),
                }
            }
            Round::Failed(failure) => {
                // HTTP 503 Service Unavailable is the standard documented
                // "loading / not ready yet" response. Other 5xx errors
                // (500/502/504) and 4xx/transport failures say nothing reliable
                // about engine readiness and remain Unknown — never Ready.
                let not_ready = failure.category == ProbeCategory::HttpStatus
                    && failure.http_status == Some(503);
                let observation = if not_ready {
                    ReadyObservation::NotReady
                } else {
                    ReadyObservation::Unknown(failure.category)
                };
                let category = match observation {
                    ReadyObservation::Unknown(category) => Some(category),
                    _ => None,
                };
                ReadyCheck {
                    observation,
                    diagnostic: self.diagnostic(
                        profile,
                        ProbeKind::Ready,
                        category,
                        failure.http_status,
                    ),
                }
            }
        }
    }

    /// One full round against the configured path: structural path rules
    /// first, then listener identity, then exactly one bounded GET with
    /// the tracked process's listener re-checked around it. No retries and
    /// no duplicate requests in one unit.
    fn round(
        &self,
        profile: &CustomProfile,
        path: &str,
        os: &mut dyn EngineOs,
        expected_pid: u32,
        tree_root: Option<&Found>,
    ) -> Round {
        if validate_probe_path(path).is_err() {
            return Round::Failed(ProbeFailure {
                category: ProbeCategory::InvalidPath,
                http_status: None,
            });
        }
        // The endpoint's listener must belong to the tracked process (or a
        // verified descendant when `tree_root` is provided) and nothing else.
        if !listener_is_tracked(os, self.port, expected_pid, tree_root) {
            return Round::Failed(ProbeFailure {
                category: ProbeCategory::ListenerMismatch,
                http_status: None,
            });
        }
        let bearer = match bearer_header(profile) {
            Ok(bearer) => bearer,
            Err(category) => {
                return Round::Failed(ProbeFailure {
                    category,
                    http_status: None,
                });
            }
        };
        let url = format!("http://{}{path}", self.endpoint);
        let bounded = get_bounded(&url, bearer.as_deref(), self.deadline);
        if !listener_is_tracked(os, self.port, expected_pid, tree_root) {
            return Round::Failed(ProbeFailure {
                category: ProbeCategory::ListenerMismatch,
                http_status: None,
            });
        }
        match bounded {
            Ok(bounded) if bounded.status == 200 => Round::Body(bounded.body),
            Ok(bounded) => Round::Failed(ProbeFailure {
                category: if (300..=399).contains(&bounded.status) {
                    ProbeCategory::Redirect
                } else {
                    ProbeCategory::HttpStatus
                },
                http_status: Some(bounded.status),
            }),
            Err(failure) => Round::Failed(failure),
        }
    }

    fn diagnostic(
        &self,
        profile: &CustomProfile,
        kind: ProbeKind,
        category: Option<ProbeCategory>,
        http_status: Option<u16>,
    ) -> ProbeObservation {
        ProbeObservation {
            engine: profile.name.clone(),
            endpoint: self.endpoint.clone(),
            kind,
            category,
            http_status,
            observed_at: observed_at(),
        }
    }
}

/// Unseal the configured bearer, when there is one. The token is used only
/// as the Authorization header value and never appears in diagnostics.
/// Empty tokens and tokens with control characters (CR/LF/NUL and the
/// rest) are refused: a header value cannot carry them safely.
pub(super) fn bearer_header(
    profile: &CustomProfile,
) -> std::result::Result<Option<String>, ProbeCategory> {
    let Some(sealed) = profile
        .endpoint
        .as_ref()
        .and_then(|endpoint| endpoint.sealed_bearer.as_deref())
    else {
        return Ok(None);
    };
    let token: String =
        crate::process_session::open_value(sealed).map_err(|_| ProbeCategory::Bearer)?;
    if token.is_empty() || token.chars().any(|c| c.is_control()) {
        return Err(ProbeCategory::Bearer);
    }
    Ok(Some(token))
}

/// Send one GET on a short-lived worker so the caller can enforce the
/// operation-wide deadline absolutely: connect, headers and body together
/// must finish within `deadline`. A slow-dripping server cannot extend the
/// round, because the caller stops waiting at `deadline` even while the
/// worker is still reading. The worker's own socket and request timeouts
/// are the same `deadline`, so an abandoned worker exits on its own.
///
/// Proxies are explicitly disabled and redirects are not followed; only a
/// 200's body is read, and never past cap+1 bytes.
fn get_bounded(
    url: &str,
    bearer: Option<&str>,
    deadline: Duration,
) -> std::result::Result<Bounded, ProbeFailure> {
    let url = url.to_string();
    let bearer = bearer.map(str::to_string);
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> std::result::Result<Bounded, ProbeFailure> {
            let agent = ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .redirects(0)
                .timeout(deadline)
                .timeout_read(deadline)
                .build();
            let mut request = agent.get(&url);
            if let Some(token) = bearer {
                request = request.set("Authorization", &format!("Bearer {token}"));
            }
            let response = match request.call() {
                Ok(response) => response,
                Err(error) => {
                    return Err(match error {
                        // ureq reports every status >= 400 as an error;
                        // the body is never read for them.
                        ureq::Error::Status(status, _) => ProbeFailure {
                            category: ProbeCategory::HttpStatus,
                            http_status: Some(status),
                        },
                        ureq::Error::Transport(transport) if is_timeout(&transport) => {
                            ProbeFailure {
                                category: ProbeCategory::Timeout,
                                http_status: None,
                            }
                        }
                        ureq::Error::Transport(_) => ProbeFailure {
                            category: ProbeCategory::Transport,
                            http_status: None,
                        },
                    });
                }
            };
            let status = response.status();
            // Only a 200 carries evidence worth reading; other statuses
            // are classified without touching the body.
            let mut body = Vec::new();
            if status == 200 {
                response
                    .into_reader()
                    .take((MAX_PROBE_RESPONSE_BYTES + 1) as u64)
                    .read_to_end(&mut body)
                    .map_err(|_| ProbeFailure {
                        category: ProbeCategory::Transport,
                        http_status: Some(status),
                    })?;
                if body.len() > MAX_PROBE_RESPONSE_BYTES {
                    return Err(ProbeFailure {
                        category: ProbeCategory::ResponseTooLarge,
                        http_status: Some(status),
                    });
                }
            }
            Ok(Bounded { status, body })
        })();
        // Once the round timed out the receiver is gone; the worker only
        // needs to exit, and its own timeouts bound that.
        let _ = sender.send(result);
    });
    match receiver.recv_timeout(deadline) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(ProbeFailure {
            category: ProbeCategory::Timeout,
            http_status: None,
        }),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(ProbeFailure {
            category: ProbeCategory::Transport,
            http_status: None,
        }),
    }
}

/// ureq reports timeouts as `ErrorKind::Io` with an `io::Error` of kind
/// `TimedOut` somewhere in the source chain; walk the chain because the
/// io error may sit behind wrappers. Connection refusals and resets stay
/// `Transport`: they say the listener did not answer, not that time ran
/// out.
pub(super) fn is_timeout(transport: &ureq::Transport) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = transport.source();
    for _ in 0..5 {
        let Some(source) = current else {
            return false;
        };
        if let Some(io_error) = source.downcast_ref::<std::io::Error>()
            && io_error.kind() == std::io::ErrorKind::TimedOut
        {
            return true;
        }
        current = source.source();
    }
    false
}

/// The endpoint's listener must be the tracked process (or, when `tree_root`
/// is supplied, a verified descendant in that process tree) and nothing else.
fn listener_is_tracked(
    os: &mut dyn EngineOs,
    port: u16,
    expected_pid: u32,
    tree_root: Option<&Found>,
) -> bool {
    let Ok(owners) = os.listener_owners(port) else {
        return false;
    };
    if owners.len() != 1 {
        return false;
    }
    if owners[0] == expected_pid {
        return true;
    }
    tree_root.is_some_and(|root| {
        os.descendants(root)
            .is_ok_and(|desc| desc.iter().any(|child| child.pid == owners[0]))
    })
}

/// Walk explicit object key vectors. No JSONPath, regex or expressions:
/// every key is a literal object key, arrays are never indexed, and a
/// non-object on the way is a missing field.
fn navigate<'a>(body: &'a Value, field: &[String]) -> Option<&'a Value> {
    let mut current = body;
    for key in field {
        let Value::Object(map) = current else {
            return None;
        };
        current = map.get(key.as_str())?;
    }
    Some(current)
}

/// JSON numbers only: booleans, strings, nulls and arrays are not counts.
fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
}

/// Busy evidence: every configured count must be present, finite,
/// nonnegative and zero. Any positive count is busy; a missing or invalid
/// field without a proven positive is unknown, never idle. Partial zero
/// data is not idle.
fn evaluate_all_zero(body: &Value, fields: &[Vec<String>]) -> BusyObservation {
    let mut positive = false;
    let mut missing = false;
    let mut invalid = false;
    for field in fields {
        let Some(value) = navigate(body, field) else {
            missing = true;
            continue;
        };
        match number_of(value) {
            Some(count) if count.is_finite() && count >= 0.0 => {
                if count > 0.0 {
                    positive = true;
                }
            }
            _ => invalid = true,
        }
    }
    if positive {
        BusyObservation::Busy
    } else if missing {
        BusyObservation::Unknown(ProbeCategory::MissingField)
    } else if invalid {
        BusyObservation::Unknown(ProbeCategory::InvalidField)
    } else {
        BusyObservation::Idle
    }
}

/// Readiness evidence: typed exact equality at the configured field. An
/// absent key, a wrong type or a malformed payload is unknown; a present
/// value of the correct type that differs is not ready. JSON floats are
/// deliberately not integers: `5.0` never equals `5`.
fn evaluate_equals(body: &Value, field: &[String], expected: &ProbeValue) -> ReadyObservation {
    let Some(value) = navigate(body, field) else {
        return ReadyObservation::Unknown(ProbeCategory::MissingField);
    };
    let matched = match (expected, value) {
        (ProbeValue::Bool(want), Value::Bool(got)) => want == got,
        (ProbeValue::Text(want), Value::String(got)) => want == got,
        (ProbeValue::Int(want), Value::Number(number)) => {
            if number.is_i64() {
                number.as_i64() == Some(*want)
            } else if number.is_u64() {
                // An integer beyond i64 range: the right type, but it can
                // never equal the configured expectation.
                false
            } else {
                // A JSON float is the wrong type, not a mismatch.
                return ReadyObservation::Unknown(ProbeCategory::InvalidField);
            }
        }
        // Wrong type on either side: booleans are not numbers, strings are
        // not numbers, nulls are not values.
        _ => return ReadyObservation::Unknown(ProbeCategory::InvalidField),
    };
    if matched {
        ReadyObservation::Ready
    } else {
        ReadyObservation::NotReady
    }
}

fn observed_at() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
