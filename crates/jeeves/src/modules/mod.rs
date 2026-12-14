//! WASM module host (extism). Loads every `*.wasm` in the modules directory, dispatches IRC
//! events to each module's exported hooks, and exposes host functions modules call for side
//! effects (the "base" capability API).
//!
//! extism plugins are synchronous and not async-friendly, so all plugins live on a dedicated
//! OS thread. IRC events and reload/shutdown signals reach that thread through a std channel fed
//! by a small async forwarder task. Host functions invoked during a plugin call run on that same
//! thread and reach the rest of the system over channels (and the DB actor's blocking API).

mod host_fns;
mod operator_control;

use crate::action::{Control, TransportAction};
use crate::commands::{
    canonicalized_event, CommandRegistry, SharedCommandRegistry, PREFIXES_CONFIG,
};
use crate::data_lifecycle;
use crate::db::{DataDeletionJob, DbHandle};
use crate::local_rules::LocalRules;
use crate::log_bus::LogBus;
use crate::scheduler::{ScheduledCompletion, ScheduledDelivery, SchedulerHandle};
use crate::settings::{SettingRegistry, SharedSettingRegistry};
use crate::theme::ThemeHandle;
use anyhow::Result;
use extism::{Manifest, PluginBuilder, UserData, Wasm, PTR};
use jeeves_abi::{
    AchievementBackfillRequest, AchievementBackfillResponse, AchievementManifest, CommandManifest,
    CommandSpec, DataSubject, Event, EventEnvelope, ModuleAdminCommandRequest,
    ModuleAdminCommandResponse, ModuleDataDeletePlan, ModuleDataExport, ModuleDataRequest,
    ModuleDataResponse, RecentLine, Role, SettingSpec, SettingsManifest, COMMAND_MANIFEST_VERSION,
    DATA_LIFECYCLE_VERSION, SETTINGS_MANIFEST_VERSION,
};
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Maps a server label to the live action sender for its IRC actor. Updated by the runtime
/// supervisor on (re)connect/disconnect; read by server-aware host functions.
pub type ServerRegistry = Arc<Mutex<HashMap<String, mpsc::Sender<TransportAction>>>>;
pub type AchievementRegistry = Arc<Mutex<HashMap<String, AchievementManifest>>>;
type AchievementAnnouncementQueue = Arc<Mutex<HashMap<String, PendingAchievementAnnouncement>>>;

#[derive(Clone)]
struct PendingAchievementAnnouncement {
    server: String,
    target: String,
    display_name: String,
    unlocks: Vec<String>,
    prestige: Vec<String>,
    completion: bool,
}

/// Shared context handed to every host-function invocation. `module` is per-plugin (for KV
/// namespacing); the rest are shared clones.
#[derive(Clone)]
pub struct HostCtx {
    pub module: String,
    pub registry: ServerRegistry,
    pub control: mpsc::Sender<Control>,
    pub db: DbHandle,
    pub log: LogBus,
    pub theme: ThemeHandle,
    pub settings: SharedSettingRegistry,
    pub scheduler: SchedulerHandle,
    pub commands: SharedCommandRegistry,
    pub recent: crate::recent::SharedRecentLines,
    achievements: AchievementRegistry,
    achievement_announcements: AchievementAnnouncementQueue,
    capabilities: Arc<HashSet<String>>,
    /// Every running worker, so `run_command` can hand a command to another module.
    senders: WorkerSenders,
}

type WorkerSenders = Arc<Mutex<HashMap<String, std::sync::mpsc::SyncSender<WorkerMsg>>>>;

thread_local! {
    /// While a worker runs a captured command, the module's replies land here instead of IRC.
    /// Host functions run on the worker's own thread, so a thread-local is exactly per-call.
    pub(crate) static CAPTURE: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Take a line for the running capture, if there is one.
pub(crate) fn capture(text: &str) -> bool {
    CAPTURE.with(|capture| match capture.borrow_mut().as_mut() {
        Some(lines) => {
            if lines.len() < 10 {
                lines.push(text.to_string());
            }
            true
        }
        None => false,
    })
}

impl HostCtx {
    pub fn require(&self, capability: &str) -> Result<()> {
        if self.capabilities.contains(capability) {
            Ok(())
        } else {
            anyhow::bail!("module '{}' lacks capability '{capability}'", self.module)
        }
    }
}

/// Runtime -> module-thread control signals.
pub enum ModuleControl {
    Reload,
    /// Explicit shutdown. Normally the thread also stops when its channels close.
    #[allow(dead_code)]
    Shutdown,
}

/// Messages the module thread processes off its std channel.
enum ModMsg {
    Event(Box<EventEnvelope>),
    Scheduled(Box<ScheduledDelivery>),
    Reload,
    ProfileInspect {
        server: String,
        profile_id: String,
        reply: std::sync::mpsc::SyncSender<Result<Vec<ProfileModuleData>>>,
    },
    ProfilePlanReset {
        server: String,
        profile_id: String,
        module: String,
        reply: std::sync::mpsc::SyncSender<Result<ProfileModuleResetPlan>>,
    },
    ProfileApplyReset {
        plan: ProfileModuleResetPlan,
        reply: std::sync::mpsc::SyncSender<Result<()>>,
    },
    AdminCommand {
        module: String,
        request: ModuleAdminCommandRequest,
        reply: std::sync::mpsc::SyncSender<Result<ModuleAdminCommandResponse>>,
    },
    ModuleSwitch {
        module: String,
        selected: Option<bool>,
        reply: std::sync::mpsc::SyncSender<Result<String>>,
    },
    Shutdown,
}

fn reject_scheduled_error(error: std::sync::mpsc::TrySendError<ModMsg>) {
    let message = match error {
        std::sync::mpsc::TrySendError::Full(message)
        | std::sync::mpsc::TrySendError::Disconnected(message) => message,
    };
    if let ModMsg::Scheduled(delivery) = message {
        delivery.completion.finish(false);
    }
}

/// Handles returned to the runtime for feeding the module host.
pub struct ModuleHost {
    /// Send IRC events here; they are dispatched to all loaded modules.
    pub events: mpsc::Sender<EventEnvelope>,
    /// Send reload/shutdown signals to the module thread.
    pub control: mpsc::Sender<ModuleControl>,
    /// Names of currently-loaded modules, updated on each (re)load. Read by the admin API.
    pub names: Arc<Mutex<Vec<String>>>,
    /// Metadata and effective aliases for currently loaded module commands.
    pub commands: SharedCommandRegistry,
    /// Metadata for operator-configurable settings advertised by loaded modules.
    pub settings: SharedSettingRegistry,
    /// Live achievement manifests used by the read-only public gallery.
    pub achievements: AchievementRegistry,
    /// Handle to the durable job scheduler; usable from blocking threads (e.g. the TUI).
    pub scheduler: SchedulerHandle,
    /// Blocking operator interface for inspecting and resetting profile-owned module data.
    pub profile_admin: ProfileAdminHandle,
    /// Blocking bridge for authenticated admin commands implemented by a module.
    pub module_admin: ModuleAdminHandle,
}

#[derive(Clone, Debug)]
pub struct ProfileModuleData {
    pub module: String,
    pub data: Option<serde_json::Value>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProfileModuleResetPlan {
    pub module: String,
    pub profile_id: String,
    expected_entries: Vec<jeeves_abi::ModuleKvEntry>,
    mutations: Vec<jeeves_abi::ModuleKvMutation>,
}

impl ProfileModuleResetPlan {
    pub fn mutation_count(&self) -> usize {
        self.mutations.len()
    }
}

#[derive(Clone)]
pub struct ProfileAdminHandle {
    tx: std::sync::mpsc::SyncSender<ModMsg>,
}

#[derive(Clone)]
pub struct ModuleAdminHandle {
    tx: std::sync::mpsc::SyncSender<ModMsg>,
}

impl ModuleAdminHandle {
    pub fn module_switch_blocking(&self, module: &str, selected: Option<bool>) -> Result<String> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.tx
            .send(ModMsg::ModuleSwitch {
                module: module.into(),
                selected,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("module host stopped"))?;
        rx.recv_timeout(std::time::Duration::from_secs(25))
            .map_err(|error| {
                anyhow::anyhow!("module switch timed out: {error}; check status before retrying")
            })?
    }

    pub fn command_blocking(
        &self,
        module: &str,
        request: ModuleAdminCommandRequest,
    ) -> Result<ModuleAdminCommandResponse> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.tx
            .send(ModMsg::AdminCommand {
                module: module.into(),
                request,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("module host stopped"))?;
        rx.recv_timeout(std::time::Duration::from_secs(25))
            .map_err(|error| anyhow::anyhow!("module admin command timed out: {error}"))?
    }
}

impl ProfileAdminHandle {
    pub fn inspect_blocking(
        &self,
        server: &str,
        profile_id: &str,
    ) -> Result<Vec<ProfileModuleData>> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.tx
            .send(ModMsg::ProfileInspect {
                server: server.into(),
                profile_id: profile_id.into(),
                reply,
            })
            .map_err(|_| anyhow::anyhow!("module host stopped"))?;
        rx.recv_timeout(std::time::Duration::from_secs(25))
            .map_err(|error| anyhow::anyhow!("profile inspection timed out: {error}"))?
    }

    pub fn plan_reset_blocking(
        &self,
        server: &str,
        profile_id: &str,
        module: &str,
    ) -> Result<ProfileModuleResetPlan> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.tx
            .send(ModMsg::ProfilePlanReset {
                server: server.into(),
                profile_id: profile_id.into(),
                module: module.into(),
                reply,
            })
            .map_err(|_| anyhow::anyhow!("module host stopped"))?;
        rx.recv_timeout(std::time::Duration::from_secs(25))
            .map_err(|error| anyhow::anyhow!("profile reset preview timed out: {error}"))?
    }

    pub fn apply_reset_blocking(&self, plan: ProfileModuleResetPlan) -> Result<()> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.tx
            .send(ModMsg::ProfileApplyReset { plan, reply })
            .map_err(|_| anyhow::anyhow!("module host stopped"))?;
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|error| anyhow::anyhow!("profile reset timed out: {error}"))?
    }
}

pub struct ModulePaths {
    pub modules_dir: PathBuf,
    pub capabilities_path: PathBuf,
    pub export_dir: PathBuf,
    pub local_rules_path: Option<PathBuf>,
}

/// Spawn the module host: a forwarder task plus the dedicated plugin thread.
pub fn spawn(
    paths: ModulePaths,
    registry: ServerRegistry,
    control: mpsc::Sender<Control>,
    db: DbHandle,
    log: LogBus,
    theme: ThemeHandle,
) -> ModuleHost {
    let modules_dir = paths.modules_dir;
    let local_rules = LocalRules::load(paths.local_rules_path.as_deref(), &log);
    let (events_tx, mut events_rx) = mpsc::channel::<EventEnvelope>(256);
    let (modctl_tx, mut modctl_rx) = mpsc::channel::<ModuleControl>(16);
    let (scheduled_tx, mut scheduled_rx) = mpsc::channel::<ScheduledDelivery>(64);
    let scheduler = SchedulerHandle::spawn(db.clone(), scheduled_tx, log.clone());
    let scheduler_for_host = scheduler.clone();

    // Bridge async channels -> a single std channel the blocking thread drains.
    let (std_tx, std_rx) = std::sync::mpsc::sync_channel::<ModMsg>(512);
    let profile_admin = ProfileAdminHandle { tx: std_tx.clone() };
    let module_admin = ModuleAdminHandle { tx: std_tx.clone() };
    let watch_tx = std_tx.clone();
    let forward_log = log.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                ev = events_rx.recv() => match ev {
                    Some(ev) => {
                        if let Err(e) = std_tx.try_send(ModMsg::Event(Box::new(ev))) {
                            if matches!(e, std::sync::mpsc::TrySendError::Disconnected(_)) { break; }
                            forward_log.error("modules", "module dispatcher queue full; event dropped");
                        }
                    }
                    None => break,
                },
                ctl = modctl_rx.recv() => match ctl {
                    Some(ModuleControl::Reload) => { let _ = std_tx.try_send(ModMsg::Reload); }
                    Some(ModuleControl::Shutdown) | None => { let _ = std_tx.try_send(ModMsg::Shutdown); break; }
                },
                delivery = scheduled_rx.recv() => match delivery {
                    Some(delivery) => {
                        if let Err(error) = std_tx.try_send(ModMsg::Scheduled(Box::new(delivery))) {
                            reject_scheduled_error(error);
                        }
                    }
                    None => break,
                },
            }
        }
    });

    // Auto-reload: watch the modules directory and feed debounced Reload signals into the same
    // channel the plugin thread drains. Best-effort — if watching fails, !reload still works.
    spawn_watcher(&modules_dir, watch_tx, &log);

    let names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let commands = CommandRegistry::shared();
    let settings = SettingRegistry::shared();
    let achievements: AchievementRegistry = Arc::new(Mutex::new(HashMap::new()));
    let base = ModuleBase {
        registry,
        control,
        db,
        log,
        theme,
        names: names.clone(),
        commands: commands.clone(),
        recent: crate::recent::RecentLines::shared(),
        achievements: achievements.clone(),
        achievement_announcements: Arc::new(Mutex::new(HashMap::new())),
        settings: settings.clone(),
        scheduler,
        capabilities_path: paths.capabilities_path,
        export_dir: paths.export_dir,
        local_rules,
        senders: Arc::new(Mutex::new(HashMap::new())),
        event_drops: Arc::default(),
    };
    std::thread::Builder::new()
        .name("jeeves-modules".into())
        .spawn(move || module_thread(modules_dir, base, std_rx))
        .expect("spawn module thread");

    ModuleHost {
        events: events_tx,
        control: modctl_tx,
        names,
        commands,
        settings,
        achievements,
        scheduler: scheduler_for_host,
        profile_admin,
        module_admin,
    }
}

/// Watch `dir` for `*.wasm` changes and send a debounced [`ModMsg::Reload`] on activity.
fn spawn_watcher(dir: &Path, reload_tx: std::sync::mpsc::SyncSender<ModMsg>, log: &LogBus) {
    use notify::{RecursiveMode, Watcher};
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    let (raw_tx, raw_rx) = channel::<()>();
    let mut watcher =
        match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if matches!(
                    ev.kind,
                    notify::EventKind::Create(_)
                        | notify::EventKind::Modify(_)
                        | notify::EventKind::Remove(_)
                ) {
                    let _ = raw_tx.send(());
                }
            }
        }) {
            Ok(w) => w,
            Err(e) => {
                log.error("modules", format!("module watcher unavailable: {e}"));
                return;
            }
        };
    if let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive) {
        log.info(
            "modules",
            format!("not watching {} for changes ({e})", dir.display()),
        );
        return;
    }

    let log = log.clone();
    std::thread::Builder::new()
        .name("jeeves-mod-watch".into())
        .spawn(move || {
            let _watcher = watcher; // keep the watcher alive for the thread's lifetime
            loop {
                // Block for the first change, then coalesce a burst (e.g. a multi-write copy).
                if raw_rx.recv().is_err() {
                    break;
                }
                loop {
                    match raw_rx.recv_timeout(Duration::from_millis(500)) {
                        Ok(()) => continue,
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                log.info("modules", "module directory changed — auto-reloading");
                if reload_tx.send(ModMsg::Reload).is_err() {
                    break;
                }
            }
        })
        .ok();
}

/// The shared, plugin-independent half of [`HostCtx`].
#[derive(Clone)]
struct ModuleBase {
    registry: ServerRegistry,
    control: mpsc::Sender<Control>,
    db: DbHandle,
    log: LogBus,
    theme: ThemeHandle,
    names: Arc<Mutex<Vec<String>>>,
    commands: SharedCommandRegistry,
    recent: crate::recent::SharedRecentLines,
    achievements: AchievementRegistry,
    achievement_announcements: AchievementAnnouncementQueue,
    settings: SharedSettingRegistry,
    scheduler: SchedulerHandle,
    capabilities_path: PathBuf,
    export_dir: PathBuf,
    local_rules: LocalRules,
    senders: WorkerSenders,
    event_drops: Arc<Mutex<EventDrops>>,
}

#[derive(Default)]
struct EventDrops {
    last_report: Option<std::time::Instant>,
    counts: std::collections::BTreeMap<String, u64>,
}

impl EventDrops {
    fn report(&mut self, dropped: Vec<String>, now: std::time::Instant) -> Option<String> {
        for name in dropped {
            let count = self.counts.entry(name).or_default();
            *count = count.saturating_add(1);
        }
        if self.counts.is_empty()
            || self
                .last_report
                .is_some_and(|last| now.duration_since(last).as_secs() < 30)
        {
            return None;
        }
        let counts = std::mem::take(&mut self.counts);
        self.last_report = Some(now);
        let details = counts
            .into_iter()
            .map(|(name, count)| format!("{name}: {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("module worker queues unavailable; dropped event deliveries ({details}); further drops summarized at most once every 30s"))
    }
}

struct Worker {
    on_message: bool,
    on_event: bool,
    name: String,
    /// Holds the `join_events` capability, so it receives `Event::UserJoined`.
    join_events: bool,
    /// Holds the `action_events` capability, so it receives `/me` actions.
    action_events: bool,
    commands: Vec<CommandSpec>,
    settings: Vec<SettingSpec>,
    achievements: Option<AchievementManifest>,
    lifecycle: bool,
    tx: std::sync::mpsc::SyncSender<WorkerMsg>,
}

enum WorkerMsg {
    Event(Arc<EventEnvelope>),
    /// Run one message and return what the module said, without sending it anywhere.
    Capture {
        envelope: Arc<EventEnvelope>,
        reply: std::sync::mpsc::SyncSender<Vec<String>>,
    },
    Scheduled {
        envelope: Arc<EventEnvelope>,
        completion: ScheduledCompletion,
    },
    DataExport {
        request: ModuleDataRequest,
        reply: std::sync::mpsc::SyncSender<Result<ModuleDataResponse, String>>,
    },
    DataDelete {
        request: ModuleDataRequest,
        reply: std::sync::mpsc::SyncSender<Result<ModuleDataDeletePlan, String>>,
    },
    AdminCommand {
        request: ModuleAdminCommandRequest,
        reply: std::sync::mpsc::SyncSender<Result<ModuleAdminCommandResponse, String>>,
    },
    Shutdown,
}

fn module_thread(dir: PathBuf, base: ModuleBase, rx: std::sync::mpsc::Receiver<ModMsg>) {
    let mut workers = load_all(&dir, &base);
    let mut export_cooldowns = HashMap::new();
    publish_names(&base, &workers);
    publish_commands(&base, &workers);
    publish_settings(&base, &workers);
    publish_achievements(&base, &workers);
    resume_deletions(&workers, &base);
    base.log.info(
        "modules",
        format!("started {} module worker(s)", workers.len()),
    );

    while let Ok(msg) = rx.recv() {
        match msg {
            ModMsg::Event(env) => {
                if !handle_lifecycle_command(&workers, &base, &env, &mut export_cooldowns) {
                    dispatch(&workers, &base, &env);
                }
            }
            ModMsg::Scheduled(delivery) => dispatch_scheduled(&workers, &base, *delivery),
            ModMsg::ModuleSwitch {
                module,
                selected,
                reply,
            } => {
                let _ = reply.send(operator_control::command(
                    &base, &workers, &module, selected,
                ));
            }
            ModMsg::Reload => {
                base.log.info("modules", "reloading modules");
                let next = load_all(&dir, &base);
                for worker in workers.drain(..) {
                    let _ = worker.tx.try_send(WorkerMsg::Shutdown);
                }
                workers = next;
                publish_names(&base, &workers);
                publish_commands(&base, &workers);
                publish_settings(&base, &workers);
                publish_achievements(&base, &workers);
                resume_deletions(&workers, &base);
                base.log.info(
                    "modules",
                    format!("restarted {} module worker(s)", workers.len()),
                );
            }
            ModMsg::ProfileInspect {
                server,
                profile_id,
                reply,
            } => {
                let _ = reply.send(inspect_profile_modules(
                    &workers,
                    &base,
                    &server,
                    &profile_id,
                ));
            }
            ModMsg::ProfilePlanReset {
                server,
                profile_id,
                module,
                reply,
            } => {
                let _ = reply.send(plan_profile_module_reset(
                    &workers,
                    &base,
                    &server,
                    &profile_id,
                    &module,
                ));
            }
            ModMsg::ProfileApplyReset { plan, reply } => {
                let result = base.db.kv_apply_module_checked_blocking(
                    &plan.module,
                    plan.expected_entries,
                    plan.mutations,
                );
                let _ = reply.send(result);
            }
            ModMsg::AdminCommand {
                module,
                request,
                reply,
            } => {
                let result = workers
                    .iter()
                    .find(|worker| worker.name == module)
                    .ok_or_else(|| anyhow::anyhow!("module '{module}' is not loaded"))
                    .and_then(|worker| {
                        let (worker_reply, worker_rx) = std::sync::mpsc::sync_channel(1);
                        worker
                            .tx
                            .send(WorkerMsg::AdminCommand {
                                request,
                                reply: worker_reply,
                            })
                            .map_err(|_| anyhow::anyhow!("module '{module}' worker stopped"))?;
                        worker_rx
                            .recv_timeout(std::time::Duration::from_secs(20))
                            .map_err(|error| {
                                anyhow::anyhow!(
                                    "module '{module}' admin command timed out: {error}"
                                )
                            })?
                            .map_err(anyhow::Error::msg)
                    });
                let _ = reply.send(result);
            }
            ModMsg::Shutdown => {
                for worker in workers.drain(..) {
                    let _ = worker.tx.try_send(WorkerMsg::Shutdown);
                }
                break;
            }
        }
    }
}

/// Publish the current loaded-module names to the shared list read by the admin API.
fn publish_names(base: &ModuleBase, plugins: &[Worker]) {
    let mut names = base.names.lock().unwrap();
    *names = plugins.iter().map(|p| p.name.clone()).collect();
    names.sort();
}

fn publish_commands(base: &ModuleBase, workers: &[Worker]) {
    let mut specs = workers
        .iter()
        .flat_map(|worker| {
            worker
                .commands
                .iter()
                .cloned()
                .map(|spec| (worker.name.clone(), spec))
        })
        .collect::<Vec<_>>();
    specs.push((
        "data".into(),
        CommandSpec {
            name: "mydata".into(),
            description: "Privately summarize, export, or delete your own stored data.".into(),
            usage: "!mydata [summary | export | delete | confirm <token>]".into(),
            aliases: Vec::new(),
            ..Default::default()
        },
    ));
    specs.push((
        "data".into(),
        CommandSpec {
            name: "data".into(),
            description: "Privately manage stored profile data (super-admin).".into(),
            usage:
                "!data <nick> <summary | export | delete> | !data confirm <token> | !data pending"
                    .into(),
            aliases: Vec::new(),
            ..Default::default()
        },
    ));
    let overrides = match base.db.load_alias_overrides_blocking() {
        Ok(overrides) => overrides,
        Err(error) => {
            base.log
                .error("modules", format!("cannot load command aliases: {error}"));
            Default::default()
        }
    };
    let prefixes = match base.db.config_get_blocking(PREFIXES_CONFIG) {
        Ok(Some(prefixes)) => prefixes,
        Ok(None) => "!".into(),
        Err(error) => {
            base.log
                .error("modules", format!("cannot load command prefixes: {error}"));
            "!".into()
        }
    };
    let mut commands = base.commands.lock().unwrap();
    if let Err(error) = commands.set_prefixes(&prefixes) {
        base.log.error(
            "modules",
            format!("invalid saved command prefixes '{prefixes}': {error}; using !"),
        );
        let _ = commands.set_prefixes("!");
    }
    let warnings = commands.replace_specs(specs, overrides);
    for warning in warnings {
        base.log.error("modules", warning);
    }
}

fn publish_settings(base: &ModuleBase, workers: &[Worker]) {
    let mut specs = Vec::new();
    for worker in workers {
        if !worker
            .settings
            .iter()
            .any(|spec| spec.key.eq_ignore_ascii_case("enabled"))
        {
            specs.push((
                worker.name.clone(),
                SettingSpec {
                    key: "enabled".into(),
                    description: "Whether this module receives events in the selected scope."
                        .into(),
                    default: "true".into(),
                    kind: jeeves_abi::SettingKind::Boolean,
                    scopes: vec![
                        jeeves_abi::SettingScope::Global,
                        jeeves_abi::SettingScope::Network,
                        jeeves_abi::SettingScope::Channel,
                    ],
                    applies_immediately: true,
                },
            ));
        }
        if !worker
            .settings
            .iter()
            .any(|spec| spec.key.eq_ignore_ascii_case("irc_color"))
        {
            specs.push((
                worker.name.clone(),
                SettingSpec {
                    key: "irc_color".into(),
                    description:
                        "Color for this module's readable IRC label; choose none to hide the label."
                            .into(),
                    default: default_irc_color(&worker.name).into(),
                    kind: jeeves_abi::SettingKind::Choice {
                        options: IRC_COLOR_NAMES.iter().map(|name| (*name).into()).collect(),
                    },
                    scopes: vec![
                        jeeves_abi::SettingScope::Global,
                        jeeves_abi::SettingScope::Network,
                        jeeves_abi::SettingScope::Channel,
                    ],
                    applies_immediately: true,
                },
            ));
        }
        specs.extend(
            worker
                .settings
                .iter()
                .cloned()
                .map(|spec| (worker.name.clone(), spec)),
        );
    }
    let overrides = match base.db.load_setting_overrides_blocking() {
        Ok(overrides) => overrides,
        Err(error) => {
            base.log
                .error("modules", format!("cannot load module settings: {error}"));
            Vec::new()
        }
    };
    let mut registry = base.settings.lock().unwrap();
    let warnings = registry.replace_specs(specs);
    registry.replace_overrides(overrides);
    drop(registry);
    for warning in warnings {
        base.log.error("modules", warning);
    }
}

/// Operator-facing names for the standard sixteen mIRC foreground colors, plus an off switch.
pub const IRC_COLOR_NAMES: &[&str] = &[
    "none",
    "white",
    "black",
    "blue",
    "green",
    "red",
    "maroon",
    "purple",
    "orange",
    "yellow",
    "light_green",
    "teal",
    "light_cyan",
    "light_blue",
    "pink",
    "gray",
    "light_gray",
];

/// Give bundled modules distinct, restrained defaults while keeping unknown/future modules legible.
pub fn default_irc_color(module: &str) -> &'static str {
    match module {
        "fishing" => "blue",
        "hunt" => "red",
        "achievements" | "wordle" => "yellow",
        "ai" => "purple",
        "triggers" | "memos" | "tarot" => "pink",
        "clock" | "darts" => "orange",
        "define" | "search" | "weather" => "light_cyan",
        "history" => "gray",
        "karma" | "users" | "animal" => "light_green",
        "operator" => "maroon",
        "reminders" => "green",
        "translate" => "teal",
        "youtube" => "red",
        "admin" | "calc" => "light_gray",
        _ => "light_gray",
    }
}

fn publish_achievements(base: &ModuleBase, workers: &[Worker]) {
    let catalogs = workers
        .iter()
        .filter_map(|worker| {
            worker
                .achievements
                .clone()
                .map(|manifest| (worker.name.clone(), manifest))
        })
        .collect::<HashMap<_, _>>();
    *base.achievements.lock().unwrap() = catalogs.clone();
    if let Err(error) = base
        .db
        .achievement_catalog_reconcile_blocking(catalogs.into_iter().collect(), now_secs())
    {
        base.log.error(
            "modules",
            format!("cannot reconcile achievement catalog: {error}"),
        );
    }
}

/// (Re)load every `*.wasm` in `dir`.
fn load_all(dir: &Path, base: &ModuleBase) -> Vec<Worker> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => {
            base.log.info(
                "modules",
                format!("no modules directory at {}", dir.display()),
            );
            return out;
        }
    };
    let mut paths = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("wasm"))
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("module")
            .to_string();
        if let Some(worker) = spawn_worker(path, name, base.clone()) {
            out.push(worker);
        }
    }
    out
}

