//! Kind-checked dispatch of independent adapter runtimes.
use crate::{
    config::{Config, normalized_endpoint},
    coordinator::{Outcome, Planned, Runtime},
    discovery::Game,
    lm_session::{LMRuntime, Work as LMWork},
    lmstudio::Backend,
    provider::{Guarantee, Kind},
    recovery::{Binding, Entry, Intent, Payload},
};
use anyhow::{Result, bail};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(
    tag = "kind",
    content = "snapshot",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum Routed<L, O> {
    LMStudio(L),
    Ollama(O),
}
/// The two-way router carries LM Studio and Ollama; `Providers` handles the
/// process provider itself and never passes it down.
const UNROUTED: &str = "Process provider is not routed here; recovery retained";
pub struct Work<L, O> {
    binding: Binding,
    operation: Routed<L, O>,
}
#[derive(Clone)]
pub struct Router<L, O> {
    pub lm: L,
    pub ollama: O,
}
fn lm_entry<L: Clone, O>(entry: &Entry<Routed<L, O>>) -> Result<Entry<L>> {
    match &entry.payload {
        Routed::LMStudio(payload) if entry.binding.kind == Kind::LMStudio => Ok(Entry {
            binding: entry.binding.clone(),
            payload: payload.clone(),
            restore_complete: entry.restore_complete,
        }),
        _ => bail!("Provider kind/payload mismatch; recovery retained"),
    }
}
fn ollama_entry<L, O: Clone>(entry: &Entry<Routed<L, O>>) -> Result<Entry<O>> {
    match &entry.payload {
        Routed::Ollama(payload) if entry.binding.kind == Kind::Ollama => Ok(Entry {
            binding: entry.binding.clone(),
            payload: payload.clone(),
            restore_complete: entry.restore_complete,
        }),
        _ => bail!("Provider kind/payload mismatch; recovery retained"),
    }
}
impl<L: Runtime, O: Runtime> Runtime for Router<L, O> {
    type Payload = Routed<L::Payload, O::Payload>;
    type Work = Work<L::Work, O::Work>;
    fn capture(&mut self, binding: &Binding, games: &[Game]) -> Result<Entry<Self::Payload>> {
        Ok(match binding.kind {
            Kind::LMStudio => {
                let entry = self.lm.capture(binding, games)?;
                Entry {
                    binding: entry.binding,
                    payload: Routed::LMStudio(entry.payload),
                    restore_complete: entry.restore_complete,
                }
            }
            Kind::Ollama => {
                let entry = self.ollama.capture(binding, games)?;
                Entry {
                    binding: entry.binding,
                    payload: Routed::Ollama(entry.payload),
                    restore_complete: entry.restore_complete,
                }
            }
            Kind::Process | Kind::Hermes | Kind::Custom => bail!("{UNROUTED}"),
        })
    }
    fn validate(&self, entry: &Entry<Self::Payload>, games: &[Game]) -> Result<()> {
        match entry.binding.kind {
            Kind::LMStudio => self.lm.validate(&lm_entry(entry)?, games),
            Kind::Ollama => self.ollama.validate(&ollama_entry(entry)?, games),
            Kind::Process | Kind::Hermes | Kind::Custom => bail!("{UNROUTED}"),
        }
    }
    fn validate_transition(&self, original: &Self::Payload, updated: &Self::Payload) -> Result<()> {
        match (original, updated) {
            (Routed::LMStudio(original), Routed::LMStudio(updated)) => {
                self.lm.validate_transition(original, updated)
            }
            (Routed::Ollama(original), Routed::Ollama(updated)) => {
                self.ollama.validate_transition(original, updated)
            }
            _ => bail!("Provider payload reassignment refused; recovery retained"),
        }
    }
    fn remember_games(&self, payload: &mut Self::Payload, games: &[Game]) {
        match payload {
            Routed::LMStudio(payload) => self.lm.remember_games(payload, games),
            Routed::Ollama(payload) => self.ollama.remember_games(payload, games),
        }
    }
    fn begin(&self, payload: &mut Self::Payload, intent: Intent) -> Result<()> {
        match payload {
            Routed::LMStudio(payload) => self.lm.begin(payload, intent),
            Routed::Ollama(payload) => self.ollama.begin(payload, intent),
        }
    }
    fn complete(&self, payload: &Self::Payload, intent: Intent) -> bool {
        match payload {
            Routed::LMStudio(payload) => self.lm.complete(payload, intent),
            Routed::Ollama(payload) => self.ollama.complete(payload, intent),
        }
    }
    fn can_continue(&self, entry: &Entry<Self::Payload>, intent: Intent) -> bool {
        match entry.binding.kind {
            Kind::LMStudio => {
                lm_entry(entry).is_ok_and(|entry| self.lm.can_continue(&entry, intent))
            }
            Kind::Ollama => {
                ollama_entry(entry).is_ok_and(|entry| self.ollama.can_continue(&entry, intent))
            }
            Kind::Process | Kind::Hermes | Kind::Custom => false,
        }
    }
    fn retry(&self, binding: &Binding) {
        match binding.kind {
            Kind::LMStudio => self.lm.retry(binding),
            Kind::Ollama => self.ollama.retry(binding),
            Kind::Process | Kind::Hermes | Kind::Custom => (),
        }
    }
    fn note(&self, payload: &Self::Payload) -> String {
        match payload {
            Routed::LMStudio(payload) => self.lm.note(payload),
            Routed::Ollama(payload) => self.ollama.note(payload),
        }
    }
    fn plan(
        &mut self,
        entry: &Entry<Self::Payload>,
        intent: Intent,
    ) -> Result<Planned<Self::Payload, Self::Work>> {
        let (checkpoint, operation) = match entry.binding.kind {
            Kind::LMStudio => {
                let planned = self.lm.plan(&lm_entry(entry)?, intent)?;
                (
                    Routed::LMStudio(planned.checkpoint),
                    Routed::LMStudio(planned.work),
                )
            }
            Kind::Ollama => {
                let planned = self.ollama.plan(&ollama_entry(entry)?, intent)?;
                (
                    Routed::Ollama(planned.checkpoint),
                    Routed::Ollama(planned.work),
                )
            }
            Kind::Process | Kind::Hermes | Kind::Custom => bail!("{UNROUTED}"),
        };
        Ok(Planned {
            checkpoint,
            work: Work {
                binding: entry.binding.clone(),
                operation,
            },
        })
    }
    fn execute(&mut self, binding: &Binding, work: Self::Work) -> Result<Outcome<Self::Payload>> {
        // Never execute a queued unit against another entry, even of the same kind.
        if serde_json::to_value(binding)? != serde_json::to_value(&work.binding)? {
            bail!("Planned provider binding changed; control refused and recovery retained");
        }
        Ok(match (binding.kind, work.operation) {
            (Kind::LMStudio, Routed::LMStudio(work)) => {
                let outcome = self.lm.execute(binding, work)?;
                Outcome {
                    payload: Routed::LMStudio(outcome.payload),
                    restore_complete: outcome.restore_complete,
                }
            }
            (Kind::Ollama, Routed::Ollama(work)) => {
                let outcome = self.ollama.execute(binding, work)?;
                Outcome {
                    payload: Routed::Ollama(outcome.payload),
                    restore_complete: outcome.restore_complete,
                }
            }
            _ => bail!("Provider work kind mismatch; control refused"),
        })
    }
}

/// Loopback transport with a control claim retained by the engine-owned adapter.
pub struct ClaimedHttp {
    desktop: bool,
    http: crate::ollama_session::Http,
    binding: Binding,
    claims: crate::ownership::SharedClaims,
}
impl ClaimedHttp {
    fn claim(&self) -> Result<()> {
        let mut claims = self
            .claims
            .lock()
            .map_err(|_| anyhow::anyhow!("Ollama ownership lock failed"))?;
        if self.desktop {
            claims.claim_ollama_desktop(&self.binding.id, &[&self.binding.endpoint])
        } else {
            claims.claim(&self.binding.id, Kind::Ollama, &[&self.binding.endpoint])
        }
    }
}
impl crate::ollama_session::Transport for ClaimedHttp {
    fn request(&mut self, path: &str, body: Option<serde_json::Value>) -> Result<Vec<u8>> {
        if path == "/api/generate" {
            self.claim()?;
        }
        crate::ollama_session::Transport::request(&mut self.http, path, body)
    }
}
#[derive(Default)]
pub struct OllamaRuntime {
    adapter: Option<crate::ollama_session::Adapter<ClaimedHttp>>,
    active: bool,
    error: String,
}
impl Runtime for OllamaRuntime {
    type Payload = crate::ollama_session::Snapshot;
    type Work = crate::ollama_session::Work;
    fn capture(&mut self, binding: &Binding, games: &[Game]) -> Result<Entry<Self::Payload>> {
        let adapter = self
            .adapter
            .as_mut()
            .filter(|_| self.active)
            .ok_or_else(|| anyhow::anyhow!("Ollama runtime unavailable: {}", self.error))?;
        adapter.transport.claim()?;
        adapter.capture(binding, games)
    }
    fn validate(&self, entry: &Entry<Self::Payload>, games: &[Game]) -> Result<()> {
        if !entry.restore_complete
            && let Some(adapter) = &self.adapter
        {
            return adapter.validate(entry, games);
        }
        crate::recovery::Journal {
            schema: 3,
            session: crate::recovery::Session {
                games: games.to_vec(),
                intent: if entry.restore_complete {
                    Intent::Restore
                } else {
                    Intent::Reconcile
                },
            },
            providers: vec![Entry {
                binding: entry.binding.clone(),
                payload: Payload::Ollama(entry.payload.clone()),
                restore_complete: entry.restore_complete,
            }],
        }
        .validate()
    }
    fn validate_transition(&self, old: &Self::Payload, new: &Self::Payload) -> Result<()> {
        old.validate_transition(new)
    }
    fn begin(&self, payload: &mut Self::Payload, _: Intent) -> Result<()> {
        payload.begin();
        Ok(())
    }
    fn complete(&self, payload: &Self::Payload, intent: Intent) -> bool {
        intent == Intent::Pause && payload.pause_complete
    }
    fn retry(&self, binding: &Binding) {
        if let Some(adapter) = &self.adapter {
            adapter.retry(binding);
        }
    }
    fn note(&self, payload: &Self::Payload) -> String {
        payload.note()
    }
    fn plan(
        &mut self,
        entry: &Entry<Self::Payload>,
        intent: Intent,
    ) -> Result<Planned<Self::Payload, Self::Work>> {
        if entry.payload.desktop.is_some()
            && let Some(adapter) = &mut self.adapter
        {
            adapter.transport.desktop = true;
            adapter.transport.claim()?;
        }
        self.adapter
            .as_mut()
            .filter(|_| self.active)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Ollama runtime unavailable: {}; recovery retained",
                    self.error
                )
            })?
            .plan(entry, intent)
    }
    fn execute(&mut self, binding: &Binding, work: Self::Work) -> Result<Outcome<Self::Payload>> {
        self.adapter
            .as_mut()
            .filter(|_| self.active)
            .ok_or_else(|| anyhow::anyhow!("Ollama runtime unavailable; recovery retained"))?
            .execute(binding, work)
    }
}
pub struct OllamaRef<'a>(&'a mut OllamaRuntime);
impl Runtime for OllamaRef<'_> {
    type Payload = crate::ollama_session::Snapshot;
    type Work = crate::ollama_session::Work;
    fn capture(&mut self, binding: &Binding, games: &[Game]) -> Result<Entry<Self::Payload>> {
        self.0.capture(binding, games)
    }
    fn validate(&self, entry: &Entry<Self::Payload>, games: &[Game]) -> Result<()> {
        self.0.validate(entry, games)
    }
    fn validate_transition(&self, old: &Self::Payload, new: &Self::Payload) -> Result<()> {
        self.0.validate_transition(old, new)
    }
    fn begin(&self, payload: &mut Self::Payload, intent: Intent) -> Result<()> {
        self.0.begin(payload, intent)
    }
    fn complete(&self, payload: &Self::Payload, intent: Intent) -> bool {
        self.0.complete(payload, intent)
    }
    fn retry(&self, binding: &Binding) {
        self.0.retry(binding);
    }
    fn note(&self, payload: &Self::Payload) -> String {
        self.0.note(payload)
    }
    fn plan(
        &mut self,
        entry: &Entry<Self::Payload>,
        intent: Intent,
    ) -> Result<Planned<Self::Payload, Self::Work>> {
        self.0.plan(entry, intent)
    }
    fn execute(&mut self, binding: &Binding, work: Self::Work) -> Result<Outcome<Self::Payload>> {
        self.0.execute(binding, work)
    }
}
/// Engine-owned process adapter, kept across ticks like the Ollama runtime.
#[derive(Default)]
pub struct ProcessRuntime {
    adapter: Option<crate::process_session::Adapter<crate::process_session::Windows>>,
    active: bool,
    claims: Option<crate::ownership::SharedClaims>,
}
impl ProcessRuntime {
    pub fn set_claims(&mut self, claims: crate::ownership::SharedClaims) {
        self.claims = Some(claims);
    }
    fn configure(&mut self, config: &Config) {
        let configured = config.providers.iter().find_map(|provider| match provider {
            crate::config::Provider::Process { id, apps, .. } if provider.enabled() => {
                Some((id, apps))
            }
            _ => None,
        });
        self.active = config.mode == "active" && configured.is_some();
        if self.adapter.is_none()
            && let Some((id, apps)) = configured
        {
            self.adapter = crate::process_session::Adapter::new(
                crate::process_session::Windows,
                process_binding(id),
                apps.clone(),
            )
            .ok()
            .map(|adapter| match &self.claims {
                Some(claims) => adapter.with_claims(claims.clone()),
                None => adapter,
            });
        }
    }
    fn adapter(
        &mut self,
    ) -> Result<&mut crate::process_session::Adapter<crate::process_session::Windows>> {
        self.adapter
            .as_mut()
            .filter(|_| self.active)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Other AI apps are turned off or observation is active; recovery retained"
                )
            })
    }
}
fn process_binding(id: &str) -> Binding {
    Binding {
        id: id.into(),
        kind: Kind::Process,
        endpoint: crate::process_session::ROUTE.into(),
        configured_endpoint: crate::process_session::ROUTE.into(),
        payload_version: 1,
        guarantee: Guarantee::ProcessRelaunch,
    }
}
fn process_entry(entry: &Entry<Payload>) -> Result<Entry<crate::process_session::Snapshot>> {
    match &entry.payload {
        Payload::Process(snapshot) if entry.binding.kind == Kind::Process => Ok(Entry {
            binding: entry.binding.clone(),
            payload: snapshot.clone(),
            restore_complete: entry.restore_complete,
        }),
        _ => bail!("Provider kind/payload mismatch; recovery retained"),
    }
}
pub enum ProviderWork {
    Routed(Work<LMWork, crate::ollama_session::Work>),
    Process(crate::process_session::Work),
    Hermes(crate::hermes_session::Work),
    Custom(crate::custom_engine::Work),
    Hold(crate::custom_engine::HoldWork),
}

