//! The shared hold interface: other programs of the same Windows user can ask
//! whether GamePause manages this PC's inference engines, whether they are
//! paused, and can ask for a pause of their own while they need the GPU.
//!
//! A program acquires a hold, receives a random token once, and releases the
//! hold with it. Holds join the same state machine as games and the user's own
//! pause: AI returns only when none of them remains. A program can end only its
//! own hold, never a game's, the user's or another program's, and the
//! interface offers no other command. Every hold expires unless it is renewed.
//!
//! The pipe thread talks only to [`Registry`]. The control thread reads the
//! holds from it and publishes what it has verified; no request reaches a
//! provider.

mod pipe;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::control::Activity;

/// Version of the request and answer format.
pub const VERSION: u32 = 1;
const FILE: &str = "holds.json";
const FILE_VERSION: u32 = 1;
const MAX_HOLDS: usize = 16;
const MAX_NAME: usize = 64;
const MAX_REASON: usize = 200;
const MAX_EVENTS: usize = 64;
const DEFAULT_TTL: u64 = 3600;
const IDLE_RANGE: std::ops::RangeInclusive<u64> = 1..=86_400;
/// How long one reading of a server's use counts.
const ACTIVITY_AGE: Duration = Duration::from_secs(10);
/// Servers are asked about their use only this long after a program asked.
const INTEREST: Duration = Duration::from_secs(60);
const TTL_RANGE: std::ops::RangeInclusive<u64> = 10..=86_400;

/// One program's hold as saved. The token itself is never stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hold {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    token_sha256: String,
    /// The hold ends with this process, when the program named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
    /// Unix seconds when the hold was acquired, or when it was tied to its
    /// current process: a process younger than this only reused the id.
    acquired_at: u64,
    expires_at: u64,
}
impl Hold {
    /// Public name of this hold. It proves nothing and opens nothing.
    fn id(&self) -> &str {
        self.token_sha256.get(..16).unwrap_or_default()
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u32,
    holds: Vec<Hold>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status {},
    Acquire(Wish),
    Renew {
        token: String,
        ttl_seconds: Option<u64>,
        pid: Option<u32>,
        reason: Option<String>,
    },
    Release {
        token: String,
        #[serde(default)]
        fast_restore: bool,
    },
}
/// What a program asks for with `acquire`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wish {
    name: String,
    reason: Option<String>,
    ttl_seconds: Option<u64>,
    pid: Option<u32>,
    /// Refuse while a game runs, or the user or another program paused AI.
    #[serde(default)]
    if_unheld: bool,
    /// Refuse unless the engines that report their use were idle this long.
    min_idle_seconds: Option<u64>,
}

/// One engine GamePause controls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EngineView {
    pub id: String,
    pub kind: crate::provider::Kind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub state: crate::coordinator::State,
    /// This engine alone is verified unloaded, stopped or not running.
    pub paused_verified: bool,
    /// The engine can tell how much it is used.
    #[serde(skip)]
    pub reports_activity: bool,
    /// The last look at that, with its time; `None` inside when it failed.
    #[serde(skip)]
    pub activity: Option<(Instant, Option<crate::custom_engine::ServerActivity>)>,
    /// Present only for a server GamePause starts itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<crate::supervisor::ServerStatus>,
}
impl EngineView {
    /// A look recent enough to count.
    fn reading(&self) -> Option<(Duration, Option<crate::custom_engine::ServerActivity>)> {
        self.activity
            .map(|(taken, reading)| (taken.elapsed(), reading))
            .filter(|(age, _)| *age <= ACTIVITY_AGE)
    }
}
/// What the control thread verified in its last tick.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub managing: bool,
    pub mode: String,
    /// Every managed engine is verified unloaded, stopped or not running.
    pub paused: bool,
    /// Names of the running games.
    pub games: Vec<String>,
    pub manual: bool,
    pub engines: Vec<EngineView>,
    /// The newest hold the control thread had seen when it verified this.
    pub generation: u64,
}