/// Per-module linear memory ceiling, in 64 KiB wasm pages: 4096 pages = 256 MiB, far above what
/// any shipped module uses (their largest bundled data is a few MiB).
const MODULE_MEMORY_MAX_PAGES: u32 = 4096;

/// How long one guest call may run. Modules that wait on an AI provider (and, for the AI, a
/// looked-up command and a second provider call) get longer than the default.
fn call_timeout_seconds(module: &str) -> u64 {
    match module {
        "ai" | "tarot" => 60,
        _ => 20,
    }
}

fn load_one(path: &Path, name: &str, base: &ModuleBase) -> Result<extism::Plugin> {
    let capabilities = Arc::new(load_capabilities(&base.capabilities_path, name, &base.log));
    // Extism can interrupt runaway guest execution. Host calls such as weather are synchronous,
    // so allow enough time for their explicit network timeouts while still bounding guest code.
    // Guest memory is capped too: without a limit a buggy module could grow toward wasm32's 4 GiB
    // and take the whole host down with it.
    let manifest = Manifest::new([Wasm::file(path)])
        .with_timeout(std::time::Duration::from_secs(call_timeout_seconds(name)))
        .with_memory_max(MODULE_MEMORY_MAX_PAGES);
    let ud = UserData::new(HostCtx {
        module: name.to_string(),
        registry: base.registry.clone(),
        control: base.control.clone(),
        db: base.db.clone(),
        log: base.log.clone(),
        theme: base.theme.clone(),
        settings: base.settings.clone(),
        scheduler: base.scheduler.clone(),
        commands: base.commands.clone(),
        recent: base.recent.clone(),
        achievements: base.achievements.clone(),
        achievement_announcements: base.achievement_announcements.clone(),
        capabilities,
        senders: base.senders.clone(),
    });

    let plugin = PluginBuilder::new(manifest)
        .with_wasi(true)
        .with_function(
            "send_message",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::send_message,
        )
        .with_function(
            "send_notice",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::send_notice,
        )
        .with_function("join", [PTR], [PTR], ud.clone(), host_fns::join)
        .with_function("part", [PTR], [PTR], ud.clone(), host_fns::part)
        .with_function(
            "channel_operator",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::channel_operator,
        )
        .with_function("kv_get", [PTR], [PTR], ud.clone(), host_fns::kv_get)
        .with_function("kv_list", [PTR], [PTR], ud.clone(), host_fns::kv_list)
        .with_function(
            "recent_lines",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::recent_lines,
        )
        .with_function(
            "game_highlight",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::game_highlight,
        )
        .with_function("kv_set", [PTR], [PTR], ud.clone(), host_fns::kv_set)
        .with_function(
            "setting_get",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::setting_get,
        )
        .with_function(
            "schedule_set",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::schedule_set,
        )
        .with_function(
            "schedule_cancel",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::schedule_cancel,
        )
        .with_function(
            "schedule_list",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::schedule_list,
        )
        .with_function(
            "random_bytes",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::random_bytes,
        )
        .with_function("log", [PTR], [PTR], ud.clone(), host_fns::log)
        .with_function("now", [PTR], [PTR], ud.clone(), host_fns::now)
        .with_function("theme", [PTR], [PTR], ud.clone(), host_fns::theme)
        .with_function(
            "profile_ensure",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::profile_ensure,
        )
        .with_function(
            "profile_get",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::profile_get,
        )
        .with_function(
            "profile_set",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::profile_set,
        )
        .with_function(
            "profile_clear",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::profile_clear,
        )
        .with_function("geocode", [PTR], [PTR], ud.clone(), host_fns::geocode)
        .with_function("weather", [PTR], [PTR], ud.clone(), host_fns::weather)
        .with_function(
            "weather_alerts",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::weather_alerts,
        )
        .with_function(
            "weatherlink_current",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::weatherlink_current,
        )
        .with_function("local_time", [PTR], [PTR], ud.clone(), host_fns::local_time)
        .with_function("web_search", [PTR], [PTR], ud.clone(), host_fns::web_search)
        .with_function("gif_search", [PTR], [PTR], ud.clone(), host_fns::gif_search)
        .with_function(
            "image_gen_submit",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::image_gen_submit,
        )
        .with_function(
            "image_gen_status",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::image_gen_status,
        )
        .with_function(
            "dictionary_lookup",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::dictionary_lookup,
        )
        .with_function(
            "channel_members",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::channel_members,
        )
        .with_function(
            "money_convert",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::money_convert,
        )
        .with_function(
            "crypto_quote",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::crypto_quote,
        )
        .with_function(
            "animal_image",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::animal_image,
        )
        .with_function(
            "wikipedia_lookup",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::wikipedia_lookup,
        )
        .with_function(
            "trivia_fetch",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::trivia_fetch,
        )
        .with_function("wikiquote", [PTR], [PTR], ud.clone(), host_fns::wikiquote)
        .with_function("link_title", [PTR], [PTR], ud.clone(), host_fns::link_title)
        .with_function(
            "run_command",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::run_command,
        )
        .with_function(
            "achievement_board",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::achievement_board,
        )
        .with_function(
            "cosmetic_grant",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::cosmetic_grant,
        )
        .with_function(
            "cosmetic_list",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::cosmetic_list,
        )
        .with_function(
            "cosmetic_wear",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::cosmetic_wear,
        )
        .with_function(
            "cosmetics_worn",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::cosmetics_worn,
        )
        .with_function(
            "etymology_lookup",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::etymology_lookup,
        )
        .with_function("translate", [PTR], [PTR], ud.clone(), host_fns::translate)
        .with_function("ai_chat", [PTR], [PTR], ud.clone(), host_fns::ai_chat)
        .with_function("bot_nick", [PTR], [PTR], ud.clone(), host_fns::bot_nick)
        .with_function(
            "irc_casefold",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::irc_casefold,
        )
        .with_function(
            "subwave_admin",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::subwave_admin,
        )
        .with_function(
            "subwave_event",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::subwave_event,
        )
        .with_function(
            "youtube_lookup",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::youtube_lookup,
        )
        .with_function(
            "youtube_search",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::youtube_search,
        )
        .with_function(
            "commands_list",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::commands_list,
        )
        .with_function(
            "award_stats",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::award_stats,
        )
        .with_function(
            "game_participation",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::game_participation,
        )
        .with_function(
            "economy_balance",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::economy_balance,
        )
        .with_function(
            "economy_award",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::economy_award,
        )
        .with_function(
            "economy_spend",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::economy_spend,
        )
        .with_function(
            "achievements_get",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::achievements_get,
        )
        .with_function(
            "achievement_optout",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::achievement_optout,
        )
        .with_function(
            "achievement_public",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::achievement_public,
        )
        .with_function("bot_reload", [PTR], [PTR], ud.clone(), host_fns::bot_reload)
        .with_function(
            "bot_refresh",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::bot_refresh,
        )
        .with_function(
            "bot_shutdown",
            [PTR],
            [PTR],
            ud.clone(),
            host_fns::bot_shutdown,
        )
        .build()?;

    Ok(plugin)
}

fn load_capabilities(path: &Path, module: &str, log: &LogBus) -> HashSet<String> {
    let safe_defaults = || {
        ["log", "theme", "now", "setting_get"]
            .into_iter()
            .map(str::to_string)
            .collect()
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            log.error(
                "modules",
                format!(
                    "cannot read capability policy {} ({e}); '{module}' gets safe defaults only",
                    path.display()
                ),
            );
            return safe_defaults();
        }
    };
    let doc = match text.parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(e) => {
            log.error(
                "modules",
                format!(
                    "invalid capability policy {} ({e}); '{module}' gets safe defaults only",
                    path.display()
                ),
            );
            return safe_defaults();
        }
    };
    let Some(array) = doc
        .get(module)
        .and_then(|section| section.get("capabilities"))
        .and_then(|item| item.as_array())
    else {
        log.info(
            "modules",
            format!("no capability policy for '{module}'; safe defaults only"),
        );
        return safe_defaults();
    };
    array
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect()
}

fn initialize_worker(
    plugin: &mut extism::Plugin,
    base: &ModuleBase,
    name: &str,
    initialized: &mut bool,
) -> bool {
    if *initialized {
        return true;
    }
    if plugin.function_exists("init") {
        if let Err(error) = plugin.call::<&str, &str>("init", "") {
            base.log
                .error("modules", format!("{name}: init failed: {error}"));
            return false;
        }
    }
    *initialized = true;
    true
}