struct SharedClaimBoundary {
    claims: crate::ownership::SharedClaims,
}
impl crate::custom_engine::ClaimBoundary for SharedClaimBoundary {
    fn claim(
        &self,
        binding: &Binding,
        profile: &crate::custom_engine::CustomProfile,
    ) -> Result<()> {
        let endpoint = profile.endpoint.as_ref().map(|e| e.address.as_str());
        let endpoints: Vec<&str> = endpoint.into_iter().collect();
        // An API hold controls an address, not an executable.
        let exe_paths = if profile.holds_through_api() {
            vec![]
        } else {
            vec![profile.target_exe.as_str()]
        };
        let mut guard = self
            .claims
            .lock()
            .map_err(|_| anyhow::anyhow!("Provider ownership lock is poisoned; control refused"))?;
        guard.claim_targets(&binding.id, Kind::Custom, &endpoints, &exe_paths)
    }
}

/// Engine-owned map of custom-engine adapters, keyed by stable provider ID.
/// Production adapters receive shared cross-process executable & endpoint
/// claims when wired; without claims, they fail closed via [`RefuseClaims`].
#[derive(Default)]
pub struct CustomRuntime {
    adapters: std::collections::BTreeMap<
        String,
        crate::custom_engine::Adapter<crate::custom_engine::WindowsEngineOs>,
    >,
    /// Engines held through their own API. These adapters cannot reach any
    /// process control.
    holds: std::collections::BTreeMap<String, crate::custom_engine::HoldAdapter>,
    errors: std::collections::BTreeMap<String, String>,
    active: std::collections::BTreeSet<String>,
    claims: Option<crate::ownership::SharedClaims>,
    updated: bool,
}
impl CustomRuntime {
    /// The user stopped AI for updates, so a program may have been replaced.
    pub fn accept_updates(&mut self, accept: bool) {
        self.updated = accept;
    }
    pub fn set_claims(&mut self, claims: crate::ownership::SharedClaims) {
        self.claims = Some(claims);
    }
    pub fn clear_except(&mut self, pending_ids: &std::collections::BTreeSet<String>) {
        self.adapters.retain(|id, _| pending_ids.contains(id));
        self.holds.retain(|id, _| pending_ids.contains(id));
        self.errors.retain(|id, _| pending_ids.contains(id));
        self.active.retain(|id| pending_ids.contains(id));
    }
    fn configure(&mut self, config: &Config) {
        self.active.clear();
        for provider in &config.providers {
            let crate::config::Provider::Custom {
                id,
                enabled,
                profile,
            } = provider
            else {
                continue;
            };
            if config.mode != "active" || !enabled {
                self.errors.insert(
                    id.clone(),
                    "Custom engine is disabled or observation is active; recovery retained".into(),
                );
                continue;
            }
            self.active.insert(id.clone());
            if let Some(hold) = self.holds.get_mut(id) {
                match hold.reconfigure(profile) {
                    Ok(()) => self.errors.remove(id),
                    Err(error) => self.errors.insert(id.clone(), format!("{error:#}")),
                };
            } else if !self.adapters.contains_key(id) {
                let claims: Box<dyn crate::custom_engine::ClaimBoundary> = match &self.claims {
                    Some(shared) => Box::new(SharedClaimBoundary {
                        claims: shared.clone(),
                    }),
                    None => Box::new(crate::custom_engine::RefuseClaims),
                };
                if profile.holds_through_api() {
                    match crate::custom_engine::HoldAdapter::new(
                        crate::custom_engine::hold_binding(id),
                        (**profile).clone(),
                        claims,
                    ) {
                        Ok(hold) => {
                            self.errors.remove(id);
                            self.holds.insert(id.clone(), hold);
                        }
                        Err(error) => {
                            self.errors.insert(id.clone(), format!("{error:#}"));
                        }
                    }
                    continue;
                }
                let created = profile.validate_enabled().and_then(|()| {
                    crate::custom_engine::Adapter::new(
                        crate::custom_engine::WindowsEngineOs,
                        crate::custom_engine::binding(id),
                        (**profile).clone(),
                        claims,
                    )
                });
                match created {
                    Ok(adapter) => {
                        self.errors.remove(id);
                        self.adapters.insert(id.clone(), adapter);
                    }
                    Err(error) => {
                        self.errors.insert(id.clone(), format!("{error:#}"));
                    }
                }
            }
        }
    }
    fn usable(&self, id: &str) -> Result<()> {
        if !self.active.contains(id) {
            let reason =
                self.errors.get(id).map(String::as_str).unwrap_or(
                    "Custom engine is disabled or observation is active; recovery retained",
                );
            bail!("{reason}");
        }
        if let Some(error) = self.errors.get(id) {
            bail!("Custom engine control unavailable: {error}");
        }
        Ok(())
    }
    fn hold(&mut self, id: &str) -> Result<&mut crate::custom_engine::HoldAdapter> {
        self.usable(id)?;
        self.holds
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("This engine is not set to API hold; recovery retained"))
    }
    /// Check one completed API hold between units. A returned payload must be
    /// persisted before control continues.
    pub fn watch(
        &mut self,
        snapshot: &crate::custom_engine::HoldSnapshot,
    ) -> Option<crate::custom_engine::HoldSnapshot> {
        self.hold(&snapshot.provider_id).ok()?.watch(snapshot)
    }
    pub fn note(&self, snapshot: &crate::custom_engine::HoldSnapshot) -> String {
        self.holds
            .get(&snapshot.provider_id)
            .map_or_else(|| snapshot.note(), |hold| hold.note(snapshot))
    }
    /// Protection gaps reported by the holds since the last call. A server
    /// stopped for updates is gone because the user asked for it.
    pub fn take_events(&mut self) -> Vec<String> {
        let updated = self.updated;
        self.holds
            .values_mut()
            .flat_map(|hold| hold.take_events())
            .filter(|_| !updated)
            .collect()
    }
    fn adapter(
        &mut self,
        id: &str,
    ) -> Result<&mut crate::custom_engine::Adapter<crate::custom_engine::WindowsEngineOs>> {
        self.usable(id)?;
        let adapter = self.adapters.get_mut(id).ok_or_else(|| {
            anyhow::anyhow!("Custom engine adapter is not configured; recovery retained")
        })?;
        adapter.accept_updates(self.updated);
        Ok(adapter)
    }
}
fn custom_entry(entry: &Entry<Payload>) -> Result<Entry<crate::custom_engine::Snapshot>> {
    match &entry.payload {
        Payload::Custom(snapshot) if entry.binding.kind == Kind::Custom => Ok(Entry {
            binding: entry.binding.clone(),
            payload: snapshot.clone(),
            restore_complete: entry.restore_complete,
        }),
        _ => bail!("Custom engine kind/payload mismatch; recovery retained"),
    }
}
fn hold_entry(entry: &Entry<Payload>) -> Result<Entry<crate::custom_engine::HoldSnapshot>> {
    match &entry.payload {
        Payload::Basalt(snapshot) if entry.binding.kind == Kind::Custom => Ok(Entry {
            binding: entry.binding.clone(),
            payload: snapshot.clone(),
            restore_complete: entry.restore_complete,
        }),
        _ => bail!("Custom engine kind/payload mismatch; recovery retained"),
    }
}
#[derive(Default)]
pub struct HermesRuntime {
    adapter: Option<crate::hermes_session::Adapter<crate::hermes::Local>>,
    active: bool,
    error: String,
    updated: bool,
}
impl HermesRuntime {
    /// The user stopped AI for updates, so the engine may have been replaced.
    pub fn accept_updates(&mut self, accept: bool) {
        self.updated = accept;
    }
    /// Let go of the engine and model files kept locked during a pause.
    pub fn release_files(&mut self) {
        if let Some(adapter) = &mut self.adapter {
            adapter.backend.release_files();
        }
    }
    fn configure(&mut self, config: &Config) {
        let configured = config
            .providers
            .iter()
            .find(|p| p.kind() == Kind::Hermes && p.enabled());
        self.active = config.mode == "active" && configured.is_some();
        if !self.active {
            self.error = "Hermes is disabled or observation is active; recovery retained".into();
        } else if self.adapter.is_none()
            && let Some(crate::config::Provider::Hermes { id, home, .. }) = configured
        {
            let created = crate::hermes::Local::new(home, id).and_then(|mut backend| {
                backend.exclude_apps(
                    config
                        .providers
                        .iter()
                        .filter(|p| p.enabled())
                        .flat_map(|p| match p {
                            crate::config::Provider::Process { apps, .. } => {
                                apps.iter().map(|a| a.path.clone()).collect::<Vec<_>>()
                            }
                            crate::config::Provider::Custom { profile, .. }
                                if !profile.holds_through_api() =>
                            {
                                vec![profile.target_exe.clone()]
                            }
                            _ => Vec::new(),
                        })
                        .collect(),
                );
                crate::hermes_session::Adapter::new(backend, crate::hermes_session::binding(id))
            });
            match created {
                Ok(adapter) => self.adapter = Some(adapter),
                Err(e) => self.error = format!("{e:#}"),
            }
        }
    }
    fn adapter(&mut self) -> Result<&mut crate::hermes_session::Adapter<crate::hermes::Local>> {
        if !self.active {
            bail!("{}", self.error);
        }
        let adapter = self
            .adapter
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Hermes control unavailable: {}", self.error))?;
        adapter.backend.accept_updates(self.updated);
        Ok(adapter)
    }
}
fn hermes_entry(entry: &Entry<Payload>) -> Result<Entry<crate::hermes_session::Snapshot>> {
    match &entry.payload {
        Payload::Hermes(snapshot) if entry.binding.kind == Kind::Hermes => Ok(Entry {
            binding: entry.binding.clone(),
            payload: snapshot.clone(),
            restore_complete: entry.restore_complete,
        }),
        _ => bail!("Hermes provider kind/payload mismatch; recovery retained"),
    }
}
pub struct Providers<'a, B: Backend> {
    pub router: Router<LMRuntime<B>, OllamaRef<'a>>,
    processes: &'a mut ProcessRuntime,
    hermes: &'a mut HermesRuntime,
    custom: &'a mut CustomRuntime,
}
impl<'a, B: Backend> Providers<'a, B> {
    pub fn with_progress(mut self, progress: crate::lm_session::Progress) -> Self {
        self.router.lm = self.router.lm.with_progress(progress);
        self
    }
    pub fn new(
        backend: B,
        config: Config,
        verify_raw: bool,
        ollama: &'a mut OllamaRuntime,
        processes: &'a mut ProcessRuntime,
        hermes: &'a mut HermesRuntime,
        custom: &'a mut CustomRuntime,
    ) -> Self {
        ollama.configure(&config);
        processes.configure(&config);
        hermes.configure(&config);
        custom.configure(&config);
        Self {
            router: Router {
                lm: LMRuntime::new(backend, config, verify_raw),
                ollama: OllamaRef(ollama),
            },
            processes,
            hermes,
            custom,
        }
    }
}
impl OllamaRuntime {
    pub fn captured_bytes(&self) -> u64 {
        self.adapter
            .as_ref()
            .map_or(0, |adapter| adapter.captured_bytes)
    }
    fn configure(&mut self, config: &Config) {
        let configured = config
            .providers
            .iter()
            .find(|provider| provider.kind() == Kind::Ollama && provider.enabled());
        self.active = config.mode == "active" && configured.is_some();
        if !self.active {
            // Pending recovery retains its original clock and endpoint ownership.
            // Engine settings replacement releases this only with no obligations.
            self.error = "provider is disabled or observation is active".into();
        } else if self.adapter.is_none() {
            let provider = configured.unwrap();
            let created = (|| -> Result<_> {
                let endpoint = normalized_endpoint(provider.endpoint())?;
                let binding = Binding {
                    id: provider.id().into(),
                    kind: Kind::Ollama,
                    endpoint: endpoint.clone(),
                    configured_endpoint: endpoint.clone(),
                    payload_version: 1,
                    guarantee: Guarantee::SupportedFields,
                };
                let transport = ClaimedHttp {
                    desktop: matches!(
                        provider,
                        crate::config::Provider::Ollama {
                            prevent_reload: true,
                            ..
                        }
                    ),
                    http: crate::ollama_session::Http::new(&endpoint)?,
                    binding: binding.clone(),
                    claims: Default::default(),
                };
                let mut adapter = crate::ollama_session::Adapter::new(
                    transport,
                    crate::ollama_session::SystemClock::default(),
                    binding,
                )?;
                adapter.prevent_reload(matches!(
                    provider,
                    crate::config::Provider::Ollama {
                        prevent_reload: true,
                        ..
                    }
                ));
                Ok(adapter)
            })();
            match created {
                Ok(adapter) => self.adapter = Some(adapter),
                Err(error) => self.error = format!("{error:#}"),
            }
        }
    }
}
impl<B: Backend> Providers<'_, B> {
    pub fn bindings(&self) -> Result<Vec<Binding>> {
        if self.hermes.active
            && let Some(adapter) = &self.hermes.adapter
        {
            adapter.backend.check_process_overlap()?;
        }
        self.router
            .lm
            .config
            .providers
            .iter()
            .filter(|provider| provider.enabled())
            .map(|provider| {
                if provider.kind() == Kind::Process {
                    return Ok(process_binding(provider.id()));
                }
                if provider.kind() == Kind::Hermes {
                    return Ok(crate::hermes_session::binding(provider.id()));
                }
                if let crate::config::Provider::Custom { profile, .. } = provider
                    && profile.holds_through_api()
                {
                    return Ok(crate::custom_engine::hold_binding(provider.id()));
                }
                if provider.kind() == Kind::Custom {
                    return Ok(crate::custom_engine::binding(provider.id()));
                }
                let endpoint = normalized_endpoint(provider.endpoint())?;
                Ok(Binding {
                    id: provider.id().into(),
                    kind: provider.kind(),
                    endpoint: endpoint.clone(),
                    configured_endpoint: endpoint,
                    payload_version: 1,
                    guarantee: match provider.kind() {
                        Kind::LMStudio => Guarantee::CapturedConfiguration,
                        Kind::Ollama => Guarantee::SupportedFields,
                        Kind::Hermes => Guarantee::SupportedFields,
                        Kind::Process | Kind::Custom => Guarantee::ProcessRelaunch,
                    },
                })
            })
            .collect()
    }
}
fn wrap(entry: &Entry<Payload>) -> Entry<Routed<Payload, crate::ollama_session::Snapshot>> {
    Entry {
        binding: entry.binding.clone(),
        payload: match &entry.payload {
            Payload::LMStudio(_) => Routed::LMStudio(entry.payload.clone()),
            Payload::Ollama(snapshot) => Routed::Ollama(snapshot.clone()),
            // Never reached: `Providers` handles process/hermes/custom entries before routing.
            Payload::Process(_) | Payload::Hermes(_) | Payload::Custom(_) | Payload::Basalt(_) => {
                Routed::LMStudio(entry.payload.clone())
            }
        },
        restore_complete: entry.restore_complete,
    }
}
fn unwrap(payload: Routed<Payload, crate::ollama_session::Snapshot>) -> Result<Payload> {
    match payload {
        Routed::LMStudio(payload) => Ok(payload),
        Routed::Ollama(snapshot) => Ok(Payload::Ollama(snapshot)),
    }
}
impl<B: Backend> Runtime for Providers<'_, B> {
    type Payload = Payload;
    type Work = ProviderWork;
    fn capture(&mut self, binding: &Binding, games: &[Game]) -> Result<Entry<Payload>> {
        if binding.kind == Kind::Hermes {
            let entry = self.hermes.adapter()?.capture(binding, games)?;
            return Ok(Entry {
                binding: entry.binding,
                payload: Payload::Hermes(entry.payload),
                restore_complete: entry.restore_complete,
            });
        }
        if binding.kind == Kind::Process {
            let entry = self.processes.adapter()?.capture(binding, games)?;
            return Ok(Entry {
                binding: entry.binding,
                payload: Payload::Process(entry.payload),
                restore_complete: entry.restore_complete,
            });
        }
        if *binding == crate::custom_engine::hold_binding(&binding.id) {
            let entry = self.custom.hold(&binding.id)?.capture(binding, games)?;
            return Ok(Entry {
                binding: entry.binding,
                payload: Payload::Basalt(entry.payload),
                restore_complete: entry.restore_complete,
            });
        }
        if binding.kind == Kind::Custom {
            let entry = self.custom.adapter(&binding.id)?.capture(binding, games)?;
            return Ok(Entry {
                binding: entry.binding,
                payload: Payload::Custom(entry.payload),
                restore_complete: entry.restore_complete,
            });
        }
        let entry = self.router.capture(binding, games)?;
        Ok(Entry {
            binding: entry.binding,
            payload: unwrap(entry.payload)?,
            restore_complete: entry.restore_complete,
        })
    }
    fn validate(&self, entry: &Entry<Payload>, games: &[Game]) -> Result<()> {
        if entry.binding.kind == Kind::Hermes || matches!(entry.payload, Payload::Hermes(_)) {
            let typed = hermes_entry(entry)?;
            return typed.payload.validate();
        }
        if entry.binding.kind == Kind::Process || matches!(entry.payload, Payload::Process(_)) {
            let typed = process_entry(entry)?;
            return match &self.processes.adapter {
                Some(adapter) if !entry.restore_complete => adapter.validate(&typed, games),
                _ => typed.payload.validate(),
            };
        }
        if matches!(entry.payload, Payload::Basalt(_)) {
            let typed = hold_entry(entry)?;
            return match self.custom.holds.get(&entry.binding.id) {
                Some(hold) if !entry.restore_complete => hold.validate(&typed, games),
                _ => crate::custom_engine::validate_entry(&typed),
            };
        }
        if entry.binding.kind == Kind::Custom || matches!(entry.payload, Payload::Custom(_)) {
            let typed = custom_entry(entry)?;
            return match self.custom.adapters.get(&entry.binding.id) {
                Some(adapter) if !entry.restore_complete => adapter.validate(&typed, games),
                _ => {
                    typed.payload.validate()?;
                    if typed.payload.provider_id != typed.binding.id {
                        bail!("Custom-engine snapshot provider ID does not match binding");
                    }
                    if typed.restore_complete
                        && (typed.payload.pause_complete || !typed.payload.restore_finished())
                    {
                        bail!("Custom-engine completion conflicts with recovery progress");
                    }
                    Ok(())
                }
            };
        }
        self.router.validate(&wrap(entry), games)
    }
    fn validate_transition(&self, original: &Payload, updated: &Payload) -> Result<()> {
        match (original, updated) {
            (Payload::LMStudio(_), Payload::LMStudio(_)) => {
                self.router.lm.validate_transition(original, updated)
            }
            (Payload::Ollama(old), Payload::Ollama(new)) => old.validate_transition(new),
            (Payload::Process(old), Payload::Process(new)) => old.validate_transition(new),
            (Payload::Hermes(old), Payload::Hermes(new)) => old.validate_transition(new),
            (Payload::Custom(old), Payload::Custom(new)) => old.validate_transition(new),
            (Payload::Basalt(old), Payload::Basalt(new)) => old.validate_transition(new),
            _ => bail!("Provider payload kind changed; all recovery retained"),
        }
    }
    fn remember_games(&self, payload: &mut Payload, games: &[Game]) {
        self.router.lm.remember_games(payload, games);
    }
    fn begin(&self, payload: &mut Payload, intent: Intent) -> Result<()> {
        match payload {
            Payload::LMStudio(_) => self.router.lm.begin(payload, intent),
            Payload::Ollama(snapshot) => {
                snapshot.begin();
                Ok(())
            }
            Payload::Process(snapshot) => {
                snapshot.begin();
                Ok(())
            }
            Payload::Hermes(snapshot) => {
                snapshot.begin();
                Ok(())
            }
            Payload::Custom(snapshot) => {
                if let Some(adapter) = self.custom.adapters.get(&snapshot.provider_id) {
                    adapter.begin(snapshot, intent)
                } else {
                    snapshot.begin(intent);
                    Ok(())
                }
            }
            Payload::Basalt(snapshot) => match self.custom.holds.get(&snapshot.provider_id) {
                Some(hold) => hold.begin(snapshot, intent),
                None => {
                    snapshot.begin();
                    Ok(())
                }
            },
        }
    }
    fn complete(&self, payload: &Payload, intent: Intent) -> bool {
        match payload {
            Payload::LMStudio(_) => self.router.lm.complete(payload, intent),
            Payload::Ollama(snapshot) => intent == Intent::Pause && snapshot.pause_complete,
            Payload::Process(snapshot) => intent == Intent::Pause && snapshot.pause_complete,
            Payload::Hermes(snapshot) => intent == Intent::Pause && snapshot.pause_complete,
            Payload::Custom(snapshot) => intent == Intent::Pause && snapshot.pause_complete,
            Payload::Basalt(snapshot) => intent == Intent::Pause && snapshot.pause_complete,
        }
    }
    fn can_continue(&self, entry: &Entry<Payload>, intent: Intent) -> bool {
        !matches!(
            entry.binding.kind,
            Kind::Process | Kind::Hermes | Kind::Custom
        ) && self.router.can_continue(&wrap(entry), intent)
    }
    fn retry(&self, binding: &Binding) {
        if binding.kind == Kind::Hermes {
            if let Some(adapter) = &self.hermes.adapter {
                adapter.retry(binding);
            }
            return;
        }
        if binding.kind == Kind::Custom {
            if let Some(adapter) = self.custom.adapters.get(&binding.id) {
                adapter.retry(binding);
            }
            return;
        }
        self.router.retry(binding);
    }
    fn retry_delay(
        &self,
        binding: &Binding,
        error: &anyhow::Error,
        usual: std::time::Duration,
    ) -> std::time::Duration {
        self.custom
            .holds
            .get(&binding.id)
            .map_or(usual, |hold| hold.retry_delay(binding, error, usual))
    }
    fn note(&self, payload: &Payload) -> String {
        match payload {
            Payload::Basalt(snapshot) => self.custom.note(snapshot),
            Payload::LMStudio(_) => String::new(),
            Payload::Ollama(snapshot) => snapshot.note(),
            Payload::Process(snapshot) => snapshot.note(),
            Payload::Hermes(snapshot) => snapshot.note(),
            Payload::Custom(snapshot) => {
                if let Some(adapter) = self.custom.adapters.get(&snapshot.provider_id) {
                    adapter.note(snapshot)
                } else if snapshot.held()
                    && snapshot
                        .profile()
                        .ok()
                        .is_some_and(|profile| profile.ready.is_none())
                {
                    "Engine readiness is process-verified only; no readiness probe is configured."
                        .into()
                } else {
                    String::new()
                }
            }
        }
    }
    fn plan(
        &mut self,
        entry: &Entry<Payload>,
        intent: Intent,
    ) -> Result<Planned<Payload, Self::Work>> {
        if entry.binding.kind == Kind::Hermes {
            let planned = self.hermes.adapter()?.plan(&hermes_entry(entry)?, intent)?;
            return Ok(Planned {
                checkpoint: Payload::Hermes(planned.checkpoint),
                work: ProviderWork::Hermes(planned.work),
            });
        }
        if entry.binding.kind == Kind::Process {
            let planned = self
                .processes
                .adapter()?
                .plan(&process_entry(entry)?, intent)?;
            return Ok(Planned {
                checkpoint: Payload::Process(planned.checkpoint),
                work: ProviderWork::Process(planned.work),
            });
        }
        if matches!(entry.payload, Payload::Basalt(_)) {
            let planned = self
                .custom
                .hold(&entry.binding.id)?
                .plan(&hold_entry(entry)?, intent)?;
            return Ok(Planned {
                checkpoint: Payload::Basalt(planned.checkpoint),
                work: ProviderWork::Hold(planned.work),
            });
        }
        if entry.binding.kind == Kind::Custom {
            let planned = self
                .custom
                .adapter(&entry.binding.id)?
                .plan(&custom_entry(entry)?, intent)?;
            return Ok(Planned {
                checkpoint: Payload::Custom(planned.checkpoint),
                work: ProviderWork::Custom(planned.work),
            });
        }
        let planned = self.router.plan(&wrap(entry), intent)?;
        Ok(Planned {
            checkpoint: unwrap(planned.checkpoint)?,
            work: ProviderWork::Routed(planned.work),
        })
    }
    fn execute(&mut self, binding: &Binding, work: Self::Work) -> Result<Outcome<Payload>> {
        match work {
            ProviderWork::Hermes(work) => {
                let outcome = self.hermes.adapter()?.execute(binding, work)?;
                Ok(Outcome {
                    payload: Payload::Hermes(outcome.payload),
                    restore_complete: outcome.restore_complete,
                })
            }
            ProviderWork::Process(work) => {
                let outcome = self.processes.adapter()?.execute(binding, work)?;
                Ok(Outcome {
                    payload: Payload::Process(outcome.payload),
                    restore_complete: outcome.restore_complete,
                })
            }
            ProviderWork::Custom(work) => {
                let outcome = self.custom.adapter(&binding.id)?.execute(binding, work)?;
                Ok(Outcome {
                    payload: Payload::Custom(outcome.payload),
                    restore_complete: outcome.restore_complete,
                })
            }
            ProviderWork::Hold(work) => {
                let outcome = self.custom.hold(&binding.id)?.execute(binding, work)?;
                Ok(Outcome {
                    payload: Payload::Basalt(outcome.payload),
                    restore_complete: outcome.restore_complete,
                })
            }
            ProviderWork::Routed(work) => {
                let outcome = self.router.execute(binding, work)?;
                Ok(Outcome {
                    payload: unwrap(outcome.payload)?,
                    restore_complete: outcome.restore_complete,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