#[derive(Default)]
struct Inner {
    holds: Vec<Hold>,
    /// Grows with every acquired hold.
    generation: u64,
    activity: Option<Activity>,
    view: View,
    events: Vec<String>,
    pipe: Option<String>,
    /// The last hold ended with a request to skip the restore delay.
    fast_restore: bool,
    /// When a program last asked anything.
    asked: Option<Instant>,
    /// When a missing reading last woke the control thread.
    woken: Option<Instant>,
}
impl Inner {
    /// Note that a program is asking. True when the control thread should look
    /// at the engines' use before its next regular tick.
    fn ask(&mut self) -> bool {
        self.asked = Some(Instant::now());
        let missing = self
            .view
            .engines
            .iter()
            .any(|engine| engine.reports_activity && engine.reading().is_none());
        let wake = self.view.managing
            && missing
            && self
                .woken
                .is_none_or(|woken| woken.elapsed() > ACTIVITY_AGE);
        if wake {
            self.woken = self.asked;
        }
        wake
    }
    /// Refuses while a game runs or anything else keeps AI paused, or while
    /// that is unknown.
    fn require_unheld(&self, now: u64) -> Answer<()> {
        if matches!(
            self.activity,
            None | Some(Activity::Unknown | Activity::DetectionUnavailable)
        ) {
            return refuse(
                "unknown_state",
                "GamePause cannot tell yet whether a game is running; try again shortly",
            );
        }
        let who = if !self.view.games.is_empty() {
            format!("a game is running ({})", self.view.games.join(", "))
        } else if self.view.manual {
            "the user paused AI".into()
        } else if let Some(hold) = self.holds.iter().find(|hold| hold.expires_at > now) {
            format!("{} has a hold", hold.name)
        } else {
            return Ok(());
        };
        refuse(
            "already_held",
            format!("Something else already needs the GPU: {who}"),
        )
    }
    /// Refuses unless every engine that reports its use was idle this long.
    fn require_idle(&self, wanted: u64) -> Answer<()> {
        let mut engines = self
            .view
            .engines
            .iter()
            .filter(|engine| engine.reports_activity)
            .peekable();
        if engines.peek().is_none() {
            return refuse(
                "bad_request",
                "No enabled engine reports how long it was idle",
            );
        }
        for engine in engines {
            let name = &engine.name;
            let reading = engine.reading().and_then(|(_, reading)| reading);
            if reading.is_some_and(|reading| !reading.listening) {
                continue;
            }
            match reading.and_then(|reading| reading.idle_seconds) {
                Some(idle) if idle >= wanted => (),
                Some(idle) => {
                    return refuse(
                        "not_idle",
                        format!("{name} was idle for {idle} seconds; {wanted} are required"),
                    );
                }
                None => {
                    return refuse(
                        "unknown_state",
                        format!(
                            "GamePause does not know how long {name} was idle; try again shortly"
                        ),
                    );
                }
            }
        }
        Ok(())
    }
    fn event(&mut self, text: String) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(text);
        }
    }
    fn status(&self, now: u64) -> Value {
        let external = self
            .holds
            .iter()
            .filter(|hold| hold.expires_at > now)
            .map(|hold| {
                json!({"id": hold.id(), "name": hold.name, "reason": hold.reason, "pid": hold.pid,
                    "expires_in_seconds": hold.expires_at - now})
            })
            .collect::<Vec<_>>();
        // A hold newer than the last verified tick may race a resume that was
        // already under way, so only a later tick can confirm the pause.
        let current = self.view.managing && self.view.generation == self.generation;
        let paused = current && self.view.paused;
        let engines = self
            .view
            .engines
            .iter()
            .map(|engine| {
                let mut value = json!(engine);
                value["paused_verified"] = json!(current && engine.paused_verified);
                value["activity"] = match engine.reading() {
                    Some((age, Some(reading))) => {
                        let mut reading = json!(reading);
                        reading["age_seconds"] = json!(age.as_secs());
                        reading
                    }
                    _ => Value::Null,
                };
                value
            })
            .collect::<Vec<_>>();
        let state = match self.activity {
            _ if !self.view.managing => "not_managing",
            _ if paused => "paused",
            None | Some(Activity::Unknown) => "starting",
            Some(Activity::DetectionUnavailable) => "unavailable",
            Some(Activity::WaitingForInference) => "draining",
            Some(Activity::Restoring) => "resuming",
            Some(Activity::Verifying) => "testing",
            Some(Activity::Recovery) => "recovering",
            Some(Activity::PartialFailure) => "attention",
            Some(
                Activity::Capturing
                | Activity::Unloading
                | Activity::Paused
                | Activity::ManualHold
                | Activity::Countdown,
            ) => "pausing",
            Some(Activity::Watching | Activity::Observation | Activity::Coexistence) => {
                if external.is_empty() {
                    "running"
                } else {
                    "pausing"
                }
            }
        };
        json!({
            "interface_version": VERSION,
            "gamepause_version": env!("CARGO_PKG_VERSION"),
            "managing": self.view.managing,
            "mode": self.view.mode,
            "state": state,
            "paused": paused,
            "holds": {"game": !self.view.games.is_empty(), "games": self.view.games,
                "manual": self.view.manual, "external": external},
            "engines": engines,
        })
    }
}

