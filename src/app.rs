//! Entry point and control thread. `main` handles the one-shot commands and
//! starts the watcher; `run` is the watcher loop and keeps its tick order in
//! one place. `shared` is the state published to the UI, `actions` applies
//! queued actions and `detection` owns the scan the detection worker runs.

mod actions;
mod detection;
mod logging;
mod shared;

pub use actions::remove_custom;
pub use shared::{
    Action, Shared, SharedState, local_result, request_action, request_check_custom, request_core,
    request_quit, request_update_stop, request_verify, request_verify_custom,
};

use crate::{
    commands::Commands,
    config::{self, Config, write_json},
    control::Activity,
    discovery::{Discovery, Game},
    engine::Engine,
    gameplay::{GameEvidence, RestoreFeedback, selected_exclusions},
    lmstudio::{Backend, LMStudio},
    processes::{ActiveGame, Scanner},
    tray,
};
#[cfg(test)]
use actions::apply_action;
use actions::apply_action_detected;
use anyhow::{Context, Result, bail};
use detection::{
    BackgroundDetection, DetectionInput, NativeDetection, fresh_detection, publish_detection,
    recovery_scanner, scan_evidence,
};
use serde_json::{Value, json};
#[cfg(test)]
use std::time::SystemTime;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Options {
    folder: Option<PathBuf>,
    headless: bool,
    background: bool,
    active: bool,
    observe: bool,
    discover: bool,
    doctor: bool,
    restore: bool,
    verify: bool,
    duration: f64,
    version: bool,
    help: bool,
    hold: Option<crate::shared_hold::Command>,
}
/// The rest of a `--hold-*` command line. These commands talk to the running
/// GamePause and take no other options.
fn hold_command(
    name: &str,
    args: &mut dyn Iterator<Item = String>,
) -> Result<crate::shared_hold::Command> {
    use crate::shared_hold::Command;
    let mut value = |what: &str| args.next().with_context(|| format!("{name} needs {what}"));
    let mut command = match name {
        "--hold-status" => Command::Status,
        "--hold-acquire" => Command::Acquire {
            name: value("a program name")?,
            reason: None,
            ttl: None,
            pid: None,
            wait: None,
            if_unheld: false,
            min_idle: None,
        },
        "--hold-renew" => Command::Renew {
            token: value("a token")?,
            ttl: None,
            pid: None,
            reason: None,
        },
        "--hold-release" => Command::Release {
            token: value("a token")?,
            fast_restore: false,
        },
        _ => bail!("Unknown argument {name}"),
    };
    while let Some(option) = args.next() {
        match (option.as_str(), &mut command) {
            ("--if-unheld", Command::Acquire { if_unheld, .. }) => {
                *if_unheld = true;
                continue;
            }
            ("--fast-restore", Command::Release { fast_restore, .. }) => {
                *fast_restore = true;
                continue;
            }
            _ => (),
        }
        let value = args
            .next()
            .with_context(|| format!("{option} needs a value"))?;
        match (option.as_str(), &mut command) {
            ("--ttl", Command::Acquire { ttl, .. } | Command::Renew { ttl, .. }) => {
                *ttl = Some(value.parse().context("--ttl needs whole seconds")?);
            }
            ("--reason", Command::Acquire { reason, .. } | Command::Renew { reason, .. }) => {
                *reason = Some(value);
            }
            ("--min-idle", Command::Acquire { min_idle, .. }) => {
                *min_idle = Some(value.parse().context("--min-idle needs whole seconds")?);
            }
            ("--pid", Command::Acquire { pid, .. } | Command::Renew { pid, .. }) => {
                *pid = Some(value.parse().context("--pid needs a process id")?);
            }
            ("--wait", Command::Acquire { wait, .. }) => {
                *wait = Some(value.parse().context("--wait needs whole seconds")?);
            }
            _ => bail!("{option} does not belong to {name}"),
        }
    }
    Ok(command)
}
fn options() -> Result<Options> {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                options.folder = Some(args.next().context("--data-dir needs a path")?.into())
            }
            "--headless" => options.headless = true,
            "--background" => options.background = true,
            "--active" => options.active = true,
            "--observe" => options.observe = true,
            "--discover" => options.discover = true,
            "--doctor" => options.doctor = true,
            "--restore" => options.restore = true,
            "--verify" => options.verify = true,
            "--duration" => {
                options.duration = args.next().context("--duration needs seconds")?.parse()?
            }
            "--version" => options.version = true,
            "--help" | "-h" => options.help = true,
            hold if hold.starts_with("--hold-") => {
                options.hold = Some(hold_command(hold, &mut args)?);
            }
            _ => bail!("Unknown argument {arg}"),
        }
    }
    if [
        options.doctor,
        options.discover,
        options.restore,
        options.verify,
    ]
    .into_iter()
    .filter(|v| *v)
    .count()
        > 1
    {
        bail!("Choose only one of doctor/discover/restore/verify");
    }
    if options.active && options.observe {
        bail!("Choose active or observe, not both");
    }
    if !options.duration.is_finite() || options.duration < 0. {
        bail!("duration must be finite and nonnegative");
    }
    Ok(options)
}