fn spawn_worker(path: PathBuf, name: String, base: ModuleBase) -> Option<Worker> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<WorkerMsg>(64);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let startup_log = base.log.clone();
    let base_capabilities_path = base.capabilities_path.clone();
    let senders = base.senders.clone();
    let worker_name = name.clone();
    std::thread::Builder::new()
        .name(format!("jeeves-module-{name}"))
        .spawn(move || {
            let mut plugin = match load_one(&path, &worker_name, &base) {
                Ok(plugin) => plugin,
                Err(e) => {
                    base.log
                        .error("modules", format!("failed to load {}: {e}", path.display()));
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            let mut initialized = false;
            {
                let gate = operator_control::gate(&worker_name);
                let _guard = gate.read().unwrap();
                if operator_control::enabled(&base.db, &worker_name) {
                    let _ = initialize_worker(&mut plugin, &base, &worker_name, &mut initialized);
                }
            }
            let commands = match read_command_manifest(&mut plugin) {
                Ok(commands) => commands,
                Err(error) => {
                    base.log.error(
                        "modules",
                        format!("{worker_name}: command metadata ignored: {error}"),
                    );
                    Vec::new()
                }
            };
            let settings = match read_settings_manifest(&mut plugin) {
                Ok(settings) => settings,
                Err(error) => {
                    base.log.error(
                        "modules",
                        format!("{worker_name}: settings metadata ignored: {error}"),
                    );
                    Vec::new()
                }
            };
            let achievements = match read_achievement_manifest(&mut plugin, &worker_name) {
                Ok(manifest) => manifest,
                Err(error) => {
                    base.log.error(
                        "modules",
                        format!("{worker_name}: achievement metadata ignored: {error}"),
                    );
                    None
                }
            };
            if let Some(manifest) = achievements.as_ref() {
                if let Err(error) =
                    run_achievement_backfills(&mut plugin, &base, &worker_name, manifest)
                {
                    base.log.error(
                        "modules",
                        format!("{worker_name}: achievement backfill failed: {error}"),
                    );
                }
            }
            let lifecycle =
                plugin.function_exists("data_export") && plugin.function_exists("data_delete");
            if lifecycle {
                if let Err(error) = base
                    .db
                    .lifecycle_register_blocking(&worker_name, now_secs())
                {
                    base.log.error(
                        "modules",
                        format!("{worker_name}: cannot register lifecycle hooks: {error}"),
                    );
                }
            }
            let hooks = (
                plugin.function_exists("on_message"),
                plugin.function_exists("on_event"),
            );
            let _ = ready_tx.send(Ok((commands, settings, achievements, lifecycle, hooks)));
            base.log
                .info("modules", format!("loaded module '{worker_name}'"));
            while let Ok(msg) = rx.recv() {
                let gameplay = matches!(
                    &msg,
                    WorkerMsg::Event(_)
                        | WorkerMsg::Capture { .. }
                        | WorkerMsg::Scheduled { .. }
                        | WorkerMsg::AdminCommand { .. }
                );
                let gate = operator_control::gate(&worker_name);
                let _guard = gameplay.then(|| gate.read().unwrap());
                if gameplay
                    && (!operator_control::enabled(&base.db, &worker_name)
                        || !initialize_worker(&mut plugin, &base, &worker_name, &mut initialized))
                {
                    match msg {
                        WorkerMsg::Capture { reply, .. } => {
                            let _ = reply.send(Vec::new());
                        }
                        WorkerMsg::Scheduled { completion, .. } => completion.finish(false),
                        WorkerMsg::AdminCommand { reply, .. } => {
                            let _ = reply
                                .send(Err("module is disabled or initialization failed".into()));
                        }
                        _ => {}
                    }
                    continue;
                }
                match msg {
                    WorkerMsg::Event(env) => {
                        dispatch_one(&mut plugin, &base, &worker_name, &env);
                    }
                    WorkerMsg::Capture { envelope, reply } => {
                        CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
                        dispatch_one(&mut plugin, &base, &worker_name, &envelope);
                        let lines = CAPTURE
                            .with(|capture| capture.borrow_mut().take())
                            .unwrap_or_default();
                        let _ = reply.send(lines);
                    }
                    WorkerMsg::Scheduled {
                        envelope,
                        completion,
                    } => {
                        let succeeded = dispatch_one(&mut plugin, &base, &worker_name, &envelope);
                        completion.finish(succeeded);
                    }
                    WorkerMsg::DataExport { request, reply } => {
                        let result = call_data_export(&mut plugin, &request)
                            .map_err(|_| "lifecycle export hook failed".to_string());
                        let _ = reply.send(result);
                    }
                    WorkerMsg::DataDelete { request, reply } => {
                        let result = call_data_delete(&mut plugin, &request)
                            .map_err(|_| "lifecycle deletion hook failed".to_string());
                        let _ = reply.send(result);
                    }
                    WorkerMsg::AdminCommand { request, reply } => {
                        let result = if gameplay_enabled(&base, &worker_name, &request.server, None)
                        {
                            call_admin_command(&mut plugin, &request)
                        } else {
                            Err("gameplay is disabled on this network".into())
                        };
                        let _ = reply.send(result);
                    }
                    WorkerMsg::Shutdown => break,
                }
            }
        })
        .unwrap_or_else(|e| panic!("spawn worker for {name}: {e}"));
    match ready_rx.recv_timeout(std::time::Duration::from_secs(25)) {
        Ok(Ok((commands, settings, achievements, lifecycle, hooks))) => {
            senders.lock().unwrap().insert(name.clone(), tx.clone());
            let capabilities = load_capabilities(&base_capabilities_path, &name, &startup_log);
            Some(Worker {
                on_message: hooks.0,
                on_event: hooks.1,
                join_events: capabilities.contains("join_events"),
                action_events: capabilities.contains("action_events"),
                name,
                commands,
                settings,
                achievements,
                lifecycle,
                tx,
            })
        }
        Ok(Err(error)) => {
            startup_log.error(
                "modules",
                format!("module '{name}' failed to start: {error}"),
            );
            None
        }
        Err(error) => {
            startup_log.error(
                "modules",
                format!("module '{name}' startup handshake failed: {error}"),
            );
            None
        }
    }
}

fn read_command_manifest(plugin: &mut extism::Plugin) -> Result<Vec<CommandSpec>> {
    if !plugin.function_exists("commands") {
        return Ok(Vec::new());
    }
    let raw = plugin.call::<&str, &str>("commands", "")?;
    let manifest: CommandManifest = serde_json::from_str(raw)?;
    if manifest.version != COMMAND_MANIFEST_VERSION {
        anyhow::bail!(
            "unsupported command manifest version {} (host supports {})",
            manifest.version,
            COMMAND_MANIFEST_VERSION
        );
    }
    Ok(manifest.commands)
}

fn read_settings_manifest(plugin: &mut extism::Plugin) -> Result<Vec<SettingSpec>> {
    if !plugin.function_exists("settings") {
        return Ok(Vec::new());
    }
    let raw = plugin.call::<&str, &str>("settings", "")?;
    let manifest: SettingsManifest = serde_json::from_str(raw)?;
    if manifest.version != SETTINGS_MANIFEST_VERSION {
        anyhow::bail!(
            "unsupported settings manifest version {} (host supports {})",
            manifest.version,
            SETTINGS_MANIFEST_VERSION
        );
    }
    Ok(manifest.settings)
}

fn read_achievement_manifest(
    plugin: &mut extism::Plugin,
    module: &str,
) -> Result<Option<AchievementManifest>> {
    if !plugin.function_exists("achievements") {
        return Ok(None);
    }
    let raw = plugin.call::<&str, &str>("achievements", "")?;
    let manifest: AchievementManifest = serde_json::from_str(raw)?;
    if manifest.version != jeeves_abi::ACHIEVEMENT_MANIFEST_VERSION {
        anyhow::bail!(
            "unsupported achievement manifest version {}",
            manifest.version
        );
    }
    crate::db::validate_achievement_manifest(module, &manifest)?;
    Ok(Some(manifest))
}

fn run_achievement_backfills(
    plugin: &mut extism::Plugin,
    base: &ModuleBase,
    module: &str,
    manifest: &AchievementManifest,
) -> Result<()> {
    if !plugin.function_exists("achievement_backfill") {
        return Ok(());
    }
    let module_gate = operator_control::gate(module);
    let _module_guard = module_gate.read().unwrap();
    if !operator_control::enabled(&base.db, module) {
        return Ok(());
    }
    let entries = base.db.kv_list_module_blocking(module)?;
    for server in base
        .db
        .load_servers_blocking()?
        .into_iter()
        .filter(|server| server.enabled)
    {
        if !gameplay_enabled(base, module, &server.label, None) {
            continue;
        }
        let previous_version = base
            .db
            .achievement_backfill_version_blocking(&server.label, module)?;
        if previous_version >= manifest.catalog_version {
            continue;
        }
        let request = AchievementBackfillRequest {
            server: server.label.clone(),
            entries: entries.clone(),
            previous_version,
            catalog_version: manifest.catalog_version,
        };
        let input = serde_json::to_string(&request)?;
        let raw = plugin.call::<&str, &str>("achievement_backfill", &input)?;
        let response: AchievementBackfillResponse = serde_json::from_str(raw)?;
        base.db.achievement_backfill_apply_blocking(
            &server.label,
            module,
            manifest.clone(),
            response.values,
            now_secs(),
        )?;
    }
    Ok(())
}

fn call_data_export(
    plugin: &mut extism::Plugin,
    request: &ModuleDataRequest,
) -> Result<ModuleDataResponse> {
    let input = serde_json::to_string(request)?;
    let raw = plugin.call::<&str, &str>("data_export", &input)?;
    let response: ModuleDataResponse = serde_json::from_str(raw)?;
    if response.version != DATA_LIFECYCLE_VERSION {
        anyhow::bail!(
            "unsupported lifecycle response version {}",
            response.version
        );
    }
    Ok(response)
}

fn call_data_delete(
    plugin: &mut extism::Plugin,
    request: &ModuleDataRequest,
) -> Result<ModuleDataDeletePlan> {
    let input = serde_json::to_string(request)?;
    let raw = plugin.call::<&str, &str>("data_delete", &input)?;
    let response: ModuleDataDeletePlan = serde_json::from_str(raw)?;
    if response.version != DATA_LIFECYCLE_VERSION {
        anyhow::bail!(
            "unsupported lifecycle response version {}",
            response.version
        );
    }
    Ok(response)
}

fn call_admin_command(
    plugin: &mut extism::Plugin,
    request: &ModuleAdminCommandRequest,
) -> Result<ModuleAdminCommandResponse, String> {
    if !plugin.function_exists("admin_command") {
        return Err("module does not expose admin commands".into());
    }
    let input = serde_json::to_string(request).map_err(|error| error.to_string())?;
    let raw = plugin
        .call::<&str, &str>("admin_command", &input)
        .map_err(|error| error.to_string())?;
    serde_json::from_str(raw).map_err(|error| format!("invalid admin command response: {error}"))
}

fn lifecycle_request(
    base: &ModuleBase,
    worker: &Worker,
    subject: &DataSubject,
    aliases: &[String],
) -> Result<ModuleDataRequest> {
    Ok(ModuleDataRequest {
        version: DATA_LIFECYCLE_VERSION,
        subject: subject.clone(),
        aliases: aliases.to_vec(),
        entries: base.db.kv_list_module_blocking(&worker.name)?,
    })
}

fn collect_module_exports(
    workers: &[Worker],
    base: &ModuleBase,
    subject: &DataSubject,
    aliases: &[String],
) -> Result<Vec<ModuleDataExport>> {
    let mut exports = Vec::new();
    for module in base.db.lifecycle_modules_blocking()? {
        if !workers
            .iter()
            .any(|worker| worker.name == module && worker.lifecycle)
        {
            anyhow::bail!("waiting for lifecycle module '{module}'");
        }
    }
    for worker in workers.iter().filter(|worker| worker.lifecycle) {
        let request = lifecycle_request(base, worker, subject, aliases)?;
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        worker
            .tx
            .send(WorkerMsg::DataExport {
                request,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("{} lifecycle worker stopped", worker.name))?;
        let response = reply_rx
            .recv_timeout(std::time::Duration::from_secs(21))
            .map_err(|error| anyhow::anyhow!("{} lifecycle export: {error}", worker.name))?
            .map_err(|error| anyhow::anyhow!("{} lifecycle export: {error}", worker.name))?;
        if !response.data.is_null() {
            exports.push(ModuleDataExport {
                module: worker.name.clone(),
                data: response.data,
            });
        }
    }
    Ok(exports)
}

fn inspect_profile_modules(
    workers: &[Worker],
    base: &ModuleBase,
    server: &str,
    profile_id: &str,
) -> Result<Vec<ProfileModuleData>> {
    let (aliases, _) = base
        .db
        .profile_identity_links_blocking(server, profile_id)?;
    let aliases = aliases
        .into_iter()
        .map(|alias| alias.nick)
        .collect::<Vec<_>>();
    let subject = DataSubject {
        server: server.into(),
        profile_id: profile_id.into(),
    };
    let mut modules = base.db.lifecycle_modules_blocking()?;
    modules.extend(
        workers
            .iter()
            .filter(|worker| worker.lifecycle)
            .map(|worker| worker.name.clone()),
    );
    modules.sort();
    modules.dedup();

    let mut output = Vec::with_capacity(modules.len());
    for module in modules {
        let Some(worker) = workers
            .iter()
            .find(|worker| worker.name == module && worker.lifecycle)
        else {
            output.push(ProfileModuleData {
                module,
                data: None,
                error: Some("module is not currently loaded".into()),
            });
            continue;
        };
        let request = lifecycle_request(base, worker, &subject, &aliases)?;
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        let result = worker
            .tx
            .send(WorkerMsg::DataExport {
                request,
                reply: reply_tx,
            })
            .map_err(|_| "module worker stopped".to_string())
            .and_then(|()| {
                reply_rx
                    .recv_timeout(std::time::Duration::from_secs(21))
                    .map_err(|_| "module inspection timed out".to_string())?
            });
        match result {
            Ok(response) => output.push(ProfileModuleData {
                module,
                data: (!response.data.is_null()).then_some(response.data),
                error: None,
            }),
            Err(error) => output.push(ProfileModuleData {
                module,
                data: None,
                error: Some(error),
            }),
        }
    }
    Ok(output)
}

fn plan_profile_module_reset(
    workers: &[Worker],
    base: &ModuleBase,
    server: &str,
    profile_id: &str,
    module: &str,
) -> Result<ProfileModuleResetPlan> {
    let worker = workers
        .iter()
        .find(|worker| worker.name == module && worker.lifecycle)
        .ok_or_else(|| anyhow::anyhow!("module '{module}' is not currently available"))?;
    let (aliases, _) = base
        .db
        .profile_identity_links_blocking(server, profile_id)?;
    let aliases = aliases
        .into_iter()
        .map(|alias| alias.nick)
        .collect::<Vec<_>>();
    let subject = DataSubject {
        server: server.into(),
        profile_id: profile_id.into(),
    };
    let request = lifecycle_request(base, worker, &subject, &aliases)?;
    let expected_entries = request.entries.clone();
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    worker
        .tx
        .send(WorkerMsg::DataDelete {
            request,
            reply: reply_tx,
        })
        .map_err(|_| anyhow::anyhow!("module '{module}' worker stopped"))?;
    let plan = reply_rx
        .recv_timeout(std::time::Duration::from_secs(21))
        .map_err(|error| anyhow::anyhow!("module reset preview timed out: {error}"))?
        .map_err(|error| anyhow::anyhow!("module reset preview failed: {error}"))?;
    Ok(ProfileModuleResetPlan {
        module: module.into(),
        profile_id: profile_id.into(),
        expected_entries,
        mutations: plan.mutations,
    })
}

fn process_deletion(workers: &[Worker], base: &ModuleBase, job: &DataDeletionJob) -> Result<bool> {
    let (aliases, _) = base
        .db
        .profile_identity_links_blocking(&job.server, &job.profile_id)?;
    let aliases = aliases
        .into_iter()
        .map(|alias| alias.nick)
        .collect::<Vec<_>>();
    // Buffered chat is volatile but still personal data: drop it at once (idempotent).
    base.recent.purge(&job.server, &job.profile_id, &aliases);
    let subject = DataSubject {
        server: job.server.clone(),
        profile_id: job.profile_id.clone(),
    };

    for module in base.db.deletion_module_pending_blocking(&job.id)? {
        let Some(worker) = workers
            .iter()
            .find(|worker| worker.name == module && worker.lifecycle)
        else {
            anyhow::bail!("waiting for lifecycle module '{module}'");
        };
        let request = lifecycle_request(base, worker, &subject, &aliases)?;
        let allowed_keys = request
            .entries
            .iter()
            .map(|entry| entry.key.clone())
            .collect();
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        worker
            .tx
            .send(WorkerMsg::DataDelete {
                request,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("{module} lifecycle worker stopped"))?;
        let plan = reply_rx
            .recv_timeout(std::time::Duration::from_secs(21))
            .map_err(|error| anyhow::anyhow!("{module} lifecycle deletion: {error}"))?
            .map_err(|error| anyhow::anyhow!("{module} lifecycle deletion: {error}"))?;
        base.db
            .kv_apply_module_blocking(&module, allowed_keys, plan.mutations)?;
        base.db.deletion_module_done_blocking(&job.id, &module)?;
    }

    if base
        .db
        .deletion_module_pending_blocking(&job.id)?
        .is_empty()
    {
        base.db
            .deletion_finish_blocking(&job.id, &job.server, &job.profile_id, now_secs())?;
        return Ok(true);
    }
    Ok(false)
}

fn resume_deletions(workers: &[Worker], base: &ModuleBase) {
    let jobs = match base.db.deletion_pending_blocking() {
        Ok(jobs) => jobs,
        Err(error) => {
            base.log
                .error("data", format!("cannot load deletion journal: {error}"));
            return;
        }
    };
    for job in jobs {
        match process_deletion(workers, base, &job) {
            Ok(true) => base
                .log
                .info("data", format!("deletion {} completed", job.id)),
            Ok(false) => {}
            Err(error) => {
                let message = error.to_string();
                let _ = base
                    .db
                    .deletion_fail_blocking(&job.id, &message, now_secs());
                base.log.error(
                    "data",
                    format!("deletion {} remains pending: {message}", job.id),
                );
            }
        }
    }
}

fn themed_data(base: &ModuleBase, key: &str, default: &str, vars: &[(&str, &str)]) -> String {
    base.theme.lock().unwrap().resolve(
        "data",
        key,
        &[default.to_string()],
        &vars
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect::<Vec<_>>(),
    )
}

fn send_pm(base: &ModuleBase, server: &str, nick: &str, text: String) {
    let sender = base.registry.lock().unwrap().get(server).cloned();
    let Some(sender) = sender else {
        base.log.error(
            "data",
            "cannot send lifecycle response: network unavailable",
        );
        return;
    };
    if let Err(error) = sender.blocking_send(TransportAction::Privmsg {
        target: nick.to_string(),
        text,
    }) {
        base.log
            .error("data", format!("cannot send lifecycle response: {error}"));
    }
}

fn lifecycle_command(base: &ModuleBase, text: &str) -> Option<String> {
    let token = text.split_whitespace().next()?;
    let target = base.commands.lock().unwrap().resolve(token)?;
    (target.module == "data").then_some(target.canonical)
}

fn handle_lifecycle_command(
    workers: &[Worker],
    base: &ModuleBase,
    env: &EventEnvelope,
    export_cooldowns: &mut HashMap<(String, String), std::time::Instant>,
) -> bool {
    let Event::Message(message) = &env.event else {
        return false;
    };
    let Some(command) = lifecycle_command(base, message.text.trim()) else {
        return false;
    };
    let nick = message.nick.as_str();
    if !message.is_private {
        send_pm(
            base,
            &env.server,
            nick,
            themed_data(
                base,
                "private_only",
                "For privacy, please send that command to me in a private message.",
                &[],
            ),
        );
        return true;
    }

    let result = if command == "mydata" {
        handle_mydata(workers, base, env, message, export_cooldowns)
    } else if command == "data" {
        handle_admin_data(workers, base, env, message)
    } else {
        Ok(())
    };
    if let Err(error) = result {
        base.log
            .error("data", format!("lifecycle command failed: {error}"));
        send_pm(
            base,
            &env.server,
            nick,
            themed_data(
                base,
                "error",
                "I couldn't complete that data request. The operator can inspect the error log.",
                &[],
            ),
        );
    }
    true
}

fn handle_mydata(
    workers: &[Worker],
    base: &ModuleBase,
    env: &EventEnvelope,
    message: &jeeves_abi::MessagePayload,
    export_cooldowns: &mut HashMap<(String, String), std::time::Instant>,
) -> Result<()> {
    let arg = message
        .text
        .split_once(char::is_whitespace)
        .map(|(_, arg)| arg.trim())
        .unwrap_or("summary");
    match arg
        .split_whitespace()
        .next()
        .unwrap_or("summary")
        .to_ascii_lowercase()
        .as_str()
    {
        "summary" => send_data_summary(workers, base, &env.server, &message.nick, &message.nick),
        "export" => {
            let profile = base
                .db
                .profile_get_blocking(&env.server, &message.nick)?
                .ok_or_else(|| anyhow::anyhow!("unknown profile"))?;
            let key = (env.server.clone(), profile.id);
            let now = std::time::Instant::now();
            export_cooldowns
                .retain(|_, used| now.duration_since(*used) < std::time::Duration::from_secs(60));
            match export_cooldowns.entry(key) {
                std::collections::hash_map::Entry::Occupied(_) => {
                    send_pm(
                        base,
                        &env.server,
                        &message.nick,
                        themed_data(
                            base,
                            "export_cooldown",
                            "Please wait a minute before requesting another data export.",
                            &[],
                        ),
                    );
                    Ok(())
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(now);
                    send_data_export(workers, base, &env.server, &message.nick, &message.nick)
                }
            }
        }
        "delete" => initiate_deletion(
            base,
            &env.server,
            &message.nick,
            &message.user_id,
            &message.nick,
            "!mydata",
        ),
        "confirm" => {
            let token = arg.split_whitespace().nth(1).unwrap_or("");
            confirm_deletion(
                workers,
                base,
                &env.server,
                &message.nick,
                &message.user_id,
                token,
                false,
            )
        }
        _ => {
            send_pm(
                base,
                &env.server,
                &message.nick,
                themed_data(
                    base,
                    "usage",
                    "Usage: !mydata [summary | export | delete | confirm <token>]",
                    &[],
                ),
            );
            Ok(())
        }
    }
}

fn handle_admin_data(
    workers: &[Worker],
    base: &ModuleBase,
    env: &EventEnvelope,
    message: &jeeves_abi::MessagePayload,
) -> Result<()> {
    if !message
        .role
        .is_some_and(|role| role.satisfies(Role::SuperAdmin))
    {
        send_pm(
            base,
            &env.server,
            &message.nick,
            themed_data(
                base,
                "denied",
                "This command is restricted to super-admins.",
                &[],
            ),
        );
        return Ok(());
    }
    let args = message
        .text
        .split_once(char::is_whitespace)
        .map(|(_, args)| args.trim())
        .unwrap_or("");
    let parts = args.split_whitespace().collect::<Vec<_>>();
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("confirm"))
    {
        return confirm_deletion(
            workers,
            base,
            &env.server,
            &message.nick,
            &message.user_id,
            parts.get(1).copied().unwrap_or(""),
            true,
        );
    }
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("pending"))
    {
        return send_pending_deletions(base, &env.server, &message.nick);
    }
    let (Some(target), Some(action)) = (parts.first(), parts.get(1)) else {
        send_pm(
            base,
            &env.server,
            &message.nick,
            themed_data(
                base,
                "admin_usage",
                "Usage: !data <nick> <summary | export | delete> | !data confirm <token> | !data pending",
                &[],
            ),
        );
        return Ok(());
    };
    match action.to_ascii_lowercase().as_str() {
        "summary" => send_data_summary(workers, base, &env.server, target, &message.nick),
        "export" => send_data_export(workers, base, &env.server, target, &message.nick),
        "delete" => initiate_deletion(
            base,
            &env.server,
            target,
            &message.user_id,
            &message.nick,
            "!data",
        ),
        _ => {
            send_pm(
                base,
                &env.server,
                &message.nick,
                themed_data(
                    base,
                    "admin_usage",
                    "Usage: !data <nick> <summary | export | delete> | !data confirm <token> | !data pending",
                    &[],
                ),
            );
            Ok(())
        }
    }
}

fn send_pending_deletions(base: &ModuleBase, server: &str, recipient: &str) -> Result<()> {
    let jobs = base.db.deletion_pending_blocking()?;
    let mut entries = Vec::new();
    for job in jobs.iter().take(3) {
        let remaining = base.db.deletion_module_pending_blocking(&job.id)?.len();
        entries.push(format!(
            "{} ({}, {} modules remaining)",
            job.id, job.status, remaining
        ));
    }
    let detail = if entries.is_empty() {
        "none".to_string()
    } else {
        entries.join("; ")
    };
    send_pm(
        base,
        server,
        recipient,
        themed_data(
            base,
            "pending",
            "Active deletion workflows: {detail}",
            &[("detail", &detail)],
        ),
    );
    Ok(())
}

fn collect_full_export(
    workers: &[Worker],
    base: &ModuleBase,
    server: &str,
    target: &str,
) -> Result<jeeves_abi::ProfileDataExport> {
    let mut export = data_lifecycle::collect_profile_blocking(&base.db, server, target)?;
    let aliases = export
        .aliases
        .iter()
        .map(|alias| alias.nick.clone())
        .collect::<Vec<_>>();
    export.modules = collect_module_exports(workers, base, &export.subject, &aliases)?;
    Ok(export)
}

fn send_data_summary(
    workers: &[Worker],
    base: &ModuleBase,
    server: &str,
    target: &str,
    recipient: &str,
) -> Result<()> {
    let export = collect_full_export(workers, base, server, target)?;
    let fields = [
        export.profile.title.is_some(),
        export.profile.birthday.is_some(),
        export.profile.pronoun_subject.is_some(),
        export.profile.location_display.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count();
    let detail = format!("{} profile fields, {} nick aliases, {} account bindings, {} scheduled items, and {} module data sections", fields, export.aliases.len(), export.accounts.len(), export.scheduled_jobs.len(), export.modules.len());
    send_pm(
        base,
        server,
        recipient,
        themed_data(
            base,
            "summary",
            "Stored data for {target}: {detail}.",
            &[("target", target), ("detail", &detail)],
        ),
    );
    Ok(())
}

fn send_data_export(
    workers: &[Worker],
    base: &ModuleBase,
    server: &str,
    target: &str,
    recipient: &str,
) -> Result<()> {
    let export = collect_full_export(workers, base, server, target)?;
    let path = data_lifecycle::write_private_json(&base.export_dir, &export)?;
    let path = path.display().to_string();
    send_pm(
        base,
        server,
        recipient,
        themed_data(
            base,
            "exported",
            "Your data export has been written for the operator: {path}",
            &[("path", &path)],
        ),
    );
    Ok(())
}

fn initiate_deletion(
    base: &ModuleBase,
    server: &str,
    target: &str,
    requester_id: &str,
    recipient: &str,
    confirm_command: &str,
) -> Result<()> {
    let profile = base
        .db
        .profile_get_blocking(server, target)?
        .ok_or_else(|| anyhow::anyhow!("unknown profile"))?;
    let id = uuid::Uuid::new_v4().to_string();
    let token = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let now = now_secs();
    base.db.deletion_create_blocking(
        DataDeletionJob {
            id,
            server: server.to_string(),
            profile_id: profile.id,
            requester_profile_id: requester_id.to_string(),
            status: "awaiting_confirmation".into(),
            confirmation_token: token.clone(),
            confirmation_expires_at: now + 10 * 60,
            created_at: now,
            updated_at: now,
            last_error: None,
        },
        base.db.lifecycle_modules_blocking()?,
    )?;
    send_pm(
        base,
        server,
        recipient,
        themed_data(
            base,
            "confirm_delete",
            "This permanently deletes live data. Confirm within 10 minutes with: {command}",
            &[("command", &format!("{confirm_command} confirm {token}"))],
        ),
    );
    Ok(())
}

fn confirm_deletion(
    workers: &[Worker],
    base: &ModuleBase,
    server: &str,
    recipient: &str,
    requester_id: &str,
    token: &str,
    allow_other_profile: bool,
) -> Result<()> {
    let Some(job) =
        base.db
            .deletion_confirm_blocking(token, requester_id, allow_other_profile, now_secs())?
    else {
        send_pm(
            base,
            server,
            recipient,
            themed_data(
                base,
                "invalid_confirmation",
                "That confirmation is invalid or expired.",
                &[],
            ),
        );
        return Ok(());
    };
    match process_deletion(workers, base, &job) {
        Ok(true) => send_pm(
            base,
            server,
            recipient,
            themed_data(
                base,
                "deleted",
                "The live profile data has been deleted.",
                &[],
            ),
        ),
        Ok(false) => send_pm(
            base,
            server,
            recipient,
            themed_data(
                base,
                "deletion_pending",
                "Deletion is recorded and will resume automatically.",
                &[],
            ),
        ),
        Err(error) => {
            base.db
                .deletion_fail_blocking(&job.id, &error.to_string(), now_secs())?;
            base.log.error(
                "data",
                format!("deletion {} remains pending: {error}", job.id),
            );
            send_pm(
                base,
                server,
                recipient,
                themed_data(
                    base,
                    "deletion_pending",
                    "Deletion is recorded and will resume automatically.",
                    &[],
                ),
            );
        }
    }
    Ok(())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Dispatch without blocking the other modules. A full worker queue means only that module is
/// behind; its event is dropped and reported in a rate-limited summary.
fn dispatch(plugins: &[Worker], base: &ModuleBase, env: &EventEnvelope) {
    let target = match &env.event {
        // An action is never a command, whatever it says.
        Event::Message(message) if message.is_action => None,
        Event::Message(message) => message
            .text
            .split_whitespace()
            .next()
            .and_then(|token| base.commands.lock().unwrap().resolve(token)),
        _ => None,
    };
    if let Event::Message(message) = &env.event {
        // Actions stay out of the recent-lines buffer: its readers (s///, quotes, the AI) expect
        // things people said.
        if !message.is_private && !message.is_action {
            base.recent.record(
                &env.server,
                &message.target,
                RecentLine {
                    user_id: message.user_id.clone(),
                    nick: message.nick.clone(),
                    display: message.display.clone(),
                    text: message.text.trim().to_string(),
                    timestamp: now_secs(),
                    is_command: target.is_some(),
                },
            );
        }
    }
    let original = Arc::new(env.clone());
    let canonical = target
        .as_ref()
        .map(|target| Arc::new(canonicalized_event(env, target)));
    let mut dropped = Vec::new();
    for worker in plugins {
        if !match &env.event {
            Event::Message(_) => worker.on_message,
            _ => worker.on_event,
        } {
            continue;
        }
        if matches!(env.event, Event::UserJoined { .. }) && !worker.join_events {
            continue;
        }
        if matches!(&env.event, Event::Message(message) if message.is_action)
            && !worker.action_events
        {
            continue;
        }
        let channel = match &env.event {
            Event::Message(message) if !message.is_private => Some(message.target.as_str()),
            Event::UserJoined { channel, .. } => Some(channel.as_str()),
            _ => None,
        };
        let enabled = base
            .settings
            .lock()
            .unwrap()
            .effective(&worker.name, "enabled", Some(&env.server), channel)
            .is_none_or(|value| value == "true");
        // `enabled` gates ambient traffic, but an explicitly targeted command remains usable.
        // This lets modules such as hunt and youtube keep passive announcements opt-in
        // without also making their manual commands disappear.
        let is_targeted_command = target
            .as_ref()
            .is_some_and(|target| target.module == worker.name);
        // A recognized PM command belongs to one module. Do not let other modules mistake the
        // raw command for their own menu input; unknown PM text still reaches every module.
        if matches!(&env.event, Event::Message(message) if message.is_private)
            && target.is_some()
            && !is_targeted_command
        {
            continue;
        }
        if !enabled && !is_targeted_command {
            continue;
        }
        if is_targeted_command && base.local_rules.should_drop(env, &worker.name) {
            continue;
        }
        let event = match (&target, &canonical) {
            (Some(target), Some(canonical)) if target.module == worker.name => canonical.clone(),
            _ => original.clone(),
        };
        if worker.tx.try_send(WorkerMsg::Event(event)).is_err() {
            dropped.push(worker.name.clone());
        }
    }
    if let Some(report) = base
        .event_drops
        .lock()
        .unwrap()
        .report(dropped, std::time::Instant::now())
    {
        base.log.error("modules", report);
    }
}

fn dispatch_scheduled(workers: &[Worker], base: &ModuleBase, delivery: ScheduledDelivery) {
    if let Some(profile_id) = delivery.completion.owner_profile_id() {
        match base
            .db
            .profile_is_ignored_blocking(&delivery.envelope.server, profile_id)
        {
            Ok(true) => {
                delivery.completion.finish(false);
                return;
            }
            Ok(false) => {}
            Err(error) => {
                base.log.error(
                    "modules",
                    format!("scheduled ignore lookup failed: {error}"),
                );
                delivery.completion.finish(false);
                return;
            }
        }
    }
    // A persisted timer is explicit module-owned work, not ambient message traffic. Deliver it
    // even when the module's ambient `enabled` setting is false so manual workflows can finish
    // (for example, reminder deliveries and social-hug rejection windows). Handlers for spontaneous
    // work remain responsible for checking their relevant setting before producing output.
    let worker = workers.iter().find(|worker| worker.name == delivery.module);
    let Some(worker) = worker else {
        delivery.completion.finish(false);
        return;
    };
    let message = WorkerMsg::Scheduled {
        envelope: Arc::new(delivery.envelope),
        completion: delivery.completion,
    };
    if let Err(
        std::sync::mpsc::TrySendError::Full(WorkerMsg::Scheduled { completion, .. })
        | std::sync::mpsc::TrySendError::Disconnected(WorkerMsg::Scheduled { completion, .. }),
    ) = worker.tx.try_send(message)
    {
        completion.finish(false);
    }
}

// These games apply scoped enablement to direct gameplay as well as ambient traffic.
fn gameplay_enabled(base: &ModuleBase, module: &str, server: &str, channel: Option<&str>) -> bool {
    !matches!(module, "fishing" | "exposure")
        || base
            .settings
            .lock()
            .unwrap()
            .effective(module, "enabled", Some(server), channel)
            .is_none_or(|value| value == "true")
}

fn dispatch_one(
    plugin: &mut extism::Plugin,
    base: &ModuleBase,
    name: &str,
    env: &EventEnvelope,
) -> bool {
    let channel = match &env.event {
        Event::Message(msg) if !msg.is_private => Some(msg.target.as_str()),
        _ => None,
    };
    if !gameplay_enabled(base, name, &env.server, channel) {
        return false;
    }
    let hook = match env.event {
        Event::Message(_) => "on_message",
        _ => "on_event",
    };
    let payload = match serde_json::to_string(env) {
        Ok(p) => p,
        Err(e) => {
            base.log
                .error("modules", format!("event serialize failed: {e}"));
            return false;
        }
    };
    if !plugin.function_exists(hook) {
        return false;
    }
    match plugin.call::<&str, &str>(hook, &payload) {
        Ok(_) => true,
        Err(error) => {
            base.log
                .error("modules", format!("{name}: {hook} failed: {error}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jeeves_abi::MessagePayload;
    use std::fs;
    use std::time::Duration;

    #[test]
    fn dropped_events_are_aggregated_and_rate_limited() {
        let mut drops = EventDrops::default();
        let now = std::time::Instant::now();
        let first = drops
            .report(vec!["animal".into(), "dice".into()], now)
            .unwrap();
        assert!(first.contains("animal: 1, dice: 1"));
        for _ in 0..100 {
            assert!(drops
                .report(vec!["dice".into()], now + Duration::from_secs(1))
                .is_none());
        }
        // Even after overload ends, the next event flushes the suppressed counts.
        let summary = drops
            .report(Vec::new(), now + Duration::from_secs(30))
            .unwrap();
        assert!(summary.contains("dice: 100"));
        assert!(drops
            .report(Vec::new(), now + Duration::from_secs(60))
            .is_none());
    }

    fn envelope(server: &str, text: &str, is_private: bool) -> EventEnvelope {
        EventEnvelope {
            server: server.into(),
            event: Event::Message(MessagePayload {
                user_id: String::new(),
                nick: "tester".into(),
                display: "tester".into(),
                user: "u".into(),
                host: "h".into(),
                target: if is_private {
                    "jeeves".into()
                } else {
                    "#chan".into()
                },
                text: text.into(),
                is_private,
                tags: Vec::new(),
                role: Some(jeeves_abi::Role::SuperAdmin),
                honorific: String::new(),
                is_action: false,
            }),
        }
    }

    fn test_scheduler(db: &DbHandle, log: &LogBus) -> SchedulerHandle {
        let (deliveries, _rx) = mpsc::channel(1);
        SchedulerHandle::spawn(db.clone(), deliveries, log.clone())
    }

    fn lifecycle_test_base() -> (ModuleBase, mpsc::Receiver<TransportAction>) {
        let db = DbHandle::open(":memory:").unwrap();
        let log = LogBus::new(8);
        let (control, _) = mpsc::channel(1);
        let (actions, rx) = mpsc::channel(8);
        let registry = Arc::new(Mutex::new(HashMap::from([("net".into(), actions)])));
        let scheduler = test_scheduler(&db, &log);
        let base = ModuleBase {
            registry,
            control,
            db,
            log,
            theme: crate::theme::ThemeStore::open(
                std::env::temp_dir()
                    .join(format!("jeeves-data-theme-{}.toml", uuid::Uuid::new_v4())),
            ),
            names: Arc::new(Mutex::new(Vec::new())),
            commands: CommandRegistry::shared(),
            recent: crate::recent::RecentLines::shared(),
            achievements: Arc::new(Mutex::new(HashMap::new())),
            achievement_announcements: Arc::new(Mutex::new(HashMap::new())),
            settings: SettingRegistry::shared(),
            scheduler,
            capabilities_path: PathBuf::new(),
            local_rules: LocalRules::default(),
            export_dir: std::env::temp_dir()
                .join(format!("jeeves-lifecycle-test-{}", uuid::Uuid::new_v4())),
            senders: Arc::new(Mutex::new(HashMap::new())),
            event_drops: Arc::default(),
        };
        publish_commands(&base, &[]);
        (base, rx)
    }

    #[test]
    fn operator_module_switch_is_global_persistent_and_waits_for_work() {
        let (mut base, _actions) = lifecycle_test_base();
        let path =
            std::env::temp_dir().join(format!("jeeves-module-switch-{}.db", uuid::Uuid::new_v4()));
        base.db = DbHandle::open(path.to_str().unwrap()).unwrap();
        let worker = Worker {
            on_message: true,
            on_event: true,
            name: "dice".into(),
            commands: vec![],
            settings: vec![],
            achievements: None,
            lifecycle: false,
            join_events: false,
            action_events: false,
            tx: std::sync::mpsc::sync_channel(1).0,
        };
        let workers = vec![worker];
        assert!(operator_control::enabled(&base.db, "dice"));
        assert!(operator_control::command(&base, &workers, "missing", Some(false)).is_err());
        assert!(operator_control::command(&base, &workers, "../dice", Some(false)).is_err());
        base.db
            .kv_set_blocking("dice", "important", "preserved")
            .unwrap();
        let gate = operator_control::gate("dice");
        let in_flight = gate.read().unwrap();
        let (started, start_rx) = std::sync::mpsc::sync_channel(1);
        let (done, done_rx) = std::sync::mpsc::sync_channel(1);
        let operator_base = base.clone();
        let thread = std::thread::spawn(move || {
            started.send(()).unwrap();
            done.send(operator_control::command(
                &operator_base,
                &workers,
                "dice",
                Some(false),
            ))
            .unwrap();
        });
        start_rx.recv().unwrap();
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(in_flight);
        assert!(done_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
            .contains("disabled globally"));
        thread.join().unwrap();
        assert!(!operator_control::enabled(&base.db, "dice"));
        let reopened = DbHandle::open(path.to_str().unwrap()).unwrap();
        assert!(!operator_control::enabled(&reopened, "dice"));
        assert!(operator_control::enabled(&reopened, "weather"));
        assert_eq!(
            base.db
                .kv_get_blocking("dice", "important")
                .unwrap()
                .as_deref(),
            Some("preserved")
        );
        // A saved pause can be reversed even while the module file is absent.
        assert!(operator_control::command(&base, &[], "dice", Some(true))
            .unwrap()
            .contains("enabled globally"));
        assert!(operator_control::enabled(&base.db, "dice"));
        base.db
            .config_set_blocking("module.operator.dice", Some("invalid"))
            .unwrap();
        assert!(!operator_control::enabled(&base.db, "dice"));
    }

    #[test]
    fn fishing_and_exposure_wasm_run_independently() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules-src/exposure/target/wasm32-unknown-unknown/release/exposure.wasm"
        ));
        let fishing_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules-src/fishing/target/wasm32-unknown-unknown/release/fishing.wasm"
        ));
        if !path.exists() || !fishing_path.exists() {
            eprintln!("skipping: build Fishing and Exposure WASM first");
            return;
        }
        let (mut base, _actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let profile = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let mut logs = base.log.subscribe();
        let worker = spawn_worker(path, "exposure".into(), base.clone()).unwrap_or_else(|| {
            let mut messages = Vec::new();
            while let Ok(event) = logs.try_recv() {
                messages.push(event.message);
            }
            panic!("Exposure failed to load: {}", messages.join("; "));
        });
        let fishing = spawn_worker(fishing_path, "fishing".into(), base.clone())
            .expect("Fishing failed to load");
        let workers = &[worker, fishing];
        let [worker, fishing] = workers;
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        base.settings.lock().unwrap().set_override(
            "exposure",
            "cooldown_seconds",
            jeeves_abi::SettingScope::Network,
            "net",
            "",
            Some("0".into()),
        );
        let send_to = |worker: &Worker, text: &str| {
            let mut env = envelope("net", text, false);
            if let Event::Message(msg) = &mut env.event {
                msg.user_id = profile.id.clone();
            }
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            worker
                .tx
                .send(WorkerMsg::Capture {
                    envelope: Arc::new(env),
                    reply,
                })
                .unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap().join(" ")
        };
        let send = |text: &str| send_to(worker, text);
        // An upgraded network may still have the old exclusive selection in SQLite.
        base.db
            .config_set_blocking("career.active.net", Some("exposure"))
            .unwrap();
        assert!(!send_to(fishing, "!cast").is_empty());
        let fishing_state = base.db.kv_list_module_blocking("fishing").unwrap();
        assert!(!fishing_state.is_empty());
        base.db
            .config_set_blocking("career.active.net", Some("fishing"))
            .unwrap();
        assert!(send("!hide").contains("$75"));
        assert!(!send_to(fishing, "!fish").is_empty());
        let key = format!("career:6e6574:{}", profile.id);
        let raw = base.db.kv_get_blocking("exposure", &key).unwrap().unwrap();
        let mut state: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(state["balance"], 75);
        // Old album IDs keep their captions alongside IDs from the expanded catalog.
        state["discoveries"] = serde_json::json!([0, 1, 241, 247, 251, 1595, 1613]);
        base.db
            .kv_set_blocking("exposure", &key, &state.to_string())
            .unwrap();
        let album = send("!exposure album");
        for caption in [
            "A possible George Clooney buying drain unblocker",
            "Nicolas Cage purchasing a cabbage",
            "Danny DeVito and Jack Black disputing ownership of a rotisserie chicken",
            "your own thumb in unprecedented detail",
            "Nicolas Cage measuring a baguette with a spirit level",
        ] {
            assert!(album.contains(caption), "missing {caption:?} in {album:?}");
        }
        let album = send("!exposure album 2");
        for caption in [
            "Pedro Pascal making prolonged eye contact with a broccoli floret",
            "the receipt stuck to the front of your lens",
        ] {
            assert!(album.contains(caption), "missing {caption:?} in {album:?}");
        }
        // Recover from a lost award acknowledgement without paying or awarding twice.
        state["pending"] =
            serde_json::json!({"sequence": 1, "photos": 1, "upgrades": 0, "mythicals": 0});
        base.db
            .kv_set_blocking("exposure", &key, &state.to_string())
            .unwrap();
        assert!(send("!exposure stats").contains("cash $75"));
        let awards = base
            .db
            .achievements_export_blocking("net", &profile.id)
            .unwrap();
        assert_eq!(
            awards
                .stats
                .iter()
                .find(|s| s.module == "exposure" && s.stat == "photos")
                .unwrap()
                .value,
            1
        );
        state["pending"] = serde_json::Value::Null;
        // Purchasing an upgrade changes cash, not lifetime earnings or an active assignment's camera.
        state["balance"] = 1_000_000.into();
        state["earned"] = 1_000_000.into();
        base.db
            .kv_set_blocking("exposure", &key, &state.to_string())
            .unwrap();
        assert!(send("!exposure buy").contains("Charity Shop Compact"));
        state = serde_json::from_str(&base.db.kv_get_blocking("exposure", &key).unwrap().unwrap())
            .unwrap();
        assert_eq!(state["balance"], 999_500);
        assert_eq!(state["earned"], 1_000_000);
        assert_eq!(state["tier"], 1);
        assert_eq!(state["assignment"]["tier"], 0);
        assert!(send("!hide").contains("already on assignment"));
        assert!(send("!snap").contains("Remain inconspicuous"));
        state["assignment"]["started"] = 0.into();
        state["assignment"]["ready"] = 0.into();
        base.db
            .kv_set_blocking("exposure", &key, &state.to_string())
            .unwrap();
        assert!(send("!snap").contains("EXCLUSIVE"));
        let raw = base.db.kv_get_blocking("exposure", &key).unwrap().unwrap();
        let state: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(state["photos"], 2);
        assert!(state["assignment"].is_null());
        assert!(send("!snap").contains("no assignment"));
        operator_control::command(&base, workers, "exposure", Some(false)).unwrap();
        assert!(send("!hide").is_empty());
        assert!(send("!exposure stats").is_empty());
        assert_eq!(
            base.db.kv_get_blocking("exposure", &key).unwrap().unwrap(),
            raw
        );
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        worker
            .tx
            .send(WorkerMsg::AdminCommand {
                request: ModuleAdminCommandRequest {
                    server: "net".into(),
                    args: "test".into(),
                },
                reply,
            })
            .unwrap();
        assert!(rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err()
            .contains("disabled"));
        // Privacy hooks remain available while ordinary operations are paused.
        let exported = collect_module_exports(
            workers,
            &base,
            &DataSubject {
                server: "net".into(),
                profile_id: profile.id.clone(),
            },
            &[],
        )
        .unwrap();
        assert!(exported.iter().any(|export| export.module == "exposure"));
        operator_control::command(&base, workers, "exposure", Some(true)).unwrap();
        assert!(send("!exposure stats").contains("2 photographs"));
        for entry in fishing_state {
            assert_eq!(
                base.db.kv_get_blocking("fishing", &entry.key).unwrap(),
                Some(entry.value)
            );
        }
        // Channel-only real highlights are opt-in on both sides and never read fishing KV.
        for module in ["fishing", "exposure"] {
            for (key, value) in [("crossover_enabled", "true"), ("crossover_percent", "100")] {
                base.settings.lock().unwrap().set_override(
                    module,
                    key,
                    jeeves_abi::SettingScope::Channel,
                    "net",
                    "#chan",
                    Some(value.into()),
                );
            }
        }
        let catch = jeeves_abi::GameHighlight {
            profile_id: profile.id.clone(),
            display_name: "styx".into(),
            content: jeeves_abi::GameHighlightContent::Fish {
                name: "small frog".into(),
                weight: 25.57,
            },
        };
        base.recent
            .exchange_highlight("net", "#chan", catch.clone(), now_secs(), false);
        let snap_ready = || {
            assert!(!send("!hide").is_empty());
            let mut state: serde_json::Value =
                serde_json::from_str(&base.db.kv_get_blocking("exposure", &key).unwrap().unwrap())
                    .unwrap();
            state["assignment"]["started"] = 0.into();
            state["assignment"]["ready"] = 0.into();
            base.db
                .kv_set_blocking("exposure", &key, &state.to_string())
                .unwrap();
            send("!snap")
        };
        let output = snap_ready().replace('\u{200b}', "");
        assert!(output.contains("local fish expert styx"), "{output}");
        assert!(output.contains("25.57 lb small frog"), "{output}");
        let published =
            base.recent
                .exchange_highlight("net", "#chan", catch.clone(), now_secs(), true);
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].profile_id, profile.id);
        assert!(
            matches!(&published[0].content, jeeves_abi::GameHighlightContent::Photo { description, headline, .. } if !description.is_empty() && !headline.is_empty())
        );
        base.settings.lock().unwrap().set_override(
            "fishing",
            "crossover_enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("false".into()),
        );
        assert!(!snap_ready().contains("Bonus photograph"));
        base.settings.lock().unwrap().set_override(
            "fishing",
            "crossover_enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        operator_control::command(&base, workers, "fishing", Some(false)).unwrap();
        // Even stale entries cannot appear while the source game is disabled.
        base.recent
            .exchange_highlight("net", "#chan", catch, now_secs(), false);
        assert!(!snap_ready().contains("Bonus photograph"));
        operator_control::command(&base, workers, "fishing", Some(true)).unwrap();
        base.settings.lock().unwrap().set_override(
            "exposure",
            "enabled",
            jeeves_abi::SettingScope::Network,
            "net",
            "",
            Some("false".into()),
        );
        assert!(send("!exposure stats").is_empty());
        assert!(!send_to(fishing, "!fish").is_empty());
        let _ = fishing.tx.send(WorkerMsg::Shutdown);
        let _ = worker.tx.send(WorkerMsg::Shutdown);
    }

    #[test]
    fn lifecycle_commands_leave_channels_and_reply_privately() {
        let (base, mut actions) = lifecycle_test_base();
        assert!(handle_lifecycle_command(
            &[],
            &base,
            &envelope("net", "!mydata", false),
            &mut HashMap::new(),
        ));
        let TransportAction::Privmsg { target, text } = actions.blocking_recv().unwrap() else {
            panic!("expected private response")
        };
        assert_eq!(target, "tester");
        assert!(text.contains("private message"));
    }

    #[test]
    fn admin_lifecycle_command_requires_super_admin() {
        let (base, mut actions) = lifecycle_test_base();
        let mut event = envelope("net", "!data Alice summary", true);
        let Event::Message(message) = &mut event.event else {
            unreachable!()
        };
        message.role = Some(Role::Admin);

        assert!(handle_lifecycle_command(
            &[],
            &base,
            &event,
            &mut HashMap::new(),
        ));
        let TransportAction::Privmsg { target, text } = actions.blocking_recv().unwrap() else {
            panic!("expected private response")
        };
        assert_eq!(target, "tester");
        assert!(text.contains("super-admin"));
    }

    #[test]
    fn self_export_is_throttled_per_profile() {
        let (base, mut actions) = lifecycle_test_base();
        base.db.profile_ensure_blocking("net", "tester", 1).unwrap();
        let event = envelope("net", "!mydata export", true);
        let mut cooldowns = HashMap::new();

        assert!(handle_lifecycle_command(&[], &base, &event, &mut cooldowns,));
        let _first = actions.blocking_recv().unwrap();
        assert!(handle_lifecycle_command(&[], &base, &event, &mut cooldowns,));
        let TransportAction::Privmsg { text, .. } = actions.blocking_recv().unwrap() else {
            panic!("expected private response")
        };
        assert!(text.contains("wait a minute"));
        fs::remove_dir_all(&base.export_dir).unwrap();
    }

    #[test]
    fn ai_wasm_loads_and_advertises_bounded_settings() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/ai.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/ai.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        let mut plugin = load_one(&path, "ai", &base).unwrap();
        let raw = plugin.call::<&str, &str>("settings", "").unwrap();
        let manifest: SettingsManifest = serde_json::from_str(raw).unwrap();
        assert_eq!(manifest.version, SETTINGS_MANIFEST_VERSION);
        assert!(manifest.settings.iter().any(|setting| {
            setting.key == "channel_enabled"
                && setting.default == "false"
                && matches!(&setting.kind, jeeves_abi::SettingKind::Boolean)
        }));
        assert!(manifest.settings.iter().any(|setting| {
            setting.key == "max_tokens"
                && matches!(
                    &setting.kind,
                    jeeves_abi::SettingKind::Integer {
                        min: 16,
                        max: 1_024
                    }
                )
        }));
    }

    #[test]
    fn ai_names_its_provider_caps_private_questions_and_summarises() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/ai.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/ai.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "ai".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        {
            let mut settings = base.settings.lock().unwrap();
            settings.set_override(
                "ai",
                "pm_daily_limit",
                jeeves_abi::SettingScope::Global,
                "",
                "",
                Some("1".into()),
            );
            settings.set_override(
                "ai",
                "channel_enabled",
                jeeves_abi::SettingScope::Global,
                "",
                "",
                Some("true".into()),
            );
            settings.set_override(
                "ai",
                "cooldown_seconds",
                jeeves_abi::SettingScope::Global,
                "",
                "",
                Some("0".into()),
            );
        }
        let mut say = |text: &str, private: bool| {
            let mut env = envelope("net", text, private);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) => break text,
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply to {text}: {error}"),
                }
            }
        };
        let privacy = say("!ai privacy", false);
        assert!(
            privacy.contains("Neuralwatt")
                && privacy.contains("https://portal.neuralwatt.com/privacy"),
            "{privacy}"
        );
        // No provider answers in tests, so the first private question gets an error reply and
        // uses the day's single allowance; the second is refused by the cap.
        let first = say("hello there", true);
        assert!(!first.contains("private answers for today"), "{first}");
        assert!(say("hello again", true).contains("That's all my private answers for today"));
        let tldr = say("jeeves, tl;dr", false);
        assert!(tldr.contains("Nothing much has been said"), "{tldr}");
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn ai_looks_things_up_with_read_only_commands() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        if ["ai", "clock"]
            .iter()
            .any(|name| !modules_dir.join(format!("{name}.wasm")).exists())
        {
            eprintln!("skipping: ai/clock wasm not built");
            return;
        }
        let server = match tiny_http::Server::http("127.0.0.1:0") {
            Ok(server) => server,
            Err(_) => return,
        };
        let endpoint = format!("http://{}/v1/chat/completions", server.server_addr());
        // The mock provider asks to run !time, then answers from what the command said.
        let provider = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for reply in ["RUN: !time UTC", "Right now it is a fine time for tea."] {
                let mut request = server.recv().unwrap();
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                bodies.push(body);
                let content = serde_json::json!({"choices": [{"message": {"content": reply}}]});
                request
                    .respond(tiny_http::Response::from_string(content.to_string()))
                    .unwrap();
            }
            bodies
        });
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let soul = std::env::temp_dir().join(format!("jeeves-soul-{}.md", uuid::Uuid::new_v4()));
        std::fs::write(&soul, "You are Jeeves.").unwrap();
        for (key, value) in [
            (crate::ai::PROVIDER_CONFIG, "compatible"),
            (crate::ai::ENDPOINT_CONFIG, endpoint.as_str()),
            (crate::ai::MODEL_CONFIG, "mock"),
            (crate::ai::SOUL_PATH_CONFIG, soul.to_str().unwrap()),
        ] {
            base.db.config_set_blocking(key, Some(value)).unwrap();
        }
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let workers = ["ai", "clock"]
            .iter()
            .map(|name| {
                spawn_worker(
                    modules_dir.join(format!("{name}.wasm")),
                    (*name).into(),
                    base.clone(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        {
            let mut settings = base.settings.lock().unwrap();
            for (key, value) in [("channel_enabled", "true"), ("cooldown_seconds", "0")] {
                settings.set_override(
                    "ai",
                    key,
                    jeeves_abi::SettingScope::Global,
                    "",
                    "",
                    Some(value.into()),
                );
            }
        }
        let mut env = envelope("net", "jeeves, what time is it in UTC?", false);
        let Event::Message(message) = &mut env.event else {
            unreachable!()
        };
        message.user_id = tester.id.clone();
        dispatch(&workers, &base, &env);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let answer = loop {
            match actions.try_recv() {
                Ok(TransportAction::Privmsg { text, .. }) => break text,
                Ok(_) => {}
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("no answer: {error}"),
            }
        };
        assert!(
            answer.contains("tester: Right now it is a fine time for tea."),
            "the first thing posted is the answer, not the captured command output: {answer}"
        );
        let bodies = provider.join().unwrap();
        assert!(bodies[0].contains("read-only Jeeves commands") && bodies[0].contains("!time"));
        assert!(
            bodies[1].contains("Output of !time UTC:") && bodies[1].contains("UTC"),
            "{}",
            bodies[1]
        );
        assert!(
            !bodies[1].contains("read-only Jeeves commands"),
            "the second question offers no tools"
        );
        std::thread::sleep(Duration::from_millis(200));
        while let Ok(action) = actions.try_recv() {
            if let TransportAction::Privmsg { text, .. } = action {
                assert!(text.contains("unlocked"), "nothing else is posted: {text}");
            }
        }
        for worker in &workers {
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
        let _ = std::fs::remove_file(soul);
    }

    #[test]
    fn ai_reads_the_room_from_memory_and_writes_none_of_it_down() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/ai.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/ai.wasm not built");
            return;
        }
        let server = match tiny_http::Server::http("127.0.0.1:0") {
            Ok(server) => server,
            Err(_) => return,
        };
        let endpoint = format!("http://{}/v1/chat/completions", server.server_addr());
        let provider = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for reply in ["Nearly ready.", "Poured."] {
                let mut request = server.recv().unwrap();
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                bodies.push(body);
                let content = serde_json::json!({"choices": [{"message": {"content": reply}}]});
                request
                    .respond(tiny_http::Response::from_string(content.to_string()))
                    .unwrap();
            }
            bodies
        });
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let soul = std::env::temp_dir().join(format!("jeeves-soul-{}.md", uuid::Uuid::new_v4()));
        std::fs::write(&soul, "You are Jeeves.").unwrap();
        for (key, value) in [
            (crate::ai::PROVIDER_CONFIG, "compatible"),
            (crate::ai::ENDPOINT_CONFIG, endpoint.as_str()),
            (crate::ai::MODEL_CONFIG, "mock"),
            (crate::ai::SOUL_PATH_CONFIG, soul.to_str().unwrap()),
        ] {
            base.db.config_set_blocking(key, Some(value)).unwrap();
        }
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        // A legacy transcript written by the old KV-backed context.
        base.db
            .kv_set_blocking(
                "ai",
                "context:6e6574:6368616e6e656c3a236368616e",
                r#"[{"profile_id":"old","speaker":"old","text":"yesterday's chatter","timestamp":1}]"#,
            )
            .unwrap();
        let worker = spawn_worker(path, "ai".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        {
            let mut settings = base.settings.lock().unwrap();
            for (key, value) in [("channel_enabled", "true"), ("cooldown_seconds", "0")] {
                settings.set_override(
                    "ai",
                    key,
                    jeeves_abi::SettingScope::Global,
                    "",
                    "",
                    Some(value.into()),
                );
            }
        }
        let say = |text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
        };
        let mut answer = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains("unlocked") => {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(error) => panic!("no answer: {error}"),
                }
            }
        };
        say("the kettle is on");
        say("jeeves, is the tea ready?");
        assert!(answer().contains("Nearly ready."));
        say("jeeves, and now?");
        assert!(answer().contains("Poured."));
        let bodies = provider.join().unwrap();
        assert!(bodies[0].contains("the kettle is on"), "{}", bodies[0]);
        assert!(!bodies[0].contains("yesterday's chatter"), "{}", bodies[0]);
        assert_eq!(
            bodies[0].matches("is the tea ready?").count(),
            1,
            "the question is asked once, not repeated as context: {}",
            bodies[0]
        );
        assert!(
            bodies[1].contains("is the tea ready?") && bodies[1].contains("Nearly ready."),
            "the second question sees the first and the bot's answer: {}",
            bodies[1]
        );
        let stored = base.db.kv_list_module_blocking("ai").unwrap();
        assert!(
            stored
                .iter()
                .filter(|entry| entry.key.starts_with("context:"))
                .all(|entry| entry.value == "[]"),
            "no conversation is written to disk: {stored:?}"
        );
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        let _ = std::fs::remove_file(soul);
    }

    #[test]
    fn fishing_saves_each_angler_on_their_own() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/fishing.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/fishing.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        // A legacy save with an angler still inside the shared blob.
        base.db
            .kv_set_blocking(
                "fishing",
                "data",
                r#"{"players":{"net/veteran":{"nick":"veteran","level":4}}}"#,
            )
            .unwrap();
        let worker = spawn_worker(path, "fishing".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        let mut env = envelope("net", "!cast", false);
        let Event::Message(message) = &mut env.event else {
            unreachable!()
        };
        message.user_id = tester.id.clone();
        dispatch(workers, &base, &env);
        // Replies (a season crowning, then the cast) can arrive before the save, so wait on it.
        let own_key = format!("player:net/{}", tester.id);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let stored = loop {
            while actions.try_recv().is_ok() {}
            let stored = base.db.kv_list_module_blocking("fishing").unwrap();
            if stored.iter().any(|entry| entry.key == own_key) {
                break stored;
            }
            assert!(std::time::Instant::now() < deadline, "no save: {stored:?}");
            std::thread::sleep(Duration::from_millis(10));
        };
        let value = |key: &str| {
            stored
                .iter()
                .find(|entry| entry.key == key)
                .map(|entry| entry.value.clone())
                .unwrap_or_else(|| panic!("no {key}: {stored:?}"))
        };
        assert!(!value("data").contains("\"players\""), "{}", value("data"));
        assert!(value("data").contains("active_casts"));
        assert!(value(&own_key).contains("\"nick\":\"tester\""));
        assert!(
            value("player:net/veteran").contains("\"level\":4"),
            "legacy anglers move out intact"
        );
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn links_refuse_to_look_inside_the_network() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/links.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/links.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let worker = spawn_worker(path, "links".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        dispatch(
            workers,
            &base,
            &envelope("net", "!link http://127.0.0.1:8080/admin", false),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let reply = loop {
            match actions.try_recv() {
                Ok(TransportAction::Privmsg { text, .. }) => break text,
                Ok(_) => {}
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("no reply: {error}"),
            }
        };
        assert!(reply.contains("couldn't find a title"), "{reply}");
        // Passive titles are off by default: a posted link gets nothing.
        dispatch(
            workers,
            &base,
            &envelope("net", "look https://example.com", false),
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(actions.try_recv().is_err());
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn hunt_times_claims_and_keeps_records() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/hunt.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/hunt.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "hunt".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        {
            let mut settings = base.settings.lock().unwrap();
            for (key, value, scope) in [
                ("enabled", "true", jeeves_abi::SettingScope::Channel),
                ("miss_percent", "0", jeeves_abi::SettingScope::Global),
                ("rare_percent", "0", jeeves_abi::SettingScope::Global),
            ] {
                let (server, channel) = if scope == jeeves_abi::SettingScope::Channel {
                    ("net", "#chan")
                } else {
                    ("", "")
                };
                settings.set_override("hunt", key, scope, server, channel, Some(value.into()));
            }
        }
        let mut next = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply: {error}"),
                }
            }
        };
        worker
            .tx
            .send(WorkerMsg::Event(Arc::new(EventEnvelope {
                server: "net".into(),
                event: Event::Timer {
                    id: "next:net:#chan".into(),
                    channel: "#chan".into(),
                    due_at: 0,
                    payload: String::new(),
                },
            })))
            .unwrap();
        assert!(next().contains("appears!"));
        let mut hunt = envelope("net", "!hunt", false);
        let Event::Message(message) = &mut hunt.event else {
            unreachable!()
        };
        message.user_id = tester.id.clone();
        dispatch(workers, &base, &hunt);
        let caught = next();
        assert!(
            caught.contains("tester caught the")
                && caught.contains(" in ")
                && caught.contains("A new channel record!"),
            "{caught}"
        );
        let mut fastest = hunt.clone();
        let Event::Message(message) = &mut fastest.event else {
            unreachable!()
        };
        message.text = "!hunt fastest".into();
        dispatch(workers, &base, &fastest);
        assert!(next().contains("Quickest hands here: 1. t\u{200B}ester"));
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn wordle_shows_tiles_and_keeps_histories_apart() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/wordle.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/wordle.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "wordle".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        base.settings.lock().unwrap().set_override(
            "wordle",
            "game_room",
            jeeves_abi::SettingScope::Global,
            "",
            "",
            Some("#chan".into()),
        );
        let mut say = |text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply to {text}: {error}"),
                }
            }
        };
        let tiles = say("!word planet");
        assert!(
            tiles.contains("\u{3}") && tiles.contains(" P ") && tiles.contains("Out:"),
            "{tiles}"
        );
        let state = base
            .db
            .kv_get_blocking("wordle", "daily:net")
            .unwrap()
            .unwrap();
        assert!(
            state.contains("\"used_words\":[]"),
            "the shared save stays slim: {state}"
        );
        let history = base
            .db
            .kv_get_blocking("wordle", &format!("history:daily:net:{}", tester.id))
            .unwrap()
            .expect("the player's word history has its own record");
        assert!(history.starts_with('[') && history.len() > 4, "{history}");
        let style = say("!word style text");
        assert!(style.contains("in text"), "{style}");
        let prose = say("!word stream");
        // The host colours the module label itself; no tile colours may follow it.
        assert!(
            prose.contains("correctly placed")
                && prose.contains("Out:")
                && !prose.contains("\u{3}00,")
                && !prose.contains("\u{3}01,"),
            "{prose}"
        );
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    /// Modules must match only their canonical command names: the host rewrites aliases and
    /// shortcuts before dispatch. A module that also matches `!w` literally keeps answering after
    /// an operator removes or reassigns the alias, and two modules then reply to one line. This
    /// sends every built module its own aliases and shortcuts raw and expects silence.
    #[test]
    fn modules_ignore_their_aliases_until_the_host_rewrites_them() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        let Ok(entries) = std::fs::read_dir(&modules_dir) else {
            eprintln!("skipping: no built modules");
            return;
        };
        let mut paths = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "wasm"))
            .collect::<Vec<_>>();
        paths.sort();
        let mut offenders = Vec::new();
        for path in paths {
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            let (mut base, mut actions) = lifecycle_test_base();
            base.capabilities_path = PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../module-capabilities.toml"
            ));
            base.db
                .profile_ensure_blocking("net", "tester", 100)
                .unwrap();
            let tester = base
                .db
                .profile_get_blocking("net", "tester")
                .unwrap()
                .unwrap();
            let Some(worker) = spawn_worker(path.clone(), name.clone(), base.clone()) else {
                continue;
            };
            let names = worker
                .commands
                .iter()
                .flat_map(|command| {
                    command
                        .aliases
                        .iter()
                        .cloned()
                        .chain(
                            command
                                .shortcuts
                                .iter()
                                .map(|shortcut| shortcut.name.clone()),
                        )
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            for alias in &names {
                for private in [false, true] {
                    let mut env = envelope("net", &format!("!{alias}"), private);
                    let Event::Message(message) = &mut env.event else {
                        unreachable!()
                    };
                    message.user_id = tester.id.clone();
                    // Straight to the worker: no host rewrite, as if the alias had been removed.
                    let _ = worker.tx.send(WorkerMsg::Event(Arc::new(env)));
                }
            }
            if !names.is_empty() {
                std::thread::sleep(Duration::from_millis(200 + 20 * names.len() as u64));
            }
            while let Ok(action) = actions.try_recv() {
                if let TransportAction::Privmsg { text, .. }
                | TransportAction::Notice { text, .. } = action
                {
                    offenders.push(format!("{name}: {text}"));
                }
            }
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
        assert!(
            offenders.is_empty(),
            "modules answered a raw alias or shortcut:\n{}",
            offenders.join("\n")
        );
    }

    #[test]
    fn oddities_arm_on_first_sight_and_fire_only_once_due() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/oddities.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/oddities.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "oddities".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        for (key, value) in [("enabled", "true"), ("claim_odds", "1")] {
            base.settings.lock().unwrap().set_override(
                "oddities",
                key,
                jeeves_abi::SettingScope::Global,
                "",
                "",
                Some(value.into()),
            );
        }
        let due_key = format!(
            "due:{}",
            "net"
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let due = || {
            base.db
                .kv_get_blocking("oddities", &due_key)
                .unwrap()
                .map(|value| value.parse::<i64>().unwrap())
        };
        let say = |text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
        };
        let wait_for = |done: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(std::time::Instant::now() < deadline, "timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // The first line only starts the clock, at least the six-hour floor away.
        say("hello");
        wait_for(&|| due().is_some());
        assert!(due().unwrap() >= now_secs() + 6 * 3_600 - 5);
        assert!(actions.try_recv().is_err(), "nothing fires on first sight");

        // Commands never claim a due oddity.
        base.db.kv_set_blocking("oddities", &due_key, "0").unwrap();
        say("!roll d20");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(due(), Some(0), "a command must not claim it");
        say("the line after");
        let unlocked = {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if text.contains(" unlocked ") => {
                        break text
                    }
                    Ok(other) => panic!("unexpected action {other:?}"),
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no oddity unlocked: {error}"),
                }
            }
        };
        assert!(unlocked.contains("tester unlocked "), "{unlocked}");
        // Claiming re-arms the network's clock into the future.
        wait_for(&|| due().is_some_and(|due| due > now_secs()));
        let held = base
            .db
            .achievements_get_blocking(
                "net",
                &tester.id,
                base.achievements
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, manifest)| (name.clone(), manifest.clone()))
                    .collect(),
            )
            .unwrap();
        let earned = held
            .modules
            .iter()
            .flat_map(|module| &module.achievements)
            .filter(|item| item.module == "oddities" && item.earned)
            .count();
        assert_eq!(earned, 1);
    }

    #[test]
    fn botany_grows_gently_keeps_photos_and_shares_revealed_traits() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/botany.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/botany.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "botany".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        base.settings.lock().unwrap().set_override(
            "botany",
            "cooldown_seconds",
            jeeves_abi::SettingScope::Global,
            "",
            "",
            Some("0".into()),
        );
        let mut say = |text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            message.target = "#botany-integration".into();
            dispatch(workers, &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no botany reply to {text}: {error}"),
                }
            }
        };
        let hex = |s: &str| {
            s.bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let key = format!("plant:{}:{}", hex("net"), hex(&tester.id));
        let read = || -> serde_json::Value {
            serde_json::from_str(&base.db.kv_get_blocking("botany", &key).unwrap().unwrap())
                .unwrap()
        };
        assert!(say("!plant").contains("free seed"));
        assert!(say("!botany name Sunny").contains("Sunny"));
        assert!(say("!botany name").contains("called Sunny"));
        assert!(say("!botany name 123").contains("lettered"));
        assert!(say("!botany look tester").contains("Sunny"));
        base.settings.lock().unwrap().set_override(
            "botany",
            "visitor_chance",
            jeeves_abi::SettingScope::Global,
            "",
            "",
            Some("100".into()),
        );
        let visitor_parts = [
            "dozes",
            "rests beneath",
            "settles for",
            "hops past",
            "drifts through",
            "silver thread",
            "hovers",
            "crosses the soil",
        ];
        let looked = say("!botany look tester");
        assert!(
            visitor_parts.iter().any(|part| looked.contains(part)),
            "{looked}"
        );
        assert!(say("!water").contains("little water"));
        assert!(say("!water").contains("everything it needs"));
        assert_eq!(read()["plant"]["waterings"], 1);
        assert!(say("!harvest").contains("still taking its time"));
        for slot in 1..=5 {
            assert!(say("!botany save").contains(&format!("slot {slot}")));
        }
        assert!(say("!botany save").contains("All five"));
        assert!(say("!photo 1").contains("seed rests"));
        assert!(say("!botany discard 2").contains("Slot 2"));
        assert!(say("!botany save").contains("slot 2"));
        assert!(say("!botany photo 0").contains("1 to 5"));
        assert!(say("!botany look tester").contains("seed rests"));
        let mut state = read();
        state["plant"]["waterings"] = serde_json::json!(6);
        state["plant"]["leaves"] = serde_json::json!(1);
        state["plant"]["flowers"] = serde_json::json!(5);
        base.db
            .kv_set_blocking("botany", &key, &state.to_string())
            .unwrap();
        crate::members::add(
            "net",
            "#botany-integration",
            "tester",
            str::to_ascii_lowercase,
        );
        let garden = say("!botany garden");
        assert!(garden.contains("heart-shaped leaves"), "{garden}");
        assert!(garden.contains("t\u{200b}ester"), "{garden}");
        assert!(
            !garden.contains("silver"),
            "hidden flowers leaked: {garden}"
        );
        state["plant"]["waterings"] = serde_json::json!(27);
        state["plant"]["last_bucket"] = serde_json::Value::Null;
        base.db
            .kv_set_blocking("botany", &key, &state.to_string())
            .unwrap();
        let ripe = say("!water");
        assert!(ripe.contains("ready to harvest"));
        assert!(
            visitor_parts.iter().any(|part| ripe.contains(part)),
            "{ripe}"
        );
        assert_eq!(read()["totals"][2], 1);
        assert_eq!(read()["totals"][5], 1);
        assert!(say("!water").contains("everything it needs"));
        assert_eq!(read()["totals"][2], 1);
        assert!(say("!harvest").contains("petals and soft light"));
        assert!(read()["plant"].is_null());
        assert_eq!(read()["totals"][3], 1);
        assert!(say("!photo 1").contains("seed rests"));
        assert!(say("!photo 1").contains("Sunny"));
        assert!(say("!plant").contains("free seed"));
        crate::members::forget_channel("net", "#botany-integration", str::to_ascii_lowercase);
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn gif_wasm_loads_and_advertises_command_and_settings() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/gif.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/gif.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        let mut plugin = load_one(&path, "gif", &base).unwrap();
        let raw = plugin.call::<&str, &str>("commands", "").unwrap();
        let commands: CommandManifest = serde_json::from_str(raw).unwrap();
        assert!(commands.commands.iter().any(|command| {
            command.name == "gif"
                && command.usage == "!gif <search terms>"
                && !command.description.is_empty()
        }));
        let raw = plugin.call::<&str, &str>("settings", "").unwrap();
        let settings: SettingsManifest = serde_json::from_str(raw).unwrap();
        assert!(settings.settings.iter().any(|setting| {
            setting.key == "cooldown_seconds"
                && matches!(
                    &setting.kind,
                    jeeves_abi::SettingKind::DurationSeconds { min: 0, max: 300 }
                )
        }));
        assert!(settings.settings.iter().any(|setting| {
            setting.key == "result_pool"
                && matches!(
                    &setting.kind,
                    jeeves_abi::SettingKind::Integer { min: 1, max: 12 }
                )
        }));
    }

    #[test]
    fn youtube_wasm_loads_and_keeps_passive_announcements_opt_in() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/youtube.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/youtube.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        let mut plugin = load_one(&path, "youtube", &base).unwrap();

        let raw = plugin.call::<&str, &str>("commands", "").unwrap();
        let commands: CommandManifest = serde_json::from_str(raw).unwrap();
        assert!(commands.commands.iter().any(|command| {
            command.name == "yt" && command.aliases.iter().any(|alias| alias == "youtube")
        }));

        let raw = plugin.call::<&str, &str>("settings", "").unwrap();
        let settings: SettingsManifest = serde_json::from_str(raw).unwrap();
        assert!(settings.settings.iter().any(|setting| {
            setting.key == "enabled"
                && setting.default == "false"
                && matches!(&setting.kind, jeeves_abi::SettingKind::Boolean)
        }));
    }

    #[test]
    fn triggers_wasm_installs_presets_and_answers_chat() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/triggers.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/triggers.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let worker = spawn_worker(path, "triggers".into(), base.clone()).unwrap();
        base.commands.lock().unwrap().replace_specs(
            worker
                .commands
                .iter()
                .cloned()
                .map(|command| (worker.name.clone(), command))
                .collect(),
            Default::default(),
        );
        base.settings.lock().unwrap().replace_specs(
            worker
                .settings
                .iter()
                .cloned()
                .map(|setting| (worker.name.clone(), setting))
                .collect(),
        );
        base.settings.lock().unwrap().set_override(
            "triggers",
            "enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );

        // The test envelope's sender is a super-admin.
        dispatch(
            std::slice::from_ref(&worker),
            &base,
            &envelope("net", "!trigger preset crows", false),
        );
        let TransportAction::Privmsg { text, .. } = actions.blocking_recv().unwrap() else {
            panic!("expected preset confirmation")
        };
        assert!(text.contains("caw|kaw"), "reply: {text}");

        dispatch(
            std::slice::from_ref(&worker),
            &base,
            &envelope("net", "a most definite CAW!", false),
        );
        let TransportAction::Privmsg { target, text } = actions.blocking_recv().unwrap() else {
            panic!("expected crow response")
        };
        assert_eq!(target, "#chan");
        assert!(text.contains("tester"), "reply: {text}");

        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn stats_count_talk_but_never_keep_it() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        if ["stats", "dice"]
            .iter()
            .any(|name| !modules_dir.join(format!("{name}.wasm")).exists())
        {
            eprintln!("skipping: stats/dice wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend) = (profile("tester"), profile("friend"));
        let workers = ["stats", "dice"]
            .iter()
            .map(|name| {
                spawn_worker(
                    modules_dir.join(format!("{name}.wasm")),
                    (*name).into(),
                    base.clone(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        assert!(workers[0].action_events && !workers[1].action_events);
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        publish_achievements(&base, &workers);
        base.settings.lock().unwrap().set_override(
            "stats",
            "enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        let send = |who: &jeeves_abi::Profile, channel: &str, text: &str, action: bool| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = who.id.clone();
            message.nick = who.nick.clone();
            message.display = who.nick.clone();
            message.target = channel.into();
            message.is_action = action;
            dispatch(&workers, &base, &env);
        };
        send(&tester, "#chan", "the marmalade is excellent today", false);
        send(&tester, "#chan", "is there more marmalade?", false);
        send(&tester, "#chan", "!roll d6", true); // an action is talk, never a command
        send(&friend, "#chan", "MARMALADE FOREVER!", false);
        send(&friend, "#elsewhere", "not counted here", false);
        std::thread::sleep(Duration::from_millis(300));
        while actions.try_recv().is_ok() {}

        let mut ask = |who: &jeeves_abi::Profile, channel: &str, text: &str| -> String {
            send(who, channel, text, false);
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply to {text}: {error}"),
                }
            }
        };

        let overview = ask(&tester, "#chan", "!stats");
        assert!(
            overview.contains("today: 4 lines from 2 people"),
            "{overview}"
        );
        let top = ask(&tester, "#chan", "!top");
        assert!(
            top.contains("1. t\u{200B}ester 3") && top.contains("2. f\u{200B}riend 1"),
            "names don't ping: {top}"
        );
        let me = ask(&tester, "#chan", "!stats me");
        assert!(
            me.contains("tester in #chan: 3 lines (#1, 75% of the room)"),
            "{me}"
        );
        assert!(ask(&tester, "#chan", "!stats friend").contains("friend in #chan: 1 line (#2"));
        assert!(ask(&tester, "#chan", "!stats hours").contains("by hour (New York)"));
        assert!(ask(&tester, "#elsewhere", "!stats").contains("not keeping figures"));
        assert!(ask(&tester, "#chan", "!stats week").contains("🏆 #chan this week"));
        assert!(ask(&tester, "#chan", "!stats nobody").contains("I've no figures for nobody"));

        let stored = base.db.kv_list_module_blocking("stats").unwrap();
        assert!(
            stored.iter().any(|entry| entry.key.starts_with("person:")),
            "{stored:?}"
        );
        assert!(
            stored
                .iter()
                .all(|entry| !entry.value.to_lowercase().contains("marmalade")),
            "counts only, never words: {stored:?}"
        );

        assert!(ask(&friend, "#chan", "!stats private").contains("stopped counting you"));
        send(&friend, "#chan", "still here", false);
        let top = ask(&tester, "#chan", "!top all");
        assert!(!top.contains("riend"), "opted out and wiped: {top}");
        assert!(ask(&tester, "#chan", "!stats friend").contains("no figures for friend"));
        for worker in &workers {
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
    }

    #[test]
    fn recast_reels_in_and_casts_straight_back_out() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/fishing.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/fishing.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let key = format!("net/{}", tester.id);
        // A line at the Pond, cast three hours ago by a level 2 angler. The season isn't due.
        let three_hours_ago = now_secs() - 3 * 3_600;
        base.db
            .kv_set_blocking(
                "fishing",
                "data",
                &serde_json::json!({
                    "next_reset": {"net": now_secs() + 30 * 86_400},
                    "active_casts": {&key: {
                        "timestamp": three_hours_ago, "distance": 12.0,
                        "location": "Pond", "allow_lower_fish": false
                    }}
                })
                .to_string(),
            )
            .unwrap();
        base.db
            .kv_set_blocking(
                "fishing",
                &format!("player:{key}"),
                r#"{"nick":"tester","level":2}"#,
            )
            .unwrap();
        let worker = spawn_worker(path, "fishing".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        let mut say = |text: &str| -> String {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
            let mut lines = Vec::new();
            let mut quiet_since = std::time::Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(800) {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        lines.push(text);
                        quiet_since = std::time::Instant::now();
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            lines.join("\n")
        };
        let line_out = || -> Option<serde_json::Value> {
            let data = base.db.kv_get_blocking("fishing", "data").unwrap().unwrap();
            let data: serde_json::Value = serde_json::from_str(&data).unwrap();
            data["active_casts"].get(&key).cloned()
        };

        let first = say("!recast");
        let cast = line_out().expect("a fresh line is out");
        assert!(
            cast["timestamp"].as_i64().unwrap() > three_hours_ago,
            "a new cast: {first}"
        );
        assert_eq!(cast["location"], "Pond", "back to the same water: {first}");
        assert!(
            first.lines().count() >= 2,
            "the reel, then the cast: {first}"
        );

        let fresh = cast["timestamp"].as_i64().unwrap();
        let early = say("!recast");
        assert!(early.contains("give it at least an hour"), "{early}");
        assert_eq!(
            line_out().unwrap()["timestamp"].as_i64().unwrap(),
            fresh,
            "a fresh line is left to soak, not reeled in empty: {early}"
        );

        // With no line out, it just casts; naming a water casts there.
        let mut data: serde_json::Value =
            serde_json::from_str(&base.db.kv_get_blocking("fishing", "data").unwrap().unwrap())
                .unwrap();
        data["active_casts"] = serde_json::json!({});
        base.db
            .kv_set_blocking("fishing", "data", &data.to_string())
            .unwrap();
        say("!recast Puddle");
        assert_eq!(line_out().expect("cast")["location"], "Puddle");

        // Lure and chum go on just before the reel, so the catch coming in gets both.
        let mut data: serde_json::Value =
            serde_json::from_str(&base.db.kv_get_blocking("fishing", "data").unwrap().unwrap())
                .unwrap();
        data["active_casts"][&key]["timestamp"] = serde_json::json!(three_hours_ago);
        base.db
            .kv_set_blocking("fishing", "data", &data.to_string())
            .unwrap();
        base.db
            .kv_set_blocking(
                "fishing",
                &format!("player:{key}"),
                r#"{"nick":"tester","level":2,"xp":5000}"#,
            )
            .unwrap();
        let rigged = say("!recast lure chum");
        let lines = rigged.lines().collect::<Vec<_>>();
        assert!(lines.len() >= 4, "lure, chum, reel, cast: {rigged}");
        assert!(lines[0].contains("mystery lure"), "{rigged}");
        assert!(lines[1].contains("chum into the water"), "{rigged}");
        let data: serde_json::Value =
            serde_json::from_str(&base.db.kv_get_blocking("fishing", "data").unwrap().unwrap())
                .unwrap();
        assert!(data["chum"]["net"]["expires"].as_i64().unwrap() > now_secs());
        let cast = &data["active_casts"][&key];
        assert_eq!(cast["location"], "Puddle", "{rigged}");
        assert!(cast["timestamp"].as_i64().unwrap() > three_hours_ago);
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn fishing_champions_are_honoured_and_paid_but_not_blessed() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/fishing.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/fishing.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        // A season that has already ended, with one angler who climbed three levels.
        base.db
            .kv_set_blocking("fishing", "data", r#"{"next_reset":{"net":1782864000}}"#)
            .unwrap();
        base.db
            .kv_set_blocking(
                "fishing",
                &format!("player:net/{}", tester.id),
                r#"{"nick":"tester","level":5,"total_fish":3,"season_stats":{"start_level":2,"xp_earned":500,"fish_caught":3,"rare_catches":1,"furthest_cast":40.0}}"#,
            )
            .unwrap();
        let worker = spawn_worker(path, "fishing".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        let mut say = |text: &str| -> String {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
            let mut lines = Vec::new();
            let mut quiet_since = std::time::Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(800) {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) => {
                        lines.push(text);
                        quiet_since = std::time::Instant::now();
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            lines.join("\n")
        };
        let crowning = say("!fish stats");
        assert!(
            crowning.contains("the Traveler: t\u{200B}ester (climbed 3 levels)")
                && crowning.contains("each title pays 100 brass")
                && !crowning.contains("blessing"),
            "{crowning}"
        );
        let balance = || {
            base.db
                .kv_get_blocking("gacha", &format!("economy:balance:net:{}", tester.id))
                .unwrap()
                .unwrap_or_default()
        };
        assert_eq!(balance(), "300", "three titles, 100 brass each");
        let again = say("!fish stats");
        assert!(!again.contains("NEW FISHING SEASON"), "{again}");
        assert_eq!(balance(), "300", "paid once");
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn heists_gather_a_crew_play_out_and_pay_who_escapes() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/gacha.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/gacha.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend", "third"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend, third) = (profile("tester"), profile("friend"), profile("third"));
        for who in [&tester, &friend, &third] {
            base.db
                .economy_change_blocking(
                    jeeves_abi::EconomyTransactionRequest {
                        server: "net".into(),
                        profile_id: who.id.clone(),
                        amount: 500,
                        event_id: format!("test:seed:{}", who.nick),
                        reason: "test".into(),
                    },
                    false,
                )
                .unwrap();
        }
        let worker = spawn_worker(path, "gacha".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        base.settings.lock().unwrap().set_override(
            "gacha",
            "game_room",
            jeeves_abi::SettingScope::Global,
            "",
            "",
            Some("#chan".into()),
        );
        let send = |who: &jeeves_abi::Profile, text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = who.id.clone();
            message.nick = who.nick.clone();
            message.display = who.nick.clone();
            dispatch(workers, &base, &env);
        };
        let mut heard = || -> String {
            let mut lines = Vec::new();
            let mut quiet_since = std::time::Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(800) {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        lines.push(text);
                        quiet_since = std::time::Instant::now();
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            lines.join("\n")
        };
        let step = || {
            let job = base
                .scheduler
                .list_all_blocking()
                .unwrap()
                .into_iter()
                .find(|job| job.module == "gacha" && job.id.starts_with("heist:"))
                .expect("a step is booked");
            dispatch_scheduled(
                workers,
                &base,
                ScheduledDelivery {
                    module: "gacha".into(),
                    envelope: EventEnvelope {
                        server: "net".into(),
                        event: Event::Timer {
                            id: job.id.clone(),
                            channel: job.channel.clone(),
                            due_at: job.due_at,
                            payload: job.payload.clone(),
                        },
                    },
                    completion: ScheduledCompletion::detached_for_test(job),
                },
            );
        };
        let balance = |who: &jeeves_abi::Profile| -> u64 {
            base.db
                .kv_get_blocking("gacha", &format!("economy:balance:net:{}", who.id))
                .unwrap()
                .unwrap_or_default()
                .parse()
                .unwrap()
        };

        send(&tester, "!heist 50");
        assert!(heard().contains("tester is planning a job on "));
        send(&friend, "!heist join 30");
        assert!(heard().contains("friend is in with 30 brass: 2 crew, 80 brass on the line"));
        send(&friend, "!heist join 30");
        assert!(heard().contains("already in on this one"));
        send(&third, "!heist 5");
        assert!(
            heard().contains("10 to 100 brass"),
            "below the minimum stake"
        );
        send(&third, "!heist");
        assert!(heard().contains("tester and friend (80 brass)"));
        assert_eq!(
            (balance(&tester), balance(&friend)),
            (450, 470),
            "stakes taken"
        );

        step();
        assert!(heard().contains("🚪 tester and friend (80 brass on the line)"));
        step();
        let tension = heard();
        assert!(!tension.is_empty());
        step();
        let outcome = heard();
        // A crew of two: each escapee takes their stake × 875 / 480.
        let (tester_won, friend_won) = (balance(&tester) == 450 + 91, balance(&friend) == 470 + 54);
        assert!(balance(&tester) == 450 || tester_won, "{outcome}");
        assert!(balance(&friend) == 470 || friend_won, "{outcome}");
        match (tester_won, friend_won) {
            (true, true) => {
                assert!(outcome.contains("A clean job") && outcome.contains("145 brass"))
            }
            (false, false) => assert!(outcome.contains("The whole crew is nabbed")),
            (true, false) => assert!(outcome.contains("friend is nabbed; tester escape")),
            (false, true) => assert!(outcome.contains("tester is nabbed; friend escape")),
        }

        send(&third, "!heist 20");
        assert!(heard().contains("lie low for 10 more minute(s)"));
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn game_allowance_requires_play_in_configured_channel() {
        let (mut base, _actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let path = |name: &str| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../modules/{name}.wasm"))
        };
        if !path("darts").exists() || !path("gacha").exists() {
            return;
        }
        let workers = vec![
            spawn_worker(path("gacha"), "gacha".into(), base.clone()).unwrap(),
            spawn_worker(path("darts"), "darts".into(), base.clone()).unwrap(),
        ];
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        publish_achievements(&base, &workers);
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let profile = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let send = |text: &str, channel: &str, private: bool| {
            let mut env = envelope("net", text, private);
            if let Event::Message(msg) = &mut env.event {
                msg.user_id = profile.id.clone();
                msg.target = channel.into();
            }
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            workers[1]
                .tx
                .send(WorkerMsg::Capture {
                    envelope: Arc::new(env),
                    reply,
                })
                .unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap()
        };
        let pending = || {
            base.db
                .kv_list_module_prefix_blocking("gacha", "economy:allowance:")
                .unwrap()
        };
        send("!darts score", "#games", false);
        send("!darts nonsense", "#games", false);
        send("!darts", "#elsewhere", false);
        send("!darts", "jeeves", true);
        assert!(
            pending().is_empty(),
            "only valid play in the allowance channel qualifies"
        );
        let heard = send("!darts", "#GAMES", false);
        assert!(!heard.is_empty());
        let entries = pending();
        assert_eq!(entries.len(), 1);
        let (day, request): (i64, jeeves_abi::EconomyTransactionRequest) =
            serde_json::from_str(&entries[0].value).unwrap();
        assert_eq!(request.amount, 50);
        send("!darts", "#games", false);
        assert_eq!(pending().len(), 1);
        // Host settlement emits no IRC action, and uses the normal economy ledger.
        base.db.allowance_blocking(None, (day + 1) * 86400).unwrap();
        assert!(pending().is_empty());
        assert_eq!(
            base.db
                .kv_get_blocking("gacha", &format!("economy:balance:net:{}", profile.id))
                .unwrap()
                .as_deref(),
            Some("50")
        );
        let set = |key: &str, value: &str| {
            base.settings.lock().unwrap().set_override(
                "gacha",
                key,
                jeeves_abi::SettingScope::Network,
                "net",
                "",
                Some(value.into()),
            );
        };
        set("allowance_channel", "#othergames");
        base.settings.lock().unwrap().set_override(
            "darts",
            "game_room",
            jeeves_abi::SettingScope::Network,
            "net",
            "",
            Some("#othergames".into()),
        );
        set("allowance_brass", "0");
        send("!darts 1", "#othergames", false);
        assert!(pending().is_empty(), "zero disables eligibility");
        set("allowance_brass", "75");
        send("!darts 1", "#othergames", false);
        let entries = pending();
        assert_eq!(entries.len(), 1);
        let (_, request): (i64, jeeves_abi::EconomyTransactionRequest) =
            serde_json::from_str(&entries[0].value).unwrap();
        assert_eq!(request.amount, 75);
        let request = ModuleDataRequest {
            version: jeeves_abi::DATA_LIFECYCLE_VERSION,
            subject: jeeves_abi::DataSubject {
                server: "net".into(),
                profile_id: profile.id.clone(),
            },
            aliases: Vec::new(),
            entries: entries.clone(),
        };
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        workers[0]
            .tx
            .send(WorkerMsg::DataExport {
                request: request.clone(),
                reply,
            })
            .unwrap();
        let exported = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert!(exported.data.to_string().contains(&entries[0].key));
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        workers[0]
            .tx
            .send(WorkerMsg::DataDelete { request, reply })
            .unwrap();
        let plan = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(plan.mutations.len(), 1);
        assert_eq!(plan.mutations[0].key, entries[0].key);
        assert!(plan.mutations[0].value.is_none());
        for worker in workers {
            let _ = worker.tx.send(WorkerMsg::Shutdown);
        }
    }

    #[test]
    fn scramble_races_hints_reveals_and_pops_up() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/scramble.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/scramble.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend) = (profile("tester"), profile("friend"));
        let worker = spawn_worker(path, "scramble".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        let send = |who: &jeeves_abi::Profile, text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = who.id.clone();
            message.nick = who.nick.clone();
            message.display = who.nick.clone();
            dispatch(workers, &base, &env);
        };
        let mut heard = || -> Vec<String> {
            let mut lines = Vec::new();
            let mut quiet_since = std::time::Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(800) {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        lines.push(text);
                        quiet_since = std::time::Instant::now();
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            lines
        };
        // The word in play, as the module stored it.
        let word = || -> String {
            let entry = base
                .db
                .kv_list_module_prefix_blocking("scramble", "word:")
                .unwrap()
                .into_iter()
                .find(|entry| !entry.value.is_empty())
                .expect("a word in play");
            serde_json::from_str::<serde_json::Value>(&entry.value).unwrap()["word"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let step = || {
            let job = base
                .scheduler
                .list_all_blocking()
                .unwrap()
                .into_iter()
                .find(|job| job.module == "scramble" && job.id.starts_with("w:"))
                .expect("a step is booked");
            dispatch_scheduled(
                workers,
                &base,
                ScheduledDelivery {
                    module: "scramble".into(),
                    envelope: EventEnvelope {
                        server: "net".into(),
                        event: Event::Timer {
                            id: job.id.clone(),
                            channel: job.channel.clone(),
                            due_at: job.due_at,
                            payload: job.payload.clone(),
                        },
                    },
                    completion: ScheduledCompletion::detached_for_test(job),
                },
            );
        };

        send(&tester, "!scramble");
        let posted = heard().join("\n");
        assert!(posted.contains("🔤 Unscramble: "), "{posted}");
        let answer = word();
        assert!(
            !posted.contains(
                &answer
                    .to_uppercase()
                    .chars()
                    .map(String::from)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            "never the word itself: {posted}"
        );
        send(&friend, "no idea");
        send(&tester, &answer);
        let solved = heard().join("\n");
        assert!(
            solved.contains(&format!("✅ tester: {}", answer.to_uppercase()))
                && solved.contains("+3 brass")
                && solved.contains("a new channel record!"),
            "{solved}"
        );

        send(&tester, "!scramble");
        heard();
        step();
        assert!(heard().join("\n").contains("💡"));
        step();
        assert!(heard().join("\n").contains("⏰ Nobody got it"));

        send(&tester, "!scramble fastest");
        assert!(heard()
            .join("\n")
            .contains("⚡ Quickest in #chan: 1. t\u{200B}ester"));
        send(&tester, "!scramble me");
        assert!(heard().join("\n").contains("solved 1 · quickest"));

        // A lively channel gets a pop-up only once an operator turns them on.
        for index in 0..8 {
            send(
                if index % 2 == 0 { &tester } else { &friend },
                "chatting away",
            );
        }
        assert!(heard().is_empty(), "pop-ups are off by default");
        base.settings.lock().unwrap().set_override(
            "scramble",
            "popups",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        // Pretend the last scramble was long ago.
        for entry in base
            .db
            .kv_list_module_prefix_blocking("scramble", "history:")
            .unwrap()
        {
            let mut history: serde_json::Value = serde_json::from_str(&entry.value).unwrap();
            history["last_at"] = serde_json::json!(0);
            base.db
                .kv_set_blocking("scramble", &entry.key, &history.to_string())
                .unwrap();
        }
        send(&friend, "still chatting");
        assert!(heard().join("\n").contains("🔤 Unscramble: "), "a pop-up");
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn trivia_plays_a_round_from_question_to_winner() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/trivia.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/trivia.wasm not built");
            return;
        }
        #[derive(serde::Deserialize)]
        struct Pack {
            q: String,
            a: String,
        }
        let pack: Vec<Pack> = serde_json::from_str(include_str!(
            "../../../../modules-src/trivia/questions.json"
        ))
        .unwrap();
        let answer_for = |posted: &str| {
            pack.iter()
                .find(|entry| posted.contains(&entry.q))
                .map(|entry| entry.a.clone())
                .unwrap_or_else(|| panic!("not a pack question: {posted}"))
        };
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend) = (profile("tester"), profile("friend"));
        let worker = spawn_worker(path, "trivia".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        // The bundled pack only, so the test knows every answer.
        base.settings.lock().unwrap().set_override(
            "trivia",
            "opentdb",
            jeeves_abi::SettingScope::Global,
            "",
            "",
            Some("false".into()),
        );
        let send = |who: &jeeves_abi::Profile, text: &str, admin: bool| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = who.id.clone();
            message.nick = who.nick.clone();
            message.display = who.nick.clone();
            if !admin {
                message.role = None;
            }
            dispatch(workers, &base, &env);
        };
        // What's posted until the channel goes quiet.
        let mut heard = || -> Vec<String> {
            let mut lines = Vec::new();
            let mut quiet_since = std::time::Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(800) {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        lines.push(text);
                        quiet_since = std::time::Instant::now();
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            lines
        };
        // Deliver the round's booked step now, as the scheduler would when it falls due.
        let step = || {
            let job = base
                .scheduler
                .list_all_blocking()
                .unwrap()
                .into_iter()
                .find(|job| job.module == "trivia" && job.id.starts_with("q:"))
                .expect("a step is booked");
            dispatch_scheduled(
                workers,
                &base,
                ScheduledDelivery {
                    module: "trivia".into(),
                    envelope: EventEnvelope {
                        server: "net".into(),
                        event: Event::Timer {
                            id: job.id.clone(),
                            channel: job.channel.clone(),
                            due_at: job.due_at,
                            payload: job.payload.clone(),
                        },
                    },
                    completion: ScheduledCompletion::detached_for_test(job),
                },
            );
        };

        send(&tester, "!trivia 3", false);
        let opening = heard();
        assert!(
            opening[0].contains("starts a trivia round: 3 questions"),
            "{opening:?}"
        );
        assert!(opening[1].contains("Q1/3"), "{opening:?}");
        let first = answer_for(&opening[1]);
        send(&tester, "certainly not this", false);
        send(&tester, &first, false);
        let scored = heard().join("\n");
        assert!(
            scored.contains("✅ tester") && scored.contains("+10") && scored.contains("+3 brass"),
            "{scored}"
        );

        step(); // question 2
        let second = heard().join("\n");
        assert!(second.contains("Q2/3"), "{second}");
        step(); // its hint
        assert!(heard().join("\n").contains("💡 Hint"));
        step(); // nobody got it
        assert!(heard().join("\n").contains("⏰ Nobody got it"));

        step(); // question 3
        let third = heard().join("\n");
        send(&friend, &answer_for(&third), false);
        assert!(heard().join("\n").contains("✅ friend"));
        // Only the starter or an admin may stop a round, but this one is about to end anyway.
        step();
        let ending = heard().join("\n");
        assert!(
            ending.contains("🏁 Round over!")
                && ending.contains("share the round (+15 brass each)"),
            "{ending}"
        );
        let balance = |id: &str| {
            base.db
                .kv_get_blocking("gacha", &format!("economy:balance:net:{id}"))
                .unwrap()
                .unwrap_or_default()
        };
        assert_eq!(
            balance(&tester.id),
            "18",
            "3 for the answer, 15 for the round"
        );
        assert_eq!(balance(&friend.id), "18");

        send(&tester, "!trivia top", false);
        let top = heard().join("\n");
        assert!(
            top.contains("1. f\u{200B}riend 10") && top.contains("t\u{200B}ester 10"),
            "{top}"
        );
        send(&tester, "!trivia me", false);
        assert!(heard()
            .join("\n")
            .contains("10 points · answered 1 · rounds won 1"));

        send(&friend, "!trivia 3", false);
        heard();
        send(&tester, "!trivia stop", false);
        assert!(heard()
            .join("\n")
            .contains("Only whoever started the round"));
        send(&tester, "!trivia stop", true);
        assert!(heard().join("\n").contains("🏁 Round stopped."));
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn subwave_wasm_archives_only_opted_in_channel_messages_and_resolves_shortcuts() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/subwave.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/subwave.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let profile = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "subwave".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        let send = |target: &str, text: &str, private: bool| {
            let mut env = envelope("net", text, private);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = profile.id.clone();
            message.target = target.into();
            dispatch(workers, &base, &env);
        };
        base.settings.lock().unwrap().set_override(
            "subwave",
            "enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        let url = "https://example-artist.bandcamp.com/track/song";
        send("#other", url, false);
        send("Jeeves", url, true);
        send("#chan", url, false);
        send("#music", "!toptracks", false);
        let start = std::time::Instant::now();
        let output = loop {
            if let Ok(TransportAction::Privmsg { target, text }) = actions.try_recv() {
                assert_eq!(target, "#music");
                break text;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "no Subwave response"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            output.contains("shares 1 · contributors 1") && output.contains(url),
            "{output}"
        );
        let shares = base
            .db
            .subwave_export_blocking("net", &profile.id)
            .unwrap()
            .shares;
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].channel, "#chan");
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        worker
            .tx
            .send(WorkerMsg::AdminCommand {
                request: ModuleAdminCommandRequest {
                    server: "net".into(),
                    args: "#music music global".into(),
                },
                reply,
            })
            .unwrap();
        let response = rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        assert!(
            response.messages[0].contains("shares 1 · recordings 1"),
            "{response:?}"
        );
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn stats_publish_a_page_that_names_only_public_people() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/stats.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/stats.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend) = (profile("tester"), profile("friend"));
        // Only tester has made their achievements public.
        base.db
            .achievement_public_blocking("net", &tester.id, true)
            .unwrap();
        let worker = spawn_worker(path, "stats".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        for key in ["enabled", "public_page"] {
            base.settings.lock().unwrap().set_override(
                "stats",
                key,
                jeeves_abi::SettingScope::Channel,
                "net",
                "#chan",
                Some("true".into()),
            );
        }
        let mut say = |who: &jeeves_abi::Profile, text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = who.id.clone();
            message.nick = who.nick.clone();
            message.display = who.nick.clone();
            dispatch(workers, &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_millis(1_500);
            while std::time::Instant::now() < deadline {
                if let Ok(TransportAction::Privmsg { .. }) = actions.try_recv() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        for _ in 0..3 {
            say(&friend, "good morning");
        }
        say(&tester, "is the kettle on?");
        say(&tester, "!stats"); // saves counts, which publishes the page
        let channels = crate::publicstats::public_channels(&base.db, &base.settings).unwrap();
        assert_eq!(channels.len(), 1, "{channels:?}");
        let all = &channels[0].boards[2].entries;
        assert_eq!(
            all.iter()
                .map(|entry| (entry.name.clone(), entry.lines))
                .collect::<Vec<_>>(),
            [(None, 3), (Some("tester".into()), 1)],
            "friend isn't public, so they're someone"
        );
        let (_, _, html, _) =
            crate::publicstats::page(&channels, "server=net&channel=%23chan").unwrap();
        assert!(html.contains("tester") && html.contains("<em>someone</em>"));
        assert!(!html.contains(&friend.id) && !html.contains(&tester.id));
        let talk = crate::publicstats::talk_for(&channels, "net", &tester.id);
        assert_eq!((talk.len(), talk[0].lines, talk[0].rank), (1, 1, 2));
        assert!(crate::publicstats::talk_for(&channels, "net", &friend.id).is_empty());

        // Opting out removes them from the published page too, not just the counts.
        say(&friend, "!stats private");
        let channels = crate::publicstats::public_channels(&base.db, &base.settings).unwrap();
        assert!(
            channels[0].boards.iter().all(|board| board
                .entries
                .iter()
                .all(|entry| entry.profile_id != friend.id)),
            "{channels:?}"
        );
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn stats_award_the_week_and_digest_it() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        if ["stats", "history"]
            .iter()
            .any(|name| !modules_dir.join(format!("{name}.wasm")).exists())
        {
            eprintln!("skipping: stats/history wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend) = (profile("tester"), profile("friend"));
        let workers = ["stats", "history"]
            .iter()
            .map(|name| {
                spawn_worker(
                    modules_dir.join(format!("{name}.wasm")),
                    (*name).into(),
                    base.clone(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        publish_achievements(&base, &workers);
        base.settings.lock().unwrap().set_override(
            "stats",
            "enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        let send = |who: &jeeves_abi::Profile, text: &str, action: bool| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = who.id.clone();
            message.nick = who.nick.clone();
            message.display = who.nick.clone();
            message.is_action = action;
            dispatch(&workers, &base, &env);
        };
        send(&tester, "is it ready?", false);
        send(&tester, "is it ready yet?", false);
        send(&friend, "THE BUTLER DID IT", false);
        send(&friend, "the butler did it https://example.com", false);
        send(&friend, "bows", true);
        std::thread::sleep(Duration::from_millis(300));
        while actions.try_recv().is_ok() {}
        // Everything posted to #chan until it goes quiet.
        let mut ask = |who: &jeeves_abi::Profile, text: &str| -> Vec<String> {
            send(who, text, false);
            let mut lines = Vec::new();
            let mut quiet_since = std::time::Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(1_500) {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        lines.push(text);
                        quiet_since = std::time::Instant::now();
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            lines
        };

        let awards = ask(&tester, "!stats awards").join("\n");
        assert!(
            awards.contains("The Inquisitor, t\u{200B}ester (2 questions)")
                && awards.contains("Caps Lock Champion, f\u{200B}riend (1 shouted lines)")
                && awards.contains("Link Librarian, f\u{200B}riend (1 links)")
                && awards.contains("Most Theatrical, f\u{200B}riend (1 actions)"),
            "{awards}"
        );
        assert!(ask(&tester, "!stats awards last")[0].contains("No awards for #chan last week"));

        // An empty quote book adds nothing to the digest.
        let digest = ask(&tester, "!stats digest");
        assert!(
            digest[0].starts_with("📰 This week so far in #chan: 5 lines")
                || digest[0].contains("This week so far in #chan: 5 lines"),
            "{digest:?}"
        );
        assert!(digest.iter().any(|line| line.contains("🎖")), "{digest:?}");
        assert!(
            !digest.iter().any(|line| line.contains("Remember this?")),
            "{digest:?}"
        );
        let saved = ask(&tester, "!quote add friend butler").join("\n");
        assert!(saved.to_lowercase().contains("butler"), "{saved}");
        let digest = ask(&tester, "!stats digest");
        assert!(
            digest
                .iter()
                .any(|line| line.contains("Remember this?")
                    && line.to_lowercase().contains("butler")),
            "{digest:?}"
        );

        // With the digest on, the next line books Monday 09:00 New York time.
        base.settings.lock().unwrap().set_override(
            "stats",
            "digest",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        send(&tester, "one more", false);
        std::thread::sleep(Duration::from_millis(300));
        let job = base
            .scheduler
            .list_all_blocking()
            .unwrap()
            .into_iter()
            .find(|job| job.module == "stats" && job.id.starts_with("digest:"))
            .expect("a digest is booked");
        let local = crate::local_time::local_time("America/New_York", job.due_at).unwrap();
        assert_eq!(
            (local.weekday.as_str(), local.hour_24, local.minute),
            ("Monday", 9, 0),
            "{job:?}"
        );
        // Delivered, it has nothing from last week to report, and books the following Monday.
        dispatch_scheduled(
            &workers,
            &base,
            ScheduledDelivery {
                module: "stats".into(),
                envelope: EventEnvelope {
                    server: "net".into(),
                    event: Event::Timer {
                        id: job.id.clone(),
                        channel: job.channel.clone(),
                        due_at: job.due_at,
                        payload: job.payload.clone(),
                    },
                },
                completion: ScheduledCompletion::detached_for_test(job.clone()),
            },
        );
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !std::iter::from_fn(|| actions.try_recv().ok()).any(
                |action| matches!(action, TransportAction::Privmsg { text, .. } if text.contains("📰"))
            ),
            "an empty last week isn't posted"
        );
        let next = base
            .scheduler
            .list_all_blocking()
            .unwrap()
            .into_iter()
            .find(|next| next.id == job.id)
            .expect("the next digest is booked");
        assert!(next.due_at >= job.due_at, "{next:?} after {job:?}");
        for worker in &workers {
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
    }

    #[test]
    fn birthdays_are_greeted_once_where_people_speak() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/birthdays.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/birthdays.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let today = crate::local_time::local_time("UTC", now_secs()).unwrap();
        base.db
            .profile_set_blocking(jeeves_abi::ProfileUpdate {
                server: "net".into(),
                nick: "tester".into(),
                title: None,
                birthday: Some(format!("{:02}-{:02}-1990", today.month, today.day)),
                pronoun_subject: None,
                pronoun_object: None,
                pronoun_possessive: None,
                location_display: None,
                location_label: None,
                lat: None,
                lon: None,
                timezone: None,
            })
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let mut worker = spawn_worker(path.clone(), "birthdays".into(), base.clone()).unwrap();
        publish_settings(&base, std::slice::from_ref(&worker));
        publish_achievements(&base, std::slice::from_ref(&worker));
        let mut speak = |worker: &Worker| -> Option<String> {
            let mut env = envelope("net", "morning all", false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(std::slice::from_ref(worker), &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_millis(1_500);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) if !text.contains(" unlocked ") => {
                        return Some(text)
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(_) => return None,
                }
            }
        };
        assert_eq!(speak(&worker), None, "off unless a channel turns it on");
        base.settings.lock().unwrap().set_override(
            "birthdays",
            "enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#chan",
            Some("true".into()),
        );
        let greeting = speak(&worker).expect("a greeting");
        assert!(
            greeting.contains("tester") && greeting.contains("25 brass"),
            "{greeting}"
        );
        let balance = base
            .db
            .kv_get_blocking("gacha", &format!("economy:balance:net:{}", tester.id))
            .unwrap();
        assert_eq!(balance.as_deref(), Some("25"));
        assert_eq!(speak(&worker), None, "once a day");
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        worker = spawn_worker(path, "birthdays".into(), base.clone()).unwrap();
        assert_eq!(speak(&worker), None, "and once a year, across restarts");
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn dice_roll_flip_choose_and_divine() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/dice.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/dice.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let worker = spawn_worker(path, "dice".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_achievements(&base, workers);
        let mut say = |text: &str, private: bool| -> String {
            dispatch(workers, &base, &envelope("net", text, private));
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { text, .. }) => break text,
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply to {text}: {error}"),
                }
            }
        };
        let roll = say("!roll 2d6+3 damage", false);
        let total: i64 = roll.rsplit("= ").next().unwrap().trim().parse().unwrap();
        assert!(
            roll.contains("rolls 2d6+3 (damage): [") && (5..=15).contains(&total),
            "{roll}"
        );
        assert!(
            say("!dice d20", false).contains("rolls d20: ["),
            "the alias rolls"
        );
        assert!(say("!roll 500d6", false).contains("rather a lot of dice"));
        let coin = say("!coin", true);
        assert!(
            coin.contains("heads") || coin.contains("tails"),
            "the shortcut flips, by PM too: {coin}"
        );
        let choice = say("!choose tea | coffee", false);
        assert!(
            choice.contains("go with tea") || choice.contains("go with coffee"),
            "{choice}"
        );
        assert!(say("!choose tea", false).contains("at least two"));
        assert!(say("!8ball", false).contains("yes-or-no question"));
        assert!(!say("!8ball will it rain?", false).is_empty());
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn brass_can_be_wagered_given_and_looked_back_on() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/gacha.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/gacha.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["tester", "friend"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let profile = |nick: &str| base.db.profile_get_blocking("net", nick).unwrap().unwrap();
        let (tester, friend) = (profile("tester"), profile("friend"));
        base.db
            .economy_change_blocking(
                jeeves_abi::EconomyTransactionRequest {
                    server: "net".into(),
                    profile_id: tester.id.clone(),
                    amount: 1_000,
                    event_id: "test:seed".into(),
                    reason: "test".into(),
                },
                false,
            )
            .unwrap();
        let worker = spawn_worker(path, "gacha".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        let set = |key: &str, value: &str| {
            base.settings.lock().unwrap().set_override(
                "gacha",
                key,
                jeeves_abi::SettingScope::Global,
                "",
                "",
                Some(value.into()),
            );
        };
        set("game_room", "#chan");
        set("daily_loss_limit", "5");
        let mut say = |text: &str| -> String {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(workers, &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { target, text })
                        if target == "#chan" && !text.contains(" unlocked ") =>
                    {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply to {text}: {error}"),
                }
            }
        };
        let balance = |id: &str| -> u64 {
            base.db
                .kv_get_blocking("gacha", &format!("economy:balance:net:{id}"))
                .unwrap()
                .unwrap_or_default()
                .parse()
                .unwrap_or(0)
        };

        assert!(say("!brass flip 10").contains("enough wagering for today"));
        assert_eq!(balance(&tester.id), 1_000, "a refused bet takes nothing");
        set("daily_loss_limit", "1000");
        assert!(say("!brass flip 0").contains("!brass flip <amount>"));
        assert!(say("!brass flip 500").contains("up to 100 brass"));
        let flip = say("!brass flip 10");
        let after_flip = balance(&tester.id);
        assert!(
            (flip.contains("Heads!") && after_flip == 1_010)
                || (flip.contains("Tails.") && after_flip == 990),
            "{flip} / {after_flip}"
        );
        let spin = say("!slots");
        assert!(spin.contains("🎰"), "the shortcut spins: {spin}");
        let after_spin = balance(&tester.id);

        assert!(say("!brass give tester 5").contains("merely holding it"));
        assert!(say("!brass give nobody 5").contains("I don't know nobody"));
        assert!(say("!brass give friend 30").contains("gives 30 brass to friend"));
        assert_eq!(balance(&friend.id), 30);
        assert_eq!(balance(&tester.id), after_spin - 30);
        assert!(say("!brass give friend 500").contains("You can give 170 more brass today"));

        let history = say("!brass history");
        assert!(
            history.contains("−30 gift sent") && history.contains("slots"),
            "{history}"
        );
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn eggs_grant_cosmetics_that_show_on_profiles_and_leaderboards() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        let names = ["gacha", "achievements", "users"];
        if names
            .iter()
            .any(|name| !modules_dir.join(format!("{name}.wasm")).exists())
        {
            eprintln!("skipping: gacha/achievements/users wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        base.db
            .economy_change_blocking(
                jeeves_abi::EconomyTransactionRequest {
                    server: "net".into(),
                    profile_id: tester.id.clone(),
                    amount: 100 * 50,
                    event_id: "test:seed".into(),
                    reason: "test".into(),
                },
                false,
            )
            .unwrap();
        let workers = names
            .iter()
            .map(|name| {
                spawn_worker(
                    modules_dir.join(format!("{name}.wasm")),
                    (*name).into(),
                    base.clone(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        publish_achievements(&base, &workers);
        base.settings.lock().unwrap().set_override(
            "gacha",
            "game_room",
            jeeves_abi::SettingScope::Global,
            "",
            "",
            Some("#chan".into()),
        );
        let mut say = |text: &str| -> String {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.id.clone();
            dispatch(&workers, &base, &env);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                match actions.try_recv() {
                    // Mythic pulls also announce in another room, and unlock announcements
                    // arrive after a few seconds' debounce; only the command's reply matters here.
                    Ok(TransportAction::Privmsg { target, text })
                        if target == "#chan"
                            && !text.contains(" unlocked ")
                            && !text.contains(" attained ") =>
                    {
                        break text
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply to {text}: {error}"),
                }
            }
        };

        // `!pull` is a shortcut for `!egg pull`: buy and hatch at once. One egg in twelve holds a
        // cosmetic, so a hundred pulls all but guarantee at least one.
        let mut cosmetic_found = false;
        for _ in 0..100 {
            let reply = say("!pull");
            assert!(
                reply.contains("pays 50 brass") || reply.contains("exchanged"),
                "{reply}"
            );
            cosmetic_found |= reply.contains("something to wear");
        }
        assert!(cosmetic_found, "no cosmetic in a hundred eggs");
        // Duplicate cosmetics refund 20 brass, so a few more pulls may be affordable.
        assert!(
            (0..20).any(|_| say("!pull").contains("An egg costs 50 brass")),
            "brass never ran out"
        );

        // A known badge, granted the way an egg grants it, can be worn and shows everywhere.
        base.db
            .cosmetic_grant_blocking(
                "gacha",
                jeeves_abi::CosmeticGrantRequest {
                    server: "net".into(),
                    profile_id: tester.id.clone(),
                    cosmetic: jeeves_abi::Cosmetic {
                        kind: jeeves_abi::CosmeticKind::Badge,
                        id: "owl".into(),
                        name: "owl badge".into(),
                        value: "🦉".into(),
                        module: String::new(),
                        acquired_at: 0,
                    },
                    event_id: "test:owl".into(),
                },
                1,
            )
            .unwrap();
        assert!(say("!wardrobe").contains("🦉 owl"));
        assert!(say("!wear owl").contains("now wears the owl badge 🦉"));
        let whoami = say("!whoami");
        assert!(whoami.contains("🦉 tester — title"), "{whoami}");

        let summary = say("!achievements");
        assert!(
            summary.contains("🦉 tester") && summary.contains("Recent:"),
            "{summary}"
        );
        let top = say("!achievements top");
        assert!(top.contains("1. 🦉 t\u{200B}ester"), "{top}");
        assert!(say("!achievements rare").contains("among 1 collector:"));
        assert!(say("!achievements list GACHA").contains("gacha"));
        assert!(say("!achievements list nosuchthing").contains("No profile"));
        assert!(say("!achievements digest on").contains("every Sunday at 18:00 UTC"));
        assert!(say("!achievements digest").contains("next is due"));
        // The weekly timer posts the week's unlocks to the channel, without highlighting anyone.
        workers[1]
            .tx
            .send(WorkerMsg::Event(Arc::new(EventEnvelope {
                server: "net".into(),
                event: Event::Timer {
                    id: "digest:test".into(),
                    channel: "#chan".into(),
                    due_at: 0,
                    payload: r#"{"since":0}"#.into(),
                },
            })))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let digest = loop {
            match actions.try_recv() {
                Ok(TransportAction::Privmsg { target, text })
                    if target == "#chan" && text.contains("This week's") =>
                {
                    break text
                }
                Ok(_) => {}
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("no digest: {error}"),
            }
        };
        assert!(
            digest.contains("This week's achievements") && digest.contains("t\u{200B}ester"),
            "{digest}"
        );

        for worker in &workers {
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
    }

    /// The built weather module with its commands, settings, and achievements published, and the
    /// profile id of `tester`.
    fn weather_worker_for_test(
    ) -> Option<(ModuleBase, mpsc::Receiver<TransportAction>, Worker, String)> {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/weather.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/weather.wasm not built");
            return None;
        }
        let (mut base, actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        base.db
            .profile_ensure_blocking("net", "tester", 100)
            .unwrap();
        let tester = base
            .db
            .profile_get_blocking("net", "tester")
            .unwrap()
            .unwrap();
        let worker = spawn_worker(path, "weather".into(), base.clone()).unwrap();
        let workers = std::slice::from_ref(&worker);
        publish_commands(&base, workers);
        publish_settings(&base, workers);
        publish_achievements(&base, workers);
        Some((base, actions, worker, tester.id))
    }

    fn next_reply(actions: &mut mpsc::Receiver<TransportAction>) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            match actions.try_recv() {
                Ok(TransportAction::Privmsg { target, text }) if target == "#chan" => break text,
                Ok(_) => {}
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("no reply: {error}"),
            }
        }
    }

    #[test]
    fn weather_alert_broadcasts_are_admin_started_with_personal_opt_out() {
        let Some((base, mut actions, worker, tester)) = weather_worker_for_test() else {
            return;
        };
        let mut say = |text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = tester.clone();
            dispatch(std::slice::from_ref(&worker), &base, &env);
            next_reply(&mut actions)
        };
        assert!(say("!weather alerts").contains("are off here"));
        assert!(say("!weather alerts on").contains("orange-or-worse"));
        assert!(base
            .db
            .scheduled_jobs_load_blocking()
            .unwrap()
            .iter()
            .any(|job| job.module == "weather" && job.id.starts_with("alerts:")));
        assert!(say("!weather alerts").contains("your location is watched"));
        assert!(say("!weather alerts me off").contains("won't be watched"));
        assert!(say("!weather alerts").contains("opted out"));
        assert!(say("!weather alerts off").contains("no more weather warnings"));
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn quotes_need_real_lines_and_karma_announces_with_reasons() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        let names = ["history", "karma"];
        if names
            .iter()
            .any(|name| !modules_dir.join(format!("{name}.wasm")).exists())
        {
            eprintln!("skipping: history/karma wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let mut ids = HashMap::new();
        for nick in ["tester", "bob"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
            let id = base
                .db
                .profile_get_blocking("net", nick)
                .unwrap()
                .unwrap()
                .id;
            ids.insert(nick, id);
        }
        let workers = names
            .iter()
            .map(|name| {
                spawn_worker(
                    modules_dir.join(format!("{name}.wasm")),
                    (*name).into(),
                    base.clone(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        publish_achievements(&base, &workers);
        let send = |nick: &str, text: &str| {
            let mut env = envelope("net", text, false);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = ids[nick].clone();
            message.nick = nick.into();
            message.display = nick.into();
            dispatch(&workers, &base, &env);
        };
        let mut reply_to = |nick: &str, text: &str| {
            send(nick, text);
            next_reply(&mut actions)
        };

        send("bob", "The butler did it, obviously");
        // Settle bob's line through both workers before quoting it.
        std::thread::sleep(Duration::from_millis(200));
        let saved = reply_to("tester", "!quote add bob butler");
        assert!(
            saved.contains("Saved quote #1 from bob: The butler did it, obviously"),
            "{saved}"
        );
        let refused = reply_to("tester", "!quote add bob I confess");
        assert!(refused.contains("hasn't said that here"), "{refused}");
        assert!(reply_to("tester", "!quote bob").contains("#1 <bob> The butler"));
        assert!(reply_to("tester", "!quote obviously").contains("#1"));
        assert!(reply_to("tester", "!quote nothing like this").contains("No quotes here match"));
        assert!(reply_to("tester", "!seen bob").contains("The butler did it"));

        let vote = reply_to("tester", "bob++ for solving the mystery");
        assert!(
            vote.contains("b\u{200B}ob → 1 (for solving the mystery)"),
            "{vote}"
        );
        let throttled = reply_to("tester", "bob++ again");
        assert!(throttled.contains("recently"), "{throttled}");
        // A second throttled vote is silent, so the next reply is the reasons lookup.
        send("tester", "bob++ and again");
        let reasons = reply_to("tester", "!karma reasons bob");
        assert!(reasons.contains("+for solving the mystery"), "{reasons}");
        assert!(reply_to("tester", "!karma given").contains("b\u{200B}ob (1)"));

        for worker in &workers {
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
    }

    #[test]
    fn memos_and_reminders_meet_people_where_they_are() {
        let modules_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules"));
        let names = ["memos", "reminders"];
        if names
            .iter()
            .any(|name| !modules_dir.join(format!("{name}.wasm")).exists())
        {
            eprintln!("skipping: memos/reminders wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let mut ids = HashMap::new();
        for nick in ["tester", "bob"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
            let id = base
                .db
                .profile_get_blocking("net", nick)
                .unwrap()
                .unwrap()
                .id;
            ids.insert(nick, id);
        }
        let workers = names
            .iter()
            .map(|name| {
                spawn_worker(
                    modules_dir.join(format!("{name}.wasm")),
                    (*name).into(),
                    base.clone(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        assert!(workers[0].join_events && !workers[1].join_events);
        publish_commands(&base, &workers);
        publish_settings(&base, &workers);
        publish_achievements(&base, &workers);
        let send = |nick: &str, text: &str, private: bool| {
            let mut env = envelope("net", text, private);
            let Event::Message(message) = &mut env.event else {
                unreachable!()
            };
            message.user_id = ids[nick].clone();
            message.nick = nick.into();
            message.display = nick.into();
            dispatch(&workers, &base, &env);
        };
        // Any line to anyone (channel, PM, or NOTICE), skipping unlock announcements.
        let next = |actions: &mut mpsc::Receiver<TransportAction>| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match actions.try_recv() {
                    Ok(TransportAction::Privmsg { target, text })
                    | Ok(TransportAction::Notice { target, text })
                        if !text.contains(" unlocked ") =>
                    {
                        break (target, text)
                    }
                    Ok(_) => {}
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("no reply: {error}"),
                }
            }
        };

        // Memos: typos are flagged, senders can see and withdraw, private memos go by PM.
        send("tester", "!tell alcie hello there", false);
        assert!(next(&mut actions).1.contains("I've never seen alcie"));
        send("tester", "!memos sent", false);
        assert!(next(&mut actions).1.contains("#1 to alcie"));
        send("tester", "!memos unsend 1", false);
        assert!(next(&mut actions).1.contains("won't be delivered"));
        send("tester", "!tell bob the parcel came", true);
        let (target, text) = next(&mut actions);
        assert_eq!(target, "tester");
        assert!(text.contains("privately"), "{text}");
        send("tester", "!tell bob see you at eight", false);
        assert!(next(&mut actions).1.contains("pass that on to bob"));
        // bob joins: the channel memo arrives by NOTICE, the private one by PM.
        dispatch(
            &workers,
            &base,
            &EventEnvelope {
                server: "net".into(),
                event: Event::UserJoined {
                    channel: "#chan".into(),
                    nick: "bob".into(),
                    account: None,
                },
            },
        );
        let mut delivered = [next(&mut actions), next(&mut actions)];
        delivered.sort();
        assert_eq!(delivered[0].0, "bob");
        assert_eq!(delivered[1].0, "bob");
        assert!(delivered
            .iter()
            .any(|(_, text)| text.contains("left for you in #chan") && text.contains("eight")));
        assert!(delivered
            .iter()
            .any(|(_, text)| text.contains("private message") && text.contains("parcel")));

        // Reminders: plain words, a compact list, consent for someone else, and snooze.
        send(
            "tester",
            "!remind me to check the oven in 10 minutes",
            false,
        );
        let (_, set) = next(&mut actions);
        assert!(
            set.contains("Reminder #1 set for") && set.contains("in 10 minutes"),
            "{set}"
        );
        send("tester", "!reminders", false);
        assert!(next(&mut actions)
            .1
            .contains("#1 in 10 minutes: check the oven"));
        send("tester", "!remind bob at 10 to eat cheese", false);
        let (_, asked) = next(&mut actions);
        assert!(
            asked.contains("bob, tester would like to remind you"),
            "{asked}"
        );
        send("bob", "!remind accept", false);
        let (_, accepted) = next(&mut actions);
        assert!(accepted.contains("reminder #1 from tester"), "{accepted}");
        let job = base
            .db
            .scheduled_jobs_load_blocking()
            .unwrap()
            .into_iter()
            .find(|job| {
                job.module == "reminders"
                    && job.owner_profile_id.as_deref() == Some(ids["tester"].as_str())
            })
            .unwrap();
        workers[1]
            .tx
            .send(WorkerMsg::Event(Arc::new(EventEnvelope {
                server: "net".into(),
                event: Event::Timer {
                    id: job.id.clone(),
                    channel: job.channel.clone(),
                    due_at: job.due_at,
                    payload: job.payload.clone(),
                },
            })))
            .unwrap();
        assert!(next(&mut actions)
            .1
            .contains("Reminder for tester: check the oven"));
        send("tester", "!snooze 5m", false);
        assert!(next(&mut actions).1.contains("again in 5 minutes"));

        for worker in &workers {
            let _ = worker.tx.try_send(WorkerMsg::Shutdown);
        }
    }

    #[test]
    fn profile_admin_inspects_and_plans_scoped_module_reset() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/ai.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/ai.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        base.db
            .profile_ensure_blocking("net", "Alice", 100)
            .unwrap();
        let profile = base
            .db
            .profile_get_blocking("net", "Alice")
            .unwrap()
            .unwrap();
        let key = format!("cooldown:{}:{}", hex("net"), hex(&profile.id));
        base.db.kv_set_blocking("ai", &key, "123").unwrap();
        let worker = spawn_worker(path, "ai".into(), base.clone()).unwrap();

        let inspected =
            inspect_profile_modules(std::slice::from_ref(&worker), &base, "net", &profile.id)
                .unwrap();
        let ai = inspected.iter().find(|entry| entry.module == "ai").unwrap();
        assert!(ai.error.is_none());
        assert!(ai.data.is_some());

        let plan = plan_profile_module_reset(
            std::slice::from_ref(&worker),
            &base,
            "net",
            &profile.id,
            "ai",
        )
        .unwrap();
        assert_eq!(plan.mutation_count(), 1);
        base.db
            .kv_apply_module_checked_blocking(&plan.module, plan.expected_entries, plan.mutations)
            .unwrap();
        assert_eq!(base.db.kv_get_blocking("ai", &key).unwrap(), None);
        let _ = worker.tx.try_send(WorkerMsg::Shutdown);
    }

    #[test]
    fn history_lifecycle_hook_rejects_malformed_state_and_isolates_networks() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/history.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/history.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        let mut plugin = load_one(&path, "history", &base).unwrap();
        let subject = DataSubject {
            server: "net".into(),
            profile_id: "profile-id".into(),
        };
        let malformed = ModuleDataRequest {
            version: DATA_LIFECYCLE_VERSION,
            subject: subject.clone(),
            aliases: vec!["Alice".into()],
            entries: vec![jeeves_abi::ModuleKvEntry {
                key: format!("quotes:{}:room:book", hex("net")),
                value: "not-json".into(),
            }],
        };
        assert!(call_data_delete(&mut plugin, &malformed).is_err());

        let other_network = ModuleDataRequest {
            version: DATA_LIFECYCLE_VERSION,
            subject,
            aliases: vec!["Alice".into()],
            entries: vec![jeeves_abi::ModuleKvEntry {
                key: format!("seen:{}:room:profile", hex("othernet")),
                value: serde_json::json!({
                    "user_id": "profile-id", "nick": "Alice", "display": "Alice",
                    "text": "private", "timestamp": 100
                })
                .to_string(),
            }],
        };
        assert!(call_data_delete(&mut plugin, &other_network)
            .unwrap()
            .mutations
            .is_empty());

        let legacy_alias = ModuleDataRequest {
            version: DATA_LIFECYCLE_VERSION,
            subject: DataSubject {
                server: "net".into(),
                profile_id: "profile-id".into(),
            },
            aliases: vec!["Alice".into(), "AliceAway".into()],
            entries: vec![jeeves_abi::ModuleKvEntry {
                key: format!("seen:{}:room:legacy", hex("net")),
                value: serde_json::json!({
                    "user_id": "Alice", "nick": "Alice", "display": "Alice",
                    "text": "legacy", "timestamp": 100
                })
                .to_string(),
            }],
        };
        assert_eq!(
            call_data_delete(&mut plugin, &legacy_alias)
                .unwrap()
                .mutations
                .len(),
            1
        );
    }

    #[test]
    fn deletion_resumes_when_an_absent_module_returns() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/reminders.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/reminders.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        base.db
            .profile_ensure_blocking("net", "Alice", 100)
            .unwrap();
        let profile = base
            .db
            .profile_get_blocking("net", "Alice")
            .unwrap()
            .unwrap();
        base.db
            .kv_set_blocking("reminders", &format!("sequence:net:{}", profile.id), "4")
            .unwrap();
        let job = DataDeletionJob {
            id: "resume-job".into(),
            server: "net".into(),
            profile_id: profile.id.clone(),
            requester_profile_id: profile.id,
            status: "pending".into(),
            confirmation_token: "resume-token".into(),
            confirmation_expires_at: 200,
            created_at: 100,
            updated_at: 100,
            last_error: None,
        };
        base.db
            .deletion_create_blocking(job.clone(), vec!["reminders".into()])
            .unwrap();

        assert!(process_deletion(&[], &base, &job).is_err());
        let worker = spawn_worker(path, "reminders".into(), base.clone()).unwrap();
        assert!(process_deletion(std::slice::from_ref(&worker), &base, &job).unwrap());
        assert!(base
            .db
            .profile_get_blocking("net", "Alice")
            .unwrap()
            .is_none());
        let _ = worker.tx.send(WorkerMsg::Shutdown);
    }

    fn hex(value: &str) -> String {
        value.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn capability_policy_keeps_privileged_controls_admin_only() {
        let path = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        let log = LogBus::new(8);
        let admin = load_capabilities(path, "admin", &log);
        let fishing = load_capabilities(path, "fishing", &log);
        let memos = load_capabilities(path, "memos", &log);
        assert!(admin.contains("bot_shutdown"));
        assert!(!fishing.contains("bot_shutdown"));
        assert!(fishing.contains("theme"));
        assert!(fishing.contains("irc_casefold"));
        assert_eq!(
            memos,
            [
                "send_message",
                "theme",
                "kv_get",
                "kv_set",
                "profile_get",
                "now",
                "setting_get",
                "log",
                "irc_casefold",
                "award_stats",
                "send_notice",
                "join_events",
            ]
            .into_iter()
            .map(str::to_string)
            .collect()
        );
    }

    #[test]
    fn aliases_are_canonicalized_only_for_the_owning_module() {
        let commands = CommandRegistry::shared();
        commands.lock().unwrap().replace_specs(
            vec![(
                "weather".into(),
                CommandSpec {
                    name: "weather".into(),
                    aliases: vec!["w".into()],
                    ..Default::default()
                },
            )],
            Default::default(),
        );
        let db = DbHandle::open(":memory:").unwrap();
        let log = LogBus::new(8);
        let (control, _) = mpsc::channel(1);
        let scheduler = test_scheduler(&db, &log);
        let base = ModuleBase {
            registry: Arc::new(Mutex::new(HashMap::new())),
            control,
            db,
            log,
            theme: crate::theme::ThemeStore::open("/tmp/jeeves-alias-test-theme.toml"),
            names: Arc::new(Mutex::new(Vec::new())),
            commands,
            recent: crate::recent::RecentLines::shared(),
            achievements: Arc::new(Mutex::new(HashMap::new())),
            achievement_announcements: Arc::new(Mutex::new(HashMap::new())),
            settings: SettingRegistry::shared(),
            scheduler,
            capabilities_path: PathBuf::new(),
            local_rules: LocalRules::default(),
            export_dir: std::env::temp_dir(),
            senders: Arc::new(Mutex::new(HashMap::new())),
            event_drops: Arc::default(),
        };
        let (weather_tx, weather_rx) = std::sync::mpsc::sync_channel(1);
        let (history_tx, history_rx) = std::sync::mpsc::sync_channel(1);
        let workers = vec![
            Worker {
                on_message: true,
                on_event: true,
                join_events: false,
                action_events: false,
                name: "weather".into(),
                commands: Vec::new(),
                settings: Vec::new(),
                achievements: None,
                lifecycle: false,
                tx: weather_tx,
            },
            Worker {
                on_message: true,
                on_event: true,
                join_events: false,
                action_events: false,
                name: "history".into(),
                commands: Vec::new(),
                settings: Vec::new(),
                achievements: None,
                lifecycle: false,
                tx: history_tx,
            },
        ];

        let mut workers = workers;
        workers[0].on_event = false;
        let raw = EventEnvelope {
            server: "net".into(),
            event: Event::Raw {
                command: "NOTICE".into(),
                args: Vec::new(),
            },
        };
        for _ in 0..128 {
            dispatch(&workers[..1], &base, &raw);
        }
        assert!(
            weather_rx.try_recv().is_err(),
            "unused startup events never fill the message queue"
        );
        dispatch(&workers[1..], &base, &raw);
        assert!(
            matches!(history_rx.recv().unwrap(), WorkerMsg::Event(event) if matches!(event.event, Event::Raw { .. })),
            "modules exporting on_event still receive raw events"
        );

        dispatch(&workers, &base, &envelope("net", "!w New York", false));
        let WorkerMsg::Event(weather) = weather_rx.recv().unwrap() else {
            panic!("expected weather event")
        };
        let WorkerMsg::Event(history) = history_rx.recv().unwrap() else {
            panic!("expected history event")
        };
        let Event::Message(weather) = &weather.event else {
            panic!("expected weather message")
        };
        let Event::Message(history) = &history.event else {
            panic!("expected history message")
        };
        assert_eq!(weather.text, "!weather New York");
        assert_eq!(history.text, "!w New York");

        dispatch(&workers, &base, &envelope("net", "!w New York", true));
        let WorkerMsg::Event(weather) = weather_rx.recv().unwrap() else {
            panic!("expected private weather event")
        };
        assert!(
            history_rx.try_recv().is_err(),
            "private commands stay with their owning module"
        );
        let Event::Message(weather) = &weather.event else {
            panic!("expected private weather message")
        };
        assert_eq!(weather.text, "!weather New York");
    }

    #[test]
    fn scoped_enabled_setting_blocks_only_matching_channel_dispatch() {
        let settings = SettingRegistry::shared();
        settings.lock().unwrap().replace_specs(vec![(
            "weather".into(),
            SettingSpec {
                key: "enabled".into(),
                description: String::new(),
                default: "true".into(),
                kind: jeeves_abi::SettingKind::Boolean,
                scopes: vec![
                    jeeves_abi::SettingScope::Global,
                    jeeves_abi::SettingScope::Network,
                    jeeves_abi::SettingScope::Channel,
                ],
                applies_immediately: true,
            },
        )]);
        settings.lock().unwrap().set_override(
            "weather",
            "enabled",
            jeeves_abi::SettingScope::Channel,
            "net",
            "#quiet",
            Some("false".into()),
        );
        let db = DbHandle::open(":memory:").unwrap();
        let log = LogBus::new(8);
        let (control, _) = mpsc::channel(1);
        let scheduler = test_scheduler(&db, &log);
        let commands = CommandRegistry::shared();
        commands.lock().unwrap().replace_specs(
            vec![(
                "weather".into(),
                CommandSpec {
                    name: "weather".into(),
                    description: "Weather lookup.".into(),
                    usage: "!weather <place>".into(),
                    aliases: Vec::new(),
                    ..Default::default()
                },
            )],
            Default::default(),
        );
        let mut base = ModuleBase {
            registry: Arc::new(Mutex::new(HashMap::new())),
            control,
            db,
            log,
            theme: crate::theme::ThemeStore::open("/tmp/jeeves-settings-test-theme.toml"),
            names: Arc::new(Mutex::new(Vec::new())),
            commands,
            recent: crate::recent::RecentLines::shared(),
            achievements: Arc::new(Mutex::new(HashMap::new())),
            achievement_announcements: Arc::new(Mutex::new(HashMap::new())),
            settings,
            scheduler,
            capabilities_path: PathBuf::new(),
            local_rules: LocalRules::default(),
            export_dir: std::env::temp_dir(),
            senders: Arc::new(Mutex::new(HashMap::new())),
            event_drops: Arc::default(),
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let workers = vec![Worker {
            on_message: true,
            on_event: true,
            join_events: false,
            action_events: false,
            name: "weather".into(),
            commands: Vec::new(),
            settings: Vec::new(),
            achievements: None,
            lifecycle: false,
            tx,
        }];

        dispatch(&workers, &base, &envelope("net", "hello", false));
        assert!(rx.try_recv().is_ok(), "#chan remains enabled");
        let mut quiet = envelope("net", "hello", false);
        let Event::Message(message) = &mut quiet.event else {
            unreachable!()
        };
        message.target = "#quiet".into();
        dispatch(&workers, &base, &quiet);
        assert!(rx.try_recv().is_err(), "#quiet override blocks dispatch");

        let mut command = envelope("net", "!weather New York", false);
        let Event::Message(message) = &mut command.event else {
            unreachable!()
        };
        message.target = "#quiet".into();
        dispatch(&workers, &base, &command);
        assert!(
            rx.try_recv().is_ok(),
            "a directly targeted command remains available"
        );

        base.local_rules = LocalRules::from_text(
            r##"
                [[rules]]
                server = "net"
                channel = "#main"
                profile_id = "profile-a"
                modules = ["weather"]
                drop_percent = 100
            "##,
        )
        .unwrap();
        let mut prank = envelope("net", "!weather New York", false);
        if let Event::Message(message) = &mut prank.event {
            message.target = "#main".into();
            message.user_id = "profile-a".into();
        } else {
            unreachable!()
        }
        dispatch(&workers, &base, &prank);
        assert!(
            rx.try_recv().is_err(),
            "local rule drops the selected command"
        );
        if let Event::Message(message) = &mut prank.event {
            message.target = "#games".into();
        } else {
            unreachable!()
        }
        dispatch(&workers, &base, &prank);
        assert!(rx.try_recv().is_ok(), "other channels remain unaffected");
    }

    #[test]
    fn scheduled_work_reaches_an_ambient_disabled_module() {
        let (base, _) = lifecycle_test_base();
        base.settings.lock().unwrap().replace_specs(vec![(
            "hunt".into(),
            SettingSpec {
                key: "enabled".into(),
                description: String::new(),
                default: "false".into(),
                kind: jeeves_abi::SettingKind::Boolean,
                scopes: vec![jeeves_abi::SettingScope::Channel],
                applies_immediately: true,
            },
        )]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let workers = vec![Worker {
            on_message: true,
            on_event: true,
            join_events: false,
            action_events: false,
            name: "hunt".into(),
            commands: Vec::new(),
            settings: Vec::new(),
            achievements: None,
            lifecycle: false,
            tx,
        }];
        let job = jeeves_abi::ScheduledJob {
            module: "hunt".into(),
            id: "social-hug:incident".into(),
            server: "net".into(),
            channel: "#chan".into(),
            owner_profile_id: Some("profile-a".into()),
            due_at: 130,
            payload: String::new(),
            created_at: 100,
        };
        let delivery = ScheduledDelivery {
            module: "hunt".into(),
            envelope: EventEnvelope {
                server: "net".into(),
                event: Event::Timer {
                    id: job.id.clone(),
                    channel: job.channel.clone(),
                    due_at: job.due_at,
                    payload: job.payload.clone(),
                },
            },
            completion: ScheduledCompletion::detached_for_test(job),
        };

        dispatch_scheduled(&workers, &base, delivery);
        match rx.try_recv() {
            Ok(WorkerMsg::Scheduled {
                envelope,
                completion,
            }) => {
                assert!(matches!(&envelope.event, Event::Timer { .. }));
                completion.finish(true);
            }
            _ => panic!("disabled ambient setting must not suppress explicit scheduled work"),
        }
    }

    #[test]
    fn hunt_wasm_declares_social_hug_contract() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/hunt.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/hunt.wasm not built");
            return;
        }
        let (base, _) = lifecycle_test_base();
        let mut logs = base.log.subscribe();
        let Some(worker) = spawn_worker(path, "hunt".into(), base) else {
            let messages = std::iter::from_fn(|| logs.try_recv().ok())
                .map(|event| event.message)
                .collect::<Vec<_>>()
                .join(" | ");
            panic!("hunt.wasm failed to load: {messages}");
        };

        assert!(worker
            .commands
            .iter()
            .any(|command| { command.name == "hug" && command.usage == "!hug [nick]" }));
        // `!reject` is a shortcut into `!hunt reject`, not a command of its own.
        assert!(worker.commands.iter().any(|command| {
            command.name == "hunt"
                && command
                    .shortcuts
                    .iter()
                    .any(|shortcut| shortcut.name == "reject" && shortcut.expands_to == "reject")
        }));
        for key in [
            "social_hugs_enabled",
            "hug_reject_seconds",
            "hug_cooldown_seconds",
        ] {
            assert!(worker.settings.iter().any(|setting| setting.key == key));
        }
        assert!(worker.lifecycle);

        let _ = worker.tx.send(WorkerMsg::Shutdown);
    }

    #[test]
    fn hunt_wasm_runs_a_social_hug_incident() {
        let receive_action = |actions: &mut mpsc::Receiver<TransportAction>| {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match actions.try_recv() {
                    Ok(action) => break action,
                    Err(mpsc::error::TryRecvError::Empty)
                        if std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("social hug produced no IRC action: {error}"),
                }
            }
        };
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../modules/hunt.wasm"
        ));
        if !path.exists() {
            eprintln!("skipping: modules/hunt.wasm not built");
            return;
        }
        let (mut base, mut actions) = lifecycle_test_base();
        base.capabilities_path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        ));
        for nick in ["Alice", "Bob"] {
            base.db.profile_ensure_blocking("net", nick, 100).unwrap();
        }
        let alice = base
            .db
            .profile_get_blocking("net", "Alice")
            .unwrap()
            .unwrap();
        let bob = base.db.profile_get_blocking("net", "Bob").unwrap().unwrap();
        let worker = spawn_worker(path, "hunt".into(), base.clone()).unwrap();
        let workers = vec![worker];
        publish_settings(&base, &workers);

        let mut attempt = envelope("net", "!hug Bob", false);
        let Event::Message(message) = &mut attempt.event else {
            unreachable!()
        };
        message.user_id = alice.id.clone();
        message.nick = "Alice".into();
        message.display = "Alice".into();
        workers[0]
            .tx
            .send(WorkerMsg::Event(Arc::new(attempt)))
            .unwrap();
        let action = receive_action(&mut actions);
        let TransportAction::Privmsg { target, text } = action else {
            panic!("social hug must produce a channel message")
        };
        assert_eq!(target, "#chan");
        assert!(text.contains("Alice"));
        assert!(text.contains("Bob"));

        let raw = base
            .db
            .kv_get_blocking("hunt", "social-hugs:net:#chan")
            .unwrap()
            .expect("social hug state was not stored");
        let state: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let pending = state["pending"].as_array().unwrap();
        if pending.is_empty() {
            base.db
                .kv_set_blocking(
                    "hunt",
                    "social-hugs:net:#chan",
                    &serde_json::json!({
                        "pending": [{
                            "id": "smoke-incident",
                            "initiator_id": alice.id,
                            "initiator_display": "Alice",
                            "target_id": bob.id,
                            "target_display": "Bob",
                            "created_at": now_secs(),
                            "expires_at": now_secs() + 60,
                        }],
                        "cooldowns": [],
                    })
                    .to_string(),
                )
                .unwrap();
        } else {
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0]["initiator_id"], alice.id);
            assert_eq!(pending[0]["target_id"], bob.id);
        }

        // What the host delivers for the `!reject` shortcut.
        let mut reject = envelope("net", "!hunt reject", false);
        let Event::Message(message) = &mut reject.event else {
            unreachable!()
        };
        message.user_id = bob.id.clone();
        message.nick = "Bob".into();
        message.display = "Bob".into();
        workers[0]
            .tx
            .send(WorkerMsg::Event(Arc::new(reject)))
            .unwrap();
        let rejection = receive_action(&mut actions);
        let TransportAction::Privmsg { target, text } = rejection else {
            panic!("social hug rejection must produce a channel message")
        };
        assert_eq!(target, "#chan");
        // The rejection line is drawn at random from a theme list, and not every line names the
        // hugger (e.g. "{target} shouts PARRY!"); every line names the one rejecting.
        assert!(text.contains("Bob"), "{text}");

        let raw = base
            .db
            .kv_get_blocking("hunt", "social-hugs:net:#chan")
            .unwrap()
            .unwrap();
        let state: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(state["pending"].as_array().unwrap().is_empty());

        let due_at = now_secs();
        base.db
            .kv_set_blocking(
                "hunt",
                "social-hugs:net:#chan",
                &serde_json::json!({
                    "pending": [{
                        "id": "completion-incident",
                        "initiator_id": alice.id,
                        "initiator_display": "Alice",
                        "target_id": bob.id,
                        "target_display": "Bob",
                        "created_at": due_at - 30,
                        "expires_at": due_at,
                    }],
                    "cooldowns": [],
                })
                .to_string(),
            )
            .unwrap();
        let job = jeeves_abi::ScheduledJob {
            module: "hunt".into(),
            id: "social-hug:completion-incident".into(),
            server: "net".into(),
            channel: "#chan".into(),
            owner_profile_id: Some(alice.id),
            due_at,
            payload: String::new(),
            created_at: due_at - 30,
        };
        workers[0]
            .tx
            .send(WorkerMsg::Scheduled {
                envelope: Arc::new(EventEnvelope {
                    server: "net".into(),
                    event: Event::Timer {
                        id: job.id.clone(),
                        channel: job.channel.clone(),
                        due_at,
                        payload: String::new(),
                    },
                }),
                completion: ScheduledCompletion::detached_for_test(job),
            })
            .unwrap();
        let completion = receive_action(&mut actions);
        let TransportAction::Privmsg { target, text } = completion else {
            panic!("social hug completion must produce a channel message")
        };
        assert_eq!(target, "#chan");
        assert!(text.contains("Alice"));
        assert!(text.contains("Bob"));

        let raw = base
            .db
            .kv_get_blocking("hunt", "social-hugs:net:#chan")
            .unwrap()
            .unwrap();
        let state: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(state["pending"].as_array().unwrap().is_empty());

        let _ = workers[0].tx.send(WorkerMsg::Shutdown);
    }

    /// Load the real admin.wasm and confirm commands drive host functions on the right server:
    /// `!ping` produces a reply action on that network, `!shutdown` produces a reply plus a
    /// Control::Shutdown.
    #[tokio::test]
    async fn admin_commands_drive_host_functions() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../modules");
        if !std::path::Path::new(dir).join("admin.wasm").exists() {
            eprintln!("skipping: modules/admin.wasm not built");
            return;
        }

        let db = DbHandle::open(":memory:").unwrap();
        let profile = db
            .profile_resolve(
                "testnet",
                "tester",
                Some("tester-account".into()),
                now_secs(),
            )
            .await
            .unwrap();
        let data_db = db.clone();
        let sequence_key = format!("sequence:testnet:{}", profile.id);
        let seed_db = db.clone();
        let seed_key = sequence_key.clone();
        tokio::task::spawn_blocking(move || {
            seed_db
                .kv_set_blocking("reminders", &seed_key, "7")
                .unwrap();
        })
        .await
        .unwrap();
        let log = LogBus::new(64);
        let (actions_tx, mut actions_rx) = mpsc::channel::<TransportAction>(16);
        let (control_tx, mut control_rx) = mpsc::channel::<Control>(16);
        let registry: ServerRegistry = Arc::new(Mutex::new(HashMap::new()));
        registry
            .lock()
            .unwrap()
            .insert("testnet".to_string(), actions_tx);
        let theme_path =
            std::env::temp_dir().join(format!("jeeves-modtest-theme-{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&theme_path);
        let theme = crate::theme::ThemeStore::open(&theme_path);
        let capabilities = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../module-capabilities.toml"
        );
        let host = spawn(
            ModulePaths {
                modules_dir: dir.into(),
                capabilities_path: capabilities.into(),
                export_dir: std::env::temp_dir(),
                local_rules_path: None,
            },
            registry,
            control_tx,
            db,
            log,
            theme,
        );

        // !ping -> reply "pong" to the channel on the originating network.
        host.events
            .send(envelope("testnet", "!ping", false))
            .await
            .unwrap();
        // The first reply waits for every built module to compile, which in a debug build under
        // a parallel test run takes a while and grows with each module added.
        let act = tokio::time::timeout(Duration::from_secs(120), actions_rx.recv())
            .await
            .expect("timed out waiting for ping reply")
            .unwrap();
        match act {
            TransportAction::Privmsg { target, text } => {
                assert_eq!(target, "#chan");
                // Reply text now comes from the theme (a random default variant) — just confirm
                // a non-empty themed string was produced on the right network.
                assert!(!text.is_empty(), "expected a themed pong reply");
            }
            other => panic!("expected pong privmsg, got {other:?}"),
        }
        let registered = host.commands.lock().unwrap().snapshot();
        assert!(registered.iter().any(|command| {
            command.module == "weather"
                && command.name == "weather"
                && command.aliases.iter().any(|alias| alias == "w")
        }));
        assert!(registered
            .iter()
            .any(|command| command.module == "data" && command.name == "mydata"));
        assert!(registered.iter().any(|command| {
            command.module == "fishing"
                && command.name == "fish"
                && command
                    .shortcuts()
                    .iter()
                    .any(|shortcut| shortcut.name == "yes")
        }));

        // The host-owned PM command calls every loaded lifecycle hook and returns only by PM.
        let mut mydata = envelope("testnet", "!mydata summary", true);
        let Event::Message(message) = &mut mydata.event else {
            unreachable!()
        };
        message.user_id = profile.id.clone();
        host.events.send(mydata).await.unwrap();
        let act = tokio::time::timeout(Duration::from_secs(25), actions_rx.recv())
            .await
            .expect("timed out waiting for data summary")
            .unwrap();
        let TransportAction::Privmsg { target, text } = act else {
            panic!("expected private data summary")
        };
        assert_eq!(target, "tester");
        assert!(text.contains("Stored data"), "response: {text}");

        // Confirmation drives all module hooks, removes owned host data, and finishes the journal.
        let mut deletion = envelope("testnet", "!mydata delete", true);
        let Event::Message(message) = &mut deletion.event else {
            unreachable!()
        };
        message.user_id = profile.id.clone();
        host.events.send(deletion).await.unwrap();
        let prompt = tokio::time::timeout(Duration::from_secs(25), actions_rx.recv())
            .await
            .expect("timed out waiting for deletion prompt")
            .unwrap();
        let TransportAction::Privmsg { text, .. } = prompt else {
            panic!("expected private deletion prompt")
        };
        let token = text.split_whitespace().last().unwrap();
        let mut confirmation = envelope("testnet", &format!("!mydata confirm {token}"), true);
        let Event::Message(message) = &mut confirmation.event else {
            unreachable!()
        };
        message.user_id = profile.id.clone();
        host.events.send(confirmation).await.unwrap();
        let completed = tokio::time::timeout(Duration::from_secs(25), actions_rx.recv())
            .await
            .expect("timed out waiting for deletion completion")
            .unwrap();
        let TransportAction::Privmsg { text, .. } = completed else {
            panic!("expected private deletion result")
        };
        assert!(text.contains("deleted"), "response: {text}");
        assert!(data_db
            .profile_get("testnet", "tester")
            .await
            .unwrap()
            .is_none());
        let check_db = data_db.clone();
        assert!(tokio::task::spawn_blocking(move || check_db
            .kv_get_blocking("reminders", &sequence_key)
            .unwrap())
        .await
        .unwrap()
        .is_none());
        let registered_settings = host.settings.lock().unwrap().snapshot();
        assert!(registered_settings.iter().any(|setting| {
            setting.module == "memos" && setting.spec.key == "retention_seconds"
        }));
        assert!(registered_settings.iter().any(|setting| {
            setting.module == "triggers"
                && setting.spec.key == "enabled"
                && setting.spec.default == "false"
        }));
        assert!(registered_settings
            .iter()
            .any(|setting| setting.module == "clock" && setting.spec.key == "enabled"));
        assert!(registered
            .iter()
            .any(|command| command.module == "memos" && command.name == "tell"));
        assert!(registered.iter().any(|command| {
            command.module == "clock"
                && command.name == "time"
                && command.aliases.iter().any(|alias| alias == "clock")
        }));
        assert!(registered
            .iter()
            .any(|command| command.module == "reminders" && command.name == "remind"));

        // The fishing module must route even its static help output through theme.toml.
        if std::path::Path::new(dir).join("fishing.wasm").exists() {
            let mut fishing = envelope("testnet", "!fish help", false);
            if let Event::Message(msg) = &mut fishing.event {
                msg.user_id = "00000000-0000-4000-8000-000000000001".into();
            }
            host.events.send(fishing).await.unwrap();
            let reply = tokio::time::timeout(Duration::from_secs(15), actions_rx.recv())
                .await
                .expect("timed out waiting for fishing help")
                .unwrap();
            assert!(matches!(reply, TransportAction::Privmsg { .. }));
            let written = std::fs::read_to_string(&theme_path).unwrap();
            assert!(written.contains("[fishing]"), "theme file: {written}");
            assert!(written.contains("help"), "theme file: {written}");
        }

        if std::path::Path::new(dir).join("history.wasm").exists() {
            let mut original = envelope("testnet", "I mistyped ctas", false);
            if let Event::Message(message) = &mut original.event {
                message.user_id = "00000000-0000-4000-8000-000000000002".into();
            }
            host.events.send(original).await.unwrap();
            let mut correction = envelope("testnet", "s/ctas/cats/", false);
            if let Event::Message(message) = &mut correction.event {
                message.user_id = "00000000-0000-4000-8000-000000000002".into();
            }
            host.events.send(correction).await.unwrap();
            let reply = tokio::time::timeout(Duration::from_secs(15), actions_rx.recv())
                .await
                .expect("timed out waiting for sed correction")
                .unwrap();
            let TransportAction::Privmsg { text, .. } = reply else {
                panic!("expected sed correction reply")
            };
            assert!(text.contains("cats"), "sed reply: {text}");
        }

        if std::path::Path::new(dir).join("reminders.wasm").exists() {
            let mut reminder = envelope(
                "testnet",
                "!remind me in 1 second to verify durable timers",
                false,
            );
            if let Event::Message(message) = &mut reminder.event {
                message.user_id = "00000000-0000-4000-8000-000000000003".into();
            }
            host.events.send(reminder).await.unwrap();
            let confirmation = tokio::time::timeout(Duration::from_secs(15), actions_rx.recv())
                .await
                .expect("timed out waiting for reminder confirmation")
                .unwrap();
            assert!(matches!(confirmation, TransportAction::Privmsg { .. }));
            let delivery = tokio::time::timeout(Duration::from_secs(15), actions_rx.recv())
                .await
                .expect("timed out waiting for durable reminder delivery")
                .unwrap();
            let TransportAction::Privmsg { target, text } = delivery else {
                panic!("expected reminder delivery")
            };
            assert_eq!(target, "#chan");
            assert!(text.contains("verify durable timers"), "delivery: {text}");
        }

        // !shutdown -> reply, then a Control::Shutdown.
        host.events
            .send(envelope("testnet", "!shutdown", true))
            .await
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(15), actions_rx.recv())
            .await
            .expect("timed out waiting for shutdown reply")
            .unwrap();
        assert!(matches!(reply, TransportAction::Privmsg { .. }));

        let ctl = tokio::time::timeout(Duration::from_secs(15), control_rx.recv())
            .await
            .expect("timed out waiting for shutdown control")
            .unwrap();
        assert!(
            matches!(ctl, Control::Shutdown),
            "expected Shutdown, got {ctl:?}"
        );
        let _ = std::fs::remove_file(theme_path);
    }
}