/// A refused request: a stable code and a sentence for people.
type Refusal = (&'static str, String);
type Answer<T> = std::result::Result<T, Refusal>;
fn refuse<T>(code: &'static str, text: impl Into<String>) -> Answer<T> {
    Err((code, text.into()))
}

/// The holds of other programs, shared by the pipe and the control thread.
#[derive(Default)]
pub struct Registry {
    inner: Mutex<Inner>,
    /// `None` keeps holds in memory only.
    path: Option<PathBuf>,
}
impl Registry {
    /// Load the holds a previous run left behind, so a restart does not hand
    /// the GPU back while another program still uses it.
    pub fn open(folder: &Path) -> Result<Self> {
        let path = folder.join(FILE);
        let holds = match std::fs::read(&path) {
            Ok(bytes) => {
                let saved: Saved = serde_json::from_slice(&bytes)
                    .context("holds.json is not readable; it was left unchanged")?;
                if saved.version != FILE_VERSION || saved.holds.len() > MAX_HOLDS {
                    bail!("holds.json has an unsupported format; it was left unchanged");
                }
                saved.holds
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(error) => return Err(error).context("holds.json could not be read"),
        };
        Ok(Self {
            inner: Mutex::new(Inner {
                generation: u64::from(!holds.is_empty()),
                holds,
                ..Default::default()
            }),
            path: Some(path),
        })
    }
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn save(&self, holds: &[Hold]) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        crate::config::write_json(
            path,
            &Saved {
                version: FILE_VERSION,
                holds: holds.to_vec(),
            },
        )
    }

    /// Names of the programs that want AI paused right now.
    pub fn names(&self) -> Option<String> {
        let now = unix_now();
        let names = self
            .lock()
            .holds
            .iter()
            .filter(|hold| hold.expires_at > now)
            .map(|hold| hold.name.clone())
            .collect::<Vec<_>>();
        (!names.is_empty()).then(|| names.join(", "))
    }
    pub fn active(&self) -> bool {
        self.names().is_some()
    }
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }
    /// Whether a program asked lately, so that servers are worth asking.
    pub fn asked(&self) -> bool {
        self.lock()
            .asked
            .is_some_and(|asked| asked.elapsed() <= INTEREST)
    }
    /// The program whose hold ended last has freed the GPU and wants no
    /// restore delay.
    pub fn fast_restore(&self) -> bool {
        self.lock().fast_restore
    }
    /// Drop holds that expired or whose program is gone.
    pub fn prune(&self) {
        self.prune_at(unix_now());
    }
    fn prune_at(&self, now: u64) {
        let mut inner = self.lock();
        let (kept, ended): (Vec<_>, Vec<_>) = inner.holds.iter().cloned().partition(|hold| {
            hold.expires_at > now
                && hold.pid.is_none_or(|pid| {
                    !crate::process_session::native::pid_gone(pid, hold.acquired_at)
                })
        });
        if ended.is_empty() {
            return;
        }
        // An unsaved removal is harmless: the same reason applies on reload.
        let _ = self.save(&kept);
        for hold in ended {
            let why = if hold.expires_at <= now {
                "it expired"
            } else {
                "its program exited"
            };
            inner.event(format!("Hold by {} ended: {why}", hold.name));
        }
        inner.holds = kept;
        inner.fast_restore = false;
    }
    /// The user resumed AI, which overrides every program's hold. Returns the
    /// newest generation this covers.
    pub fn clear(&self) -> u64 {
        let mut inner = self.lock();
        inner.fast_restore = false;
        if !inner.holds.is_empty() {
            let names = inner
                .holds
                .drain(..)
                .map(|hold| hold.name)
                .collect::<Vec<_>>()
                .join(", ");
            inner.view.paused = false;
            for engine in &mut inner.view.engines {
                engine.paused_verified = false;
            }
            inner.event(format!(
                "Holds ended because AI was resumed by hand: {names}"
            ));
            if let Err(error) = self.save(&[]) {
                inner.event(format!("Ended holds could not be saved: {error:#}"));
            }
        }
        inner.generation
    }
    /// Report an activity change at once, so a resume that starts between two
    /// ticks never leaves a stale "paused" behind.
    pub fn progress(&self, activity: Activity) {
        let mut inner = self.lock();
        inner.activity = Some(activity);
        if !matches!(
            activity,
            Activity::Paused | Activity::ManualHold | Activity::Countdown
        ) {
            inner.view.paused = false;
        }
        // Work on one engine leaves what is known about the others alone; a
        // restore or lost detection does not.
        if !activity.pausing() {
            for engine in &mut inner.view.engines {
                engine.paused_verified = false;
            }
        }
        if activity == Activity::Watching {
            // Nothing is left to restore.
            inner.fast_restore = false;
        }
    }
    pub fn publish(&self, activity: Activity, view: View) {
        let mut inner = self.lock();
        inner.activity = Some(activity);
        inner.view = view;
    }
    pub fn take_events(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().events)
    }
    /// Where programs reach this interface, for `status.json`.
    pub fn address(&self) -> Option<String> {
        self.lock().pipe.clone()
    }

    /// Answer one request line. The flag asks for an early control tick.
    fn answer(&self, line: &[u8], now: u64) -> (Value, bool) {
        let mut look = false;
        let result = serde_json::from_slice::<Request>(line)
            .or_else(|_| {
                refuse(
                    "bad_request",
                    "Send one JSON object per line with op status, acquire, renew or release",
                )
            })
            .and_then(|request| {
                look = self.lock().ask();
                self.apply(request, now)
            });
        match result {
            Ok((mut reply, changed)) => {
                reply["ok"] = json!(true);
                reply["status"] = self.lock().status(now);
                (reply, changed || look)
            }
            Err((code, message)) => (
                json!({"ok": false, "error": code, "message": message}),
                look,
            ),
        }
    }
    fn apply(&self, request: Request, now: u64) -> Answer<(Value, bool)> {
        match request {
            Request::Status {} => Ok((json!({}), false)),
            Request::Acquire(wish) => Ok((self.acquire(wish, now)?, true)),
            Request::Renew {
                token,
                ttl_seconds,
                pid,
                reason,
            } => {
                let ttl = ttl(ttl_seconds)?;
                let reason = optional_reason(reason.as_deref())?;
                require_running(pid, now)?;
                let mut id = String::new();
                self.change(&token, now, |draft, index| {
                    let hold = &mut draft.holds[index];
                    id = hold.id().into();
                    hold.expires_at = now + ttl;
                    if reason.is_some() {
                        hold.reason = reason;
                    }
                    if pid.is_some() && pid != hold.pid {
                        hold.pid = pid;
                        hold.acquired_at = now;
                        return Some(format!("Hold by {} moved to another process", hold.name));
                    }
                    None
                })?;
                Ok((json!({"hold_id": id, "expires_in_seconds": ttl}), false))
            }
            Request::Release {
                token,
                fast_restore,
            } => {
                self.change(&token, now, |draft, index| {
                    let name = draft.holds.remove(index).name;
                    // Only the last hold to end decides.
                    draft.fast_restore =
                        fast_restore && draft.holds.iter().all(|hold| hold.expires_at <= now);
                    Some(format!("Hold released by {name}"))
                })?;
                Ok((json!({}), true))
            }
        }
    }
    fn acquire(&self, wish: Wish, now: u64) -> Answer<Value> {
        let name = text(&wish.name, MAX_NAME, "name")?;
        let reason = optional_reason(wish.reason.as_deref())?;
        let ttl = ttl(wish.ttl_seconds)?;
        if let Some(seconds) = wish.min_idle_seconds {
            within(seconds, IDLE_RANGE, "min_idle_seconds")?;
        }
        require_running(wish.pid, now)?;
        if wish.if_unheld {
            // A program that just exited no longer holds anything.
            self.prune_at(now);
        }
        let Ok((token, token_sha256)) = new_token() else {
            return refuse("internal", "Windows could not create a token");
        };
        let mut inner = self.lock();
        if !inner.view.managing {
            return refuse(
                "not_managing",
                "GamePause is not controlling any engine right now; nothing was paused",
            );
        }
        // Checked under the lock that also records the hold, so no other
        // program can get in between.
        if wish.if_unheld {
            inner.require_unheld(now)?;
        }
        if let Some(seconds) = wish.min_idle_seconds {
            inner.require_idle(seconds)?;
        }
        let mut holds = inner.holds.clone();
        holds.retain(|hold| hold.expires_at > now);
        if holds.len() >= MAX_HOLDS {
            return refuse("too_many_holds", "Too many holds are active");
        }
        let hold = Hold {
            name: name.clone(),
            reason,
            token_sha256,
            pid: wish.pid,
            acquired_at: now,
            expires_at: now + ttl,
        };
        let id = hold.id().to_string();
        holds.push(hold);
        if self.save(&holds).is_err() {
            return refuse(
                "not_saved",
                "The hold could not be saved; nothing was paused",
            );
        }
        inner.holds = holds;
        inner.generation += 1;
        inner.fast_restore = false;
        inner.event(format!("Hold acquired by {name} for up to {ttl} seconds"));
        Ok(json!({"token": token, "hold_id": id, "expires_in_seconds": ttl}))
    }
    /// Change the one live hold this token owns, saving before it counts.
    fn change(
        &self,
        token: &str,
        now: u64,
        apply: impl FnOnce(&mut Draft, usize) -> Option<String>,
    ) -> Answer<()> {
        let Ok(digest) = crate::process_session::sha256_hex(token.as_bytes()) else {
            return refuse("internal", "Windows could not check the token");
        };
        let mut inner = self.lock();
        let Some(index) = inner
            .holds
            .iter()
            .position(|hold| hold.token_sha256 == digest && hold.expires_at > now)
        else {
            return refuse(
                "unknown_token",
                "No active hold has this token; it was released, expired or ended by the user",
            );
        };
        let mut draft = Draft {
            holds: inner.holds.clone(),
            fast_restore: inner.fast_restore,
        };
        let event = apply(&mut draft, index);
        if self.save(&draft.holds).is_err() {
            return refuse("not_saved", "The change could not be saved; try again");
        }
        inner.holds = draft.holds;
        inner.fast_restore = draft.fast_restore;
        if let Some(event) = event {
            inner.event(event);
        }
        Ok(())
    }
}