/// Scripts call the hold commands, also through the windowed program, so a
/// failure is an answer and an exit code, never a message box.
fn answer_hold(result: Result<Value>) -> Result<()> {
    let (reply, code) = match result {
        Ok(reply) => (reply, 0),
        Err(error) => {
            let mut reply = json!({"ok": false, "message": format!("{error:#}")});
            if let Some(code) = crate::shared_hold::code(&error) {
                reply["error"] = json!(code);
            }
            (reply, 1)
        }
    };
    println!("{}", serde_json::to_string_pretty(&reply)?);
    std::process::exit(code)
}
pub fn main(console: bool) -> Result<()> {
    let args = match options() {
        Err(error) if std::env::args().any(|arg| arg.starts_with("--hold-")) => {
            return answer_hold(Err(error));
        }
        args => args?,
    };
    if args.version {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.help {
        println!(
            "GamePause for Local AI: pauses local AI for games\n--background --data-dir PATH --restore\nDevelopment and diagnostics: --headless --active --observe --duration SECONDS --doctor --discover --verify\nFor other programs that need the GPU, while GamePause runs: --hold-status, --hold-acquire NAME [--ttl SECONDS] [--reason TEXT] [--pid PID] [--wait SECONDS] [--if-unheld] [--min-idle SECONDS], --hold-renew TOKEN [--ttl SECONDS] [--reason TEXT] [--pid PID], --hold-release TOKEN [--fast-restore]\nDefault: automatic pausing with a native dashboard. --background starts in the tray. --observe is a diagnostic override. --verify pauses/restores enabled LM Studio, Ollama, Hermes and Basalt providers, using durable recovery; close games and the GUI first. --doctor never starts/stops the server or unloads models. --restore retries a pending restore when GamePause is not running and reports the result. Ollama is used when it is running and ignored when it is not; turn it off in Advanced settings or its enabled config field. Tested with Ollama 0.35.1 and 0.40.0. Local GGUF completion models are restored with their identity, context and the keep-alive time left at pause; other local models are unloaded without reload; full load options and conversations are not preserved."
        );
        return Ok(());
    }
    if let Some(command) = &args.hold {
        return answer_hold(crate::shared_hold::run(command));
    }
    let folder = args.folder.unwrap_or_else(config::data_directory);
    if args.doctor {
        let _ = fs::create_dir_all(&folder);
        let config_result = (|| -> Result<Config> {
            if folder.exists() && !folder.is_dir() {
                bail!("The data directory path is not a folder; no settings were read");
            }
            let value: Config = match fs::read_to_string(folder.join("config.json")) {
                Ok(text) => Config::parse(&text)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
                Err(e) => return Err(e.into()),
            };
            value.validate()?;
            Ok(value)
        })();
        let mut report = match config_result {
            Ok(config) => crate::diagnostics::doctor(&config, &folder),
            Err(error) => crate::diagnostics::configuration_error(&folder, format!("{error:#}")),
        };
        if let Err(e) = write_json(&folder.join("doctor-report.json"), &report) {
            report["report_write_error"] = json!(format!("{e:#}"));
        }
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    fs::create_dir_all(&folder)?;
    let folder = fs::canonicalize(folder)?;
    install_panic_hook(&folder);
    let _lock = match config::lock(&folder) {
        Ok(lock) => lock,
        Err(e) => {
            if !args.headless
                && !args.discover
                && !args.restore
                && !args.verify
                && tray::show_existing(&folder)
            {
                return Ok(());
            }
            return Err(e);
        }
    };
    let mut config = Config::load(&folder.join("config.json"))?;
    if args.active {
        config.mode = "active".into();
    }
    if args.observe {
        config.mode = "observe".into();
    }
    if args.discover {
        let mut discovery = Discovery::default();
        let games = discovery.refresh(&config, 0., true, false);
        let report = json!({"games":games,"errors":discovery.errors});
        write_json(&folder.join("discovery-report.json"), &report)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let backend = OptionalBackend::new(config.clone(), Some(folder.clone()));
    let mut engine = Engine::new(config.clone(), backend, folder.join("state.json"))?;
    let holds = match crate::shared_hold::Registry::open(&folder) {
        Ok(holds) => Some(Arc::new(holds)),
        Err(error) => {
            log(&folder, &format!("Shared hold interface is off: {error:#}"));
            None
        }
    };
    if let Some(holds) = &holds {
        engine.use_holds(holds.clone());
    }
    if args.restore || args.verify {
        if config.mode != "active" {
            bail!("Observe mode cannot restore or verify models");
        }
        let power = Arc::new(crate::power::Signal::default());
        let (wake, _power_events) = mpsc::channel();
        let power_registration = crate::power::Registration::headless(power.clone(), wake)?;
        engine.observe_power(move || !power.permits(0));
        let mut discovery = Discovery::default();
        let games = discovery.recover_refresh(&config, 0., true, false).0;
        if !discovery.errors.is_empty() {
            bail!(
                "Resolve discovery errors before restoring or verifying: {:?}",
                discovery.errors
            );
        }
        let guard_games = recovery_games(&engine, &games);
        let mut scanner = recovery_scanner(&config)?;
        // The round-trip test wants no game at all; a restore waits only for
        // the games that pause AI.
        let in_the_way = |evidence: GameEvidence| {
            if args.verify {
                evidence.gaming()
            } else {
                evidence.pausing()
            }
        };
        if scan_evidence(&mut scanner, &config, &guard_games).is_none_or(in_the_way) {
            bail!(
                "Close detected games and resolve unknown detection before restoring or verifying AI"
            );
        }
        let mut cancelled =
            || scan_evidence(&mut scanner, &config, &guard_games).is_none_or(in_the_way);
        if args.verify {
            let report = engine.verify_round_trip(&mut cancelled);
            println!("{}", serde_json::to_string_pretty(&report)?);
            write_json(&folder.join("verify-report.json"), &report)?;
            if !report.ok {
                bail!("{}", report.summary);
            }
        } else {
            engine.release_holds();
            engine.restore(&mut cancelled)?;
            if engine.pending() {
                bail!("Restoration deferred; recovery pending");
            }
            println!("{}", engine.message);
            // The windowed program has no console to print to.
            if !console {
                tray::info(&engine.message);
            }
        }
        power_registration.close()?;
        return Ok(());
    }
    let state = Arc::new(Mutex::new(Shared {
        commands: Commands::default(),
        activity: engine.activity,
        restore_offer: None,
        lm_loadout_offer: None,
        coexistence: false,
        restore_feedback: None,
        detection_ok: false,
        message: "Starting GamePause".into(),
        disabled: false,
        manual_pause: false,
        updating: engine.updating(),
        external_holds: None,
        pending: engine.pending(),
        active_mode: config.mode == "active",
        config: config.clone(),
        games: vec![],
        active_games: vec![],
        pausing_games: vec![],
        running_apps: vec![],
        discovery_errors: Default::default(),
        settings_error: String::new(),
        revision: 0,
        settings_revision: 0,
        discovery_ready: false,
        verify_report: None,
        verifying: false,
        custom_checks: Default::default(),
        custom_check_pending: Default::default(),
        custom_verify_reports: Default::default(),
        pause_completions: 0,
        restore_completions: 0,
        provider_statuses: vec![],
        doctor_report: None,
        doctor_pending: false,
        lm_missing: false,
        lm_running: false,
        ollama_running: false,
        ollama_installed: ollama_installed(),
        hermes_installed: hermes_installed(&config),
        hermes_running: false,
        basalt_listening: Default::default(),
        freed_bytes: 0,
        ask_prompt: vec![],
        suggestion: None,
        servers: Default::default(),
        server_notices: Default::default(),
        power: Default::default(),
    }));
    let (tx, rx) = mpsc::channel();
    let hold_server = holds.and_then(|holds| {
        let wake = tx.clone();
        crate::shared_hold::Server::start(holds, move || {
            let _ = wake.send(Action::HoldsChanged);
        })
        .inspect_err(|error| log(&folder, &format!("Shared hold interface is off: {error:#}")))
        .ok()
    });
    if args.headless {
        let power_signal = state
            .lock()
            .map_err(|_| anyhow::anyhow!("Shared state unavailable"))?
            .power
            .clone();
        let power_registration = crate::power::Registration::headless(power_signal, tx)?;
        let result = run(engine, folder, state, rx, args.duration, console);
        let cleanup = power_registration.close();
        result?;
        cleanup?;
    } else {
        let worker_state = state.clone();
        let worker_folder = folder.clone();
        let handle = std::thread::spawn(move || {
            let result = run(
                engine,
                worker_folder.clone(),
                worker_state.clone(),
                rx,
                args.duration,
                false,
            );
            if let Err(ref e) = result {
                log(&worker_folder, &format!("Monitoring stopped: {e:#}"));
                if let Ok(mut shared) = worker_state.lock() {
                    shared.message = format!("Stopped: {e:#}");
                }
            }
            tray::request_exit();
            result
        });
        tray::run(state, tx, folder, !args.background)?;
        // Its sender would otherwise keep the watcher's queue open.
        drop(hold_server);
        handle
            .join()
            .map_err(|_| anyhow::anyhow!("Monitoring thread panicked"))??;
    }
    Ok(())
}
struct OptionalBackend {
    backend: Option<LMStudio>,
    claims: crate::ownership::SharedClaims,
    config: Config,
    folder: Option<PathBuf>,
    /// When the CLI was last looked for and not found, and why.
    missing: Option<(Instant, String)>,
}
/// How long a failed search for the LM Studio CLI stands before the disks are
/// asked again. The watcher asks whether it is installed on every tick.
/// Undelivered news about managed servers; older entries are dropped.
const MAX_NOTICES: usize = 8;
const LMS_SEARCH_INTERVAL: Duration = Duration::from_secs(30);
impl OptionalBackend {
    fn new(config: Config, folder: Option<PathBuf>) -> Self {
        Self {
            backend: None,
            claims: Default::default(),
            config,
            folder,
            missing: None,
        }
    }
    /// Forget the transport and any failed search, after a settings change.
    fn reset(&mut self, config: Config) {
        self.config = config;
        self.backend = None;
        self.missing = None;
    }
    fn get(&mut self) -> Result<&mut LMStudio> {
        if self.backend.is_none() {
            if let Some((at, error)) = &self.missing
                && at.elapsed() < LMS_SEARCH_INTERVAL
            {
                bail!("{error}");
            }
            match LMStudio::new(self.config.clone()) {
                Ok(backend) => {
                    self.missing = None;
                    self.backend = Some(backend);
                }
                Err(error) => {
                    self.missing = Some((Instant::now(), format!("{error:#}")));
                    return Err(error);
                }
            }
        }
        let backend = self.backend.as_mut().unwrap();
        backend.use_claims(self.claims.clone());
        if let Some(folder) = &self.folder {
            backend.set_log_folder(folder.clone());
        }
        Ok(backend)
    }
}
impl Backend for OptionalBackend {
    fn recovery_models(&mut self) -> Result<Option<Vec<crate::lmstudio::Resident>>> {
        self.get()?.recovery_models()
    }
    fn snapshot(&mut self) -> Result<crate::lmstudio::Snapshot> {
        self.get()?.snapshot()
    }
    fn loaded(&mut self) -> Result<Vec<Value>> {
        self.get()?.loaded()
    }
    fn stop_server(&mut self) -> Result<()> {
        self.get()?.stop_server()
    }
    fn start_server(&mut self, p: u16) -> Result<()> {
        self.get()?.start_server(p)
    }
    fn ensure_server(&mut self, p: u16) -> Result<()> {
        self.get()?.ensure_server(p)
    }
    fn unload(&mut self, id: &str) -> Result<()> {
        self.get()?.unload(id)
    }
    fn restore(&mut self, m: &crate::lmstudio::Model) -> Result<()> {
        self.get()?.restore(m)
    }
    fn read_config(&mut self, m: &crate::lmstudio::Model) -> Result<Value> {
        self.get()?.read_config(m)
    }
    fn server_state(&mut self) -> Result<Value> {
        self.get()?.server_state()
    }
    fn verify_restored(&mut self, m: &crate::lmstudio::Model) -> Result<()> {
        self.get()?.verify_restored(m)
    }
    fn select_control_port(&mut self, port: u16) -> Result<()> {
        self.get()?.select_control_port(port)
    }
    fn installed(&mut self) -> bool {
        self.get().is_ok()
    }
    fn captured_bytes(&mut self) -> u64 {
        self.backend
            .as_mut()
            .map_or(0, |backend| backend.captured_bytes())
    }
}
/// Most errors already end by saying that recovery was retained.
fn restore_failed(error: &str) -> String {
    if error.ends_with("recovery retained") {
        format!("Restore failed: {error}.")
    } else {
        format!("Restore failed: {error}. Recovery retained.")
    }
}
fn restore_outcome<B: Backend>(engine: &Engine<B>, result: &Result<()>) -> String {
    if let Err(error) = result {
        restore_failed(&format!("{error:#}"))
    } else if engine.pending() {
        "Restore interrupted or deferred; recovery retained.".into()
    } else {
        "AI restoration completed and verified.".into()
    }
}
pub(crate) fn confirmed_restore<B: Backend>(
    engine: &mut Engine<B>,
    offer_id: u64,
    ignored: &[String],
    now: f64,
    ready: bool,
    scan: &mut dyn FnMut(&Config) -> Option<GameEvidence>,
    save: &mut dyn FnMut(&Config) -> Result<()>,
) -> RestoreFeedback {
    let mut feedback = RestoreFeedback {
        accepted: false,
        preference_failure: false,
        exclusions: "Ignore preferences unchanged.".into(),
        restoration: String::new(),
        tracking_recovery: false,
    };
    let accepted = (|| -> Result<Vec<ActiveGame>> {
        if !ready
            || engine.disabled
            || engine.config.mode != "active"
            || engine.activity.busy()
            || !engine.pending()
        {
            if !ready {
                engine.gameplay.revoke();
            }
            bail!(
                "Restore confirmation is unavailable; wait for successful detection and pending recovery"
            );
        }
        let Some(current) = scan(&engine.config).filter(GameEvidence::reliable) else {
            engine.gameplay.revoke();
            bail!("Game detection is unknown; gameplay Restore refused");
        };
        let offer = engine
            .gameplay
            .offer()
            .context("Restore confirmation expired")?;
        selected_exclusions(&engine.config, &offer.games, ignored)?;
        engine.gameplay.confirm(offer_id, &current)
    })();
    let approved = match accepted {
        Ok(games) => games,
        Err(error) => {
            feedback.restoration = format!("Restore refused: {error:#}");
            return feedback;
        }
    };
    feedback.accepted = true;
    if !ignored.is_empty() {
        let saved = selected_exclusions(&engine.config, &approved, ignored).and_then(|updated| {
            save(&updated)?;
            engine.config = updated;
            Ok(())
        });
        feedback.exclusions = match saved {
            Ok(()) => "Selected Ignore in future preferences saved.".into(),
            Err(error) => {
                feedback.preference_failure = true;
                format!("Ignore preferences could not be saved: {error:#}")
            }
        };
    }
    let config = engine.config.clone();
    let result = engine.restore_gameplay(&mut || scan(&config));
    feedback.restoration = restore_outcome(engine, &result);
    feedback.tracking_recovery = engine.pending();
    engine.restore_failed = true;
    engine.attempt(result, now);
    feedback
}
/// Whether Ollama's program file is in its per-user install folder or on
/// `PATH`. Looked up with each inventory refresh, never on the scan path, and
/// used only to decide whether the status card mentions Ollama.
fn ollama_installed() -> bool {
    std::env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join(r"Programs\Ollama"))
        .into_iter()
        .chain(
            std::env::var_os("PATH")
                .iter()
                .flat_map(std::env::split_paths)
                .collect::<Vec<_>>(),
        )
        .any(|folder| folder.join("ollama.exe").is_file())
}
fn hermes_installed(config: &Config) -> bool {
    config.providers.iter().any(|p|matches!(p,crate::config::Provider::Hermes { home,.. } if crate::hermes::installed(home)))
}
fn recovery_games(engine: &Engine<OptionalBackend>, games: &[Game]) -> Vec<Game> {
    let mut known = games.to_vec();
    let approved = engine.gameplay.remembered_games();
    for game in engine.remembered_games.iter().chain(approved.iter()) {
        if !known
            .iter()
            .any(|g| crate::discovery::same_path(&g.path, &game.path))
        {
            known.push(game.clone());
        }
    }
    known
}
/// Counts consecutive hard failures in the worker loop and, once a threshold
/// is exceeded, flips the shared status to a visible "needs attention" state.
/// Transient failures are logged and the loop continues — the monitor must
/// degrade, not die, so a pending restore is never orphaned.
#[derive(Default)]
struct Monitor {
    failures: u32,
    needs_attention: bool,
}
impl Monitor {
    const NEEDS_ATTENTION_AFTER: u32 = 10;
    fn handle(&mut self, err: &str, folder: &std::path::Path, state: &SharedState) {
        self.failures = self.failures.saturating_add(1);
        log(
            folder,
            &format!("Transient failure ({} consecutive): {err}", self.failures),
        );
        if self.failures >= Self::NEEDS_ATTENTION_AFTER {
            self.needs_attention = true;
            if let Ok(mut shared) = state.lock() {
                shared.message = format!("Needs attention — repeated monitoring failures: {err}");
            }
        }
    }
    fn reset(&mut self) {
        self.failures = 0;
    }
}
fn hold_for_discovery<B: Backend>(engine: &mut Engine<B>, inventory_ready: bool) {
    if !inventory_ready && engine.awaiting_resume_detection() {
        // Waiting for the requested inventory is not failed process detection.
        // Preserve the scope for later revalidation, without exposing/using it.
        engine.gameplay.invalidate_offer();
        engine.activity = Activity::DetectionUnavailable;
        engine.message = "Windows resumed; refreshing game discovery before AI control. Saved recovery and any previous gameplay choice are held for revalidation.".into();
    } else {
        engine.gameplay.revoke();
        engine.activity = if inventory_ready {
            Activity::DetectionUnavailable
        } else {
            Activity::Unknown
        };
        engine.message = if inventory_ready {
            "Game discovery has errors; AI control and recovery are held until discovery succeeds"
                .into()
        } else {
            "Discovering installed games — existing recovery is held until discovery finishes"
                .into()
        };
    }
}
fn run(
    mut engine: Engine<OptionalBackend>,
    folder: PathBuf,
    state: SharedState,
    commands: mpsc::Receiver<Action>,
    duration: f64,
    console: bool,
) -> Result<()> {
    log(
        &folder,
        &format!(
            "Watcher started; mode={}; recovery_pending={}; data directory={}",
            engine.config.mode,
            engine.pending(),
            folder.display()
        ),
    );
    let power = state
        .lock()
        .map_err(|_| anyhow::anyhow!("Shared state unavailable"))?
        .power
        .clone();
    let accepted_power = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let progress_state = state.clone();
    let progress_signal = power.clone();
    let progress_generation = accepted_power.clone();
    engine.observe_progress(move |activity| {
        if let Ok(mut shared) = progress_state.lock() {
            if !progress_signal
                .permits(progress_generation.load(std::sync::atomic::Ordering::Acquire))
            {
                shared.activity = Activity::DetectionUnavailable;
                shared.message =
                    "Power state changed; AI control is held for fresh detection.".into();
                return;
            }
            shared.activity = activity;
            if activity.busy() {
                shared.message = activity.progress_message().into();
            }
        }
    });
    let provider_state = state.clone();
    let provider_signal = power.clone();
    let provider_generation = accepted_power.clone();
    engine.observe_providers(move |reports| {
        if let Ok(mut shared) = provider_state.lock() {
            if provider_signal
                .permits(provider_generation.load(std::sync::atomic::Ordering::Acquire))
            {
                shared.provider_statuses = reports.to_vec();
            } else {
                shared.provider_statuses.clear();
            }
        }
    });
    engine.supervise(Default::default(), &folder);
    // Lets programs ask for a pause from the start; discovery may take a while.
    engine.publish_holds(vec![]);
    let mut scanner = Scanner::new(engine.config.clone())?;
    let mut power_generation = 0;
    let guard_power = power.clone();
    let guard_generation = accepted_power.clone();
    engine.observe_power(move || {
        !guard_power.permits(guard_generation.load(std::sync::atomic::Ordering::Acquire))
    });
    let initial_detection = DetectionInput {
        power: power.clone(),
        power_generation: power.snapshot().generation,
        config: engine.config.clone(),
        games: vec![],
        guard_games: recovery_games(&engine, &[]),
        steam_roots: vec![],
        guarded: engine.pending(),
        ready: false,
        ask_approved: vec![],
    };
    let mut native_detection = NativeDetection::new(&engine.config)?;
    let detection_state = state.clone();
    let detection = BackgroundDetection::start(
        initial_detection,
        |input| Duration::from_secs_f64(input.config.poll_seconds),
        move |input| {
            native_detection
                .scan(input)
                .map_err(|error| format!("{error:#}"))
        },
        move |frame| match frame {
            Some(frame) => publish_detection(&detection_state, frame),
            None => publish_detection(&detection_state, &Err("Detection worker stopped".into())),
        },
    )?;
    let mut games = vec![];
    let mut errors = std::collections::BTreeMap::<String, String>::new();
    let (request_tx, request_rx) = mpsc::channel::<(u64, Config, f64, bool, bool)>();
    let (result_tx, result_rx) = mpsc::channel();
    let worker_log = folder.clone();
    let inventory_worker = std::thread::spawn(move || {
        let mut discovery = Discovery::default();
        while let Ok((generation, config, now, force, defer)) = request_rx.recv() {
            let (games, panic_payload) = discovery.recover_refresh(&config, now, force, defer);
            if !panic_payload.is_empty() {
                crate::app::log(
                    &worker_log,
                    &format!("Inventory scan recovered from panic: {panic_payload}"),
                );
            }
            if result_tx
                .send((
                    generation,
                    games,
                    discovery.errors.clone(),
                    discovery.steam_libraries.clone(),
                ))
                .is_err()
            {
                break;
            }
        }
    });
    let start = Instant::now();
    let mut next_inventory = 0.;
    let mut last_status = Value::Null;
    let mut last_log_status = (Activity::Unknown, String::new());
    let mut inventory_pending = false;
    let mut force_requested = false;
    let mut ask_approved = Vec::new();
    let mut generation = 0u64;
    let mut minimum_inventory_generation = 0u64;
    let mut queued = None;
    let mut inventory_ready = false;
    let mut inventory_dirty = false;
    let mut steam_roots = vec![];
    let mut last_candidate = 0;
    let mut monitor = Monitor::default();
    loop {
        let now = start.elapsed().as_secs_f64();
        if duration > 0. && now >= duration {
            break;
        }
        let power_state = power.snapshot();
        if power_state.generation != power_generation {
            ask_approved.clear();
            power_generation = power_state.generation;
            accepted_power.store(power_generation, std::sync::atomic::Ordering::Release);
            engine.resume_detected();
            if power_state.suspended {
                engine.message =
                    "Windows is suspending; AI control held and saved recovery retained.".into();
            }
            scanner = Scanner::new(engine.config.clone())?;
            force_requested = true;
            inventory_ready = false;
            minimum_inventory_generation = generation.saturating_add(1);
            if let Ok(mut shared) = state.lock() {
                shared.detection_ok = false;
                shared.discovery_ready = false;
                shared.restore_offer = None;
                shared.coexistence = false;
                shared.activity = Activity::DetectionUnavailable;
                shared.doctor_report = None;
                shared.message = engine.message.clone();
            }
        }
        let actions = queued.take().into_iter().chain(commands.try_iter());
        let mut quit = false;
        for action in actions {
            if matches!(action, Action::PowerChanged | Action::HoldsChanged) {
                continue;
            }
            if matches!(action, Action::Quit) {
                quit = true;
                break;
            }
            // Honoured wherever it sits in the queue, tracked or not.
            if let Some(games) = action.ask_answer() {
                for game in games {
                    if !detection::approved_ask(game, &ask_approved) {
                        ask_approved.push(game.clone());
                    }
                }
            }
            if let Action::Tracked { id, action } = &action
                && matches!(action.as_ref(), Action::Refresh)
                && let Ok(mut shared) = state.lock()
            {
                shared.commands.bind_refresh(*id, generation + 1);
            }
            if match apply_action_detected(
                action,
                &mut engine,
                &folder,
                &mut scanner,
                &games,
                now,
                &state,
                Some(&detection),
            ) {
                Ok(refresh) => refresh,
                Err(e) => {
                    log(&folder, &format!("Action failed: {e:#}"));
                    if let Ok(mut shared) = state.lock() {
                        shared.verifying = false;
                        shared.message = format!("Needs attention: {e:#}");
                    }
                    false
                }
            } {
                force_requested = true;
            }
        }
        if quit {
            break;
        }
        if power.snapshot().suspended {
            match commands.recv_timeout(Duration::from_secs_f64(engine.config.poll_seconds)) {
                Ok(Action::Quit) => break,
                Ok(action) => queued = Some(action),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }
        let tick = (|| -> Result<()> {
            let mut persistence_error = None;
            let inventory_result = result_rx.try_recv();
            if matches!(inventory_result, Err(mpsc::TryRecvError::Disconnected)) {
                if let Ok(mut shared) = state.lock() {
                    shared
                        .commands
                        .discovery_unavailable("Discovery worker stopped; refresh failed.".into());
                }
                bail!("Discovery worker stopped");
            }
            if let Ok((accepted_generation, updated, updated_errors, roots)) = inventory_result {
                inventory_pending = false;
                if accepted_generation < minimum_inventory_generation {
                    force_requested = true;
                } else {
                    let changed = games != updated;
                    let ollama = ollama_installed();
                    let hermes = hermes_installed(&engine.config);
                    let was_ready = inventory_ready;
                    inventory_ready = true;
                    steam_roots = roots;
                    games = updated;
                    engine.know_games(&games);
                    errors = updated_errors;
                    inventory_pending = false;
                    inventory_dirty = true;
                    // A refresh every 30 seconds is not news unless it changed something.
                    if changed || !was_ready {
                        log(
                            &folder,
                            &format!("Inventory refreshed: {} installed locations", games.len()),
                        );
                    }
                    if let Ok(mut shared) = state.lock() {
                        let error_text = errors
                            .iter()
                            .map(|(name, error)| format!("{name}: {error}"))
                            .collect::<Vec<_>>()
                            .join("; ");
                        shared
                            .commands
                            .accept_inventory(accepted_generation, changed, &error_text);
                        shared.revision += 1;
                        shared.discovery_ready = true;
                        shared.ollama_installed = ollama;
                        shared.hermes_installed = hermes;
                    }
                }
            }
            let guard_games = recovery_games(&engine, &games);
            let guarded_scan =
                engine.pending() || engine.gameplay.active() || engine.paused_by_hand();
            let detection_input = DetectionInput {
                power: power.clone(),
                power_generation,
                config: engine.config.clone(),
                games: games.clone(),
                guard_games: guard_games.clone(),
                steam_roots: steam_roots.clone(),
                guarded: guarded_scan,
                ready: inventory_ready && errors.is_empty(),
                ask_approved: ask_approved.clone(),
            };
            let frame = fresh_detection(&detection, detection_input.clone())?;
            // Answers apply only to the live instances named by the UI click.
            if frame.evidence.is_some() {
                ask_approved.retain(|game| {
                    engine.config.asks(&game.path) && detection::approved_ask(game, &frame.all)
                });
            } else {
                ask_approved.clear();
            }
            let suggestion = frame.suggestion.clone();
            let ask_prompt = frame.asking.clone();
            let new_candidate = frame.candidate != last_candidate;
            last_candidate = frame.candidate;
            force_requested |= new_candidate;
            let pausing = frame.pausing().to_vec();
            let all_active = frame.all;
            let active = frame.active;
            let gaming = !pausing.is_empty();
            let mut evidence = frame.evidence;
            if !inventory_pending && (force_requested || now >= next_inventory) {
                generation = generation
                    .checked_add(1)
                    .context("Discovery generation exhausted")?;
                if request_tx
                    .send((
                        generation,
                        engine.config.clone(),
                        now,
                        force_requested,
                        gaming || new_candidate,
                    ))
                    .is_err()
                {
                    if let Ok(mut shared) = state.lock() {
                        shared.commands.discovery_unavailable(
                            "Discovery worker unavailable; refresh failed.".into(),
                        );
                    }
                    bail!("Discovery worker unavailable");
                }
                inventory_pending = true;
                force_requested = false;
                next_inventory = now + engine.config.discovery_seconds;
            }
            let records = guard_games
                .iter()
                .filter(|g| {
                    all_active
                        .iter()
                        .any(|a| crate::discovery::same_path(&a.path, &g.path))
                })
                .cloned()
                .collect();
            engine.remember_games(records)?;
            engine.lm_closed = !frame.lm_running;
            engine.seen = crate::engine::Seen {
                lm: frame.lm_running,
                ollama: frame.ollama_running,
                listening: frame.basalt_listening.clone(),
            };
            if inventory_ready && errors.is_empty() {
                let mut guard_input = detection_input.clone();
                guard_input.guarded = true;
                engine.step_games(evidence.clone(), now, &mut || {
                    evidence = fresh_detection(&detection, guard_input.clone())
                        .ok()
                        .and_then(|frame| frame.evidence);
                    evidence.clone()
                });
            } else {
                hold_for_discovery(&mut engine, inventory_ready);
            }
            engine.run_servers(!ask_prompt.is_empty(), &mut || {
                let mut guard_input = detection_input.clone();
                guard_input.guarded = true;
                fresh_detection(&detection, guard_input)
                    .ok()
                    .and_then(|frame| frame.evidence)
            });
            let servers = engine.server_statuses();
            let server_notices = engine.take_server_notices();
            if engine.awaiting_resume_detection() {
                engine.gameplay.invalidate_offer();
            } else {
                engine.gameplay.refresh_offer(
                    evidence.as_ref(),
                    engine.pending()
                        && engine.config.mode == "active"
                        && !engine.disabled
                        && !engine.activity.busy(),
                );
            }
            if inventory_ready
                && errors.is_empty()
                && evidence.as_ref().is_some_and(GameEvidence::reliable)
                && !engine.pending()
                && !gaming
                && !engine.gameplay.active()
                && engine.config.automation_enabled
                && engine.config.mode != "observe"
                && engine.config.lm_enabled()
                && !engine.lm_missing
                && !frame.lm_running
            {
                // A closed AI app is nothing to pause, not a problem to flag.
                engine.message = if engine.config.ollama_enabled() {
                    "Watching games; LM Studio is not open".into()
                } else {
                    "Watching games; LM Studio is not open, so there is nothing to pause".into()
                };
            }
            if !ask_prompt.is_empty()
                && !gaming
                && !engine.pending()
                && !engine.paused_by_hand()
                && engine.config.mode != "observe"
            {
                engine.message = format!(
                    "{} is running; AI kept running. Choose Pause AI for this game to free memory.",
                    ask_prompt.join(", ")
                );
            }
            engine.read_server_activity();
            engine.publish_holds(detection::game_names(&pausing));
            for event in engine.take_events() {
                log(&folder, &event);
            }
            let status = status_payload(&engine, &active, games.len(), &errors, frame.inaccessible);
            if let Ok(mut shared) = state.lock() {
                shared.restore_offer = engine.gameplay.offer();
                shared.lm_loadout_offer = engine.lm_loadout_offer();
                shared.coexistence =
                    engine.gameplay.active() && !engine.awaiting_resume_detection();
                if let Some(feedback) = &mut shared.restore_feedback
                    && feedback.tracking_recovery
                {
                    if !engine.pending() {
                        feedback.restoration = "AI restoration completed and verified.".into();
                        feedback.tracking_recovery = false;
                    } else if !engine.gameplay.active() {
                        feedback.restoration =
                            "Gameplay approval ended; recovery retained under normal game guards."
                                .into();
                    } else if engine.activity == Activity::PartialFailure {
                        feedback.restoration = restore_failed(&engine.last_error);
                    }
                }
                shared.activity = engine.activity;
                shared.message = engine.message.clone();
                shared.disabled = engine.disabled;
                shared.manual_pause = engine.paused_by_hand();
                shared.updating = engine.updating();
                shared.external_holds = engine.holds().names();
                shared.pause_completions = engine.pause_completions;
                shared.restore_completions = engine.restore_completions;
                shared.provider_statuses = engine.provider_statuses.clone();
                shared.lm_missing = engine.lm_missing;
                shared.freed_bytes = engine.freed_bytes;
                shared.ask_prompt = ask_prompt.clone();
                shared.suggestion = suggestion.clone();
                shared.servers = servers;
                shared.server_notices.extend(server_notices);
                // Nobody collects them without a tray icon.
                let excess = shared.server_notices.len().saturating_sub(MAX_NOTICES);
                shared.server_notices.drain(..excess);
                shared.pending = engine.pending();
                shared.active_mode = engine.config.mode == "active";
                shared.config = engine.config.clone();
                shared.games = games.clone();
                shared.discovery_errors = errors.clone();
                shared.commands.observe_engine(
                    engine.pause_verified(),
                    engine.stopped_for_update(),
                    engine.pending(),
                    engine.failure(),
                    &engine.message,
                );
            }
            if inventory_dirty {
                match write_json(&folder.join("inventory.json"), &games) {
                    Ok(()) => inventory_dirty = false,
                    Err(e) => persistence_error = Some(e),
                }
            }
            if status != last_status {
                if let Err(e) = write_json(&folder.join("status.json"), &status) {
                    persistence_error = Some(e);
                } else {
                    last_status = status;
                }
                if logging::status_changed(&last_log_status, engine.activity, &engine.message) {
                    log(&folder, &engine.message);
                }
                last_log_status = (engine.activity, engine.message.clone());
                if console {
                    println!("{}", engine.message);
                }
            }
            if let Some(error) = persistence_error {
                return Err(error);
            }

            Ok(())
        })();
        match tick {
            Ok(()) => {
                monitor.reset();
                if monitor.needs_attention {
                    monitor.needs_attention = false;
                    if let Ok(mut shared) = state.lock() {
                        shared.message = "Recovered — monitoring resumed".into();
                    }
                    log(
                        &folder,
                        "Recovered from transient failures — monitoring resumed",
                    );
                }
            }
            Err(err) => {
                ask_approved.clear();
                engine.gameplay.revoke();
                engine.activity = Activity::DetectionUnavailable;
                engine.publish_holds(vec![]);
                if let Ok(mut shared) = state.lock() {
                    shared.activity = Activity::DetectionUnavailable;
                    shared.detection_ok = false;
                    shared.coexistence = false;
                    shared.restore_offer = None;
                    shared.message = "Game detection or state persistence failed; AI control is held until a successful tick.".into();
                }
                let msg = format!("{err:#}");
                monitor.handle(&msg, &folder, &state);
            }
        }
        match commands.recv_timeout(Duration::from_secs_f64(engine.config.poll_seconds)) {
            Ok(Action::Quit) => break,
            Ok(action) => queued = Some(action),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if duration == 0. {
                    break;
                }
            }
        }
    }
    drop(request_tx);
    let _ = inventory_worker.join();
    Ok(())
}
/// Build the `status.json` snapshot published to the data directory.
/// Existing top-level keys are a stable contract read by external supervisors
/// and tooling; additive fields must never leak paths, tokens, or command lines.
pub(crate) fn status_payload<B: crate::lmstudio::Backend>(
    engine: &Engine<B>,
    active_games: &[crate::processes::ActiveGame],
    installed_locations: usize,
    discovery_errors: &std::collections::BTreeMap<String, String>,
    inaccessible_processes: usize,
) -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "implementation": "Rust",
        "mode": engine.config.mode,
        "automation_enabled": engine.config.automation_enabled,
        "message": engine.message,
        "active_games": active_games,
        "installed_locations": installed_locations,
        "detection_disabled": engine.disabled,
        "manual_pause": engine.manual_pause,
        "stopped_for_update": engine.stopped_for_update(),
        "external_holds": engine.holds().names(),
        "hold_interface": engine.holds().address().map(|pipe| json!({
            "version": crate::shared_hold::VERSION, "pipe": pipe})),
        "last_error": engine.last_error,
        "discovery_errors": discovery_errors,
        "inaccessible_processes": inaccessible_processes,
        "recovery_pending": engine.pending(),
        "pending_providers": engine.pending_providers(),
        "provider_outcomes": engine.provider_statuses,
    })
}