/// A change that counts once it is saved.
struct Draft {
    holds: Vec<Hold>,
    fast_restore: bool,
}

fn optional_reason(reason: Option<&str>) -> Answer<Option<String>> {
    reason
        .map(|reason| text(reason, MAX_REASON, "reason"))
        .transpose()
}
fn require_running(pid: Option<u32>, now: u64) -> Answer<()> {
    if pid.is_some_and(|pid| crate::process_session::native::pid_gone(pid, now)) {
        return refuse("bad_request", "No running process has that pid");
    }
    Ok(())
}
fn within(value: u64, range: std::ops::RangeInclusive<u64>, field: &str) -> Answer<u64> {
    if !range.contains(&value) {
        return refuse(
            "bad_request",
            format!("{field} must be {} to {}", range.start(), range.end()),
        );
    }
    Ok(value)
}
fn text(value: &str, limit: usize, field: &str) -> Answer<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > limit || value.chars().any(char::is_control) {
        return refuse(
            "bad_request",
            format!("{field} must be 1 to {limit} characters without control characters"),
        );
    }
    Ok(value.into())
}
fn ttl(seconds: Option<u64>) -> Answer<u64> {
    within(seconds.unwrap_or(DEFAULT_TTL), TTL_RANGE, "ttl_seconds")
}
/// A random token and the digest that is kept of it.
fn new_token() -> Result<(String, String)> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    let mut bytes = [0u8; 32];
    if unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } < 0
    {
        bail!("Windows could not create random data");
    }
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let digest = crate::process_session::sha256_hex(token.as_bytes())?;
    Ok((token, digest))
}
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Keeps the interface reachable until dropped.
pub struct Server {
    registry: Arc<Registry>,
    _pipe: pipe::Server,
}
impl Server {
    /// `changed` runs after a hold was acquired or released, to wake the
    /// control thread early.
    pub fn start(registry: Arc<Registry>, changed: impl Fn() + Send + 'static) -> Result<Self> {
        Self::start_named(registry, pipe::name()?, changed)
    }
    fn start_named(
        registry: Arc<Registry>,
        name: String,
        changed: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let answering = registry.clone();
        let pipe = pipe::Server::start(&name, move |line| {
            let (reply, wake) = answering.answer(line, unix_now());
            if wake {
                changed();
            }
            reply.to_string().into_bytes()
        })
        .context("The hold interface could not be opened; another GamePause may be serving it")?;
        registry.lock().pipe = Some(name);
        Ok(Self {
            registry,
            _pipe: pipe,
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.registry.lock().pipe = None;
    }
}

/// A request from the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Status,
    Acquire {
        name: String,
        reason: Option<String>,
        ttl: Option<u64>,
        pid: Option<u32>,
        /// Seconds to wait for the pause to be verified.
        wait: Option<u64>,
        if_unheld: bool,
        min_idle: Option<u64>,
    },
    Renew {
        token: String,
        ttl: Option<u64>,
        pid: Option<u32>,
        reason: Option<String>,
    },
    Release {
        token: String,
        fast_restore: bool,
    },
}
/// How long an acquire is repeated while GamePause does not know enough yet.
const UNKNOWN_DEADLINE: Duration = Duration::from_secs(15);
/// Run one command against the running GamePause and return its answer. An
/// acquire that waits gives its hold back when the pause is not verified in
/// time, so a failed call does not leave AI paused.
pub fn run(command: &Command) -> Result<Value> {
    run_named(&pipe::name()?, command, Duration::from_secs(1))
}
fn run_named(pipe: &str, command: &Command, poll: Duration) -> Result<Value> {
    let mut request = match command {
        Command::Status => json!({"op": "status"}),
        Command::Acquire {
            name,
            reason,
            ttl,
            pid,
            ..
        } => json!({"op": "acquire", "name": name, "reason": reason,
            "ttl_seconds": ttl, "pid": pid}),
        Command::Renew { token, ttl, .. } => {
            json!({"op": "renew", "token": token, "ttl_seconds": ttl})
        }
        Command::Release { token, .. } => json!({"op": "release", "token": token}),
    };
    // Sent only when used: an older GamePause refuses fields it does not know.
    match command {
        Command::Acquire {
            if_unheld,
            min_idle,
            ..
        } => {
            if *if_unheld {
                request["if_unheld"] = json!(true);
            }
            if let Some(seconds) = min_idle {
                request["min_idle_seconds"] = json!(seconds);
            }
        }
        Command::Renew { pid, reason, .. } => {
            if let Some(pid) = pid {
                request["pid"] = json!(pid);
            }
            if let Some(reason) = reason {
                request["reason"] = json!(reason);
            }
        }
        Command::Release {
            fast_restore: true, ..
        } => request["fast_restore"] = json!(true),
        Command::Release { .. } | Command::Status => (),
    }
    let asked = Instant::now();
    let mut reply = loop {
        match send(pipe, &request) {
            // The first look at an engine takes a moment.
            Err(error)
                if code(&error) == Some("unknown_state") && asked.elapsed() < UNKNOWN_DEADLINE =>
            {
                std::thread::sleep(poll);
            }
            reply => break reply?,
        }
    };
    let Command::Acquire {
        wait: Some(seconds),
        ttl,
        ..
    } = command
    else {
        return Ok(reply);
    };
    let release = json!({"op": "release", "token": reply["token"]});
    let deadline = Instant::now() + Duration::from_secs(*seconds);
    loop {
        if reply["status"]["paused"] == true {
            // AI can be paused for another reason after this hold expired or
            // the user ended it. Renewing proves that the caller still holds
            // the GPU, and gives it the full time from here on.
            let renewed = send(
                pipe,
                &json!({"op": "renew", "token": reply["token"], "ttl_seconds": ttl}),
            )
            .map_err(|error| {
                if ended(&error) {
                    return error.context("The hold ended before the pause was verified");
                }
                let _ = send(pipe, &release);
                error
            })?;
            reply["expires_in_seconds"] = renewed["expires_in_seconds"].clone();
            reply["status"] = renewed["status"].clone();
            if reply["status"]["paused"] == true {
                return Ok(reply);
            }
        }
        if Instant::now() >= deadline {
            let state = reply["status"]["state"].as_str().unwrap_or("unknown");
            let late =
                format!("The pause was not verified within {seconds} seconds (state: {state})");
            match send(pipe, &release) {
                Ok(_) => bail!("{late}; the hold was released"),
                Err(error) if ended(&error) => bail!("{late}; the hold had already ended"),
                Err(error) => {
                    return Err(error.context(format!("{late}; its hold may still be active")));
                }
            }
        }
        std::thread::sleep(poll);
        match send(pipe, &json!({"op": "status"})) {
            Ok(update) => reply["status"] = update["status"].clone(),
            Err(error) => {
                let _ = send(pipe, &release);
                return Err(error);
            }
        }
    }
}
/// The running GamePause refused a request.
#[derive(Debug)]
struct Refused {
    code: String,
    message: String,
}
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}
impl std::error::Error for Refused {}
/// The stable code of a refusal by the running GamePause.
pub fn code(error: &anyhow::Error) -> Option<&str> {
    error
        .downcast_ref::<Refused>()
        .map(|refused| refused.code.as_str())
}
/// Whether the request failed because its hold no longer exists.
fn ended(error: &anyhow::Error) -> bool {
    code(error) == Some("unknown_token")
}
fn send(pipe: &str, request: &Value) -> Result<Value> {
    let reply = pipe::request(pipe, &request.to_string()).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("GamePause is not running, or it does not offer the hold interface")
        } else {
            anyhow::Error::new(error).context("The hold interface did not answer")
        }
    })?;
    let reply: Value = serde_json::from_str(&reply).context("The hold interface sent no JSON")?;
    if reply["ok"] != true {
        return Err(Refused {
            code: reply["error"].as_str().unwrap_or("unknown").into(),
            message: reply["message"]
                .as_str()
                .unwrap_or("The request was refused")
                .into(),
        }
        .into());
    }
    Ok(reply)
}

#[cfg(test)]
mod tests;