/// Install a global panic hook (P0-3): any panic on any thread is appended to
/// the app log with its message and location, then the previous hook is run so
/// the default behavior (and any debugger output) is preserved. Best-effort:
/// the log write itself can never panic.
pub fn install_panic_hook(folder: &std::path::Path) {
    // The hook is 'static, so it must own the path rather than borrow it.
    let owned = folder.to_path_buf();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic payload".into()
        };
        log(&owned, &format!("PANIC in {}: {payload}", location));
        previous(info);
    }));
}
static LOG_ERROR: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);
pub(crate) fn log_error(folder: &std::path::Path) -> Option<String> {
    LOG_ERROR.lock().ok().and_then(|error| {
        error
            .as_ref()
            .filter(|(path, _)| path == folder)
            .map(|(_, error)| error.clone())
    })
}
pub fn log(folder: &std::path::Path, message: &str) {
    let result = write_log(folder, message);
    if let Ok(mut error) = LOG_ERROR.lock() {
        match result {
            Err(failure) => {
                *error = Some((
                    folder.to_path_buf(),
                    format!("Worker log could not be written: {failure}"),
                ))
            }
            Ok(()) if error.as_ref().is_some_and(|(path, _)| path == folder) => *error = None,
            Ok(()) => (),
        }
    }
}
fn write_log(folder: &std::path::Path, message: &str) -> std::io::Result<()> {
    logging::write(folder, message, &local_timestamp())
}
pub(crate) fn worker_log_path(folder: &std::path::Path) -> std::io::Result<PathBuf> {
    logging::latest(folder)
}
/// Local wall-clock time for log lines, as `2026-10-06 21:44:07`.
fn local_timestamp() -> String {
    let mut now = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut now);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

#[cfg(test)]
mod tests;
