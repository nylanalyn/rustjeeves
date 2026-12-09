//! Operator-owned hard pause, independent of ambient `enabled` settings and career selection.
use super::*;
use std::sync::{OnceLock, RwLock};

const CONFIG_PREFIX: &str = "module.operator.";
type Gates = Mutex<HashMap<String, Arc<RwLock<()>>>>;
static GATES: OnceLock<Gates> = OnceLock::new();

// Per-module locks permit run_commands callers to await another module without sharing a lock.
pub(super) fn gate(module: &str) -> Arc<RwLock<()>> {
    GATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .entry(module.into())
        .or_insert_with(|| Arc::new(RwLock::new(())))
        .clone()
}

pub(super) fn enabled(db: &DbHandle, module: &str) -> bool {
    match db.config_get_blocking(&format!("{CONFIG_PREFIX}{module}")) {
        Ok(None) => true,
        Ok(Some(value)) => value == "enabled",
        Err(_) => false,
    }
}

pub(super) fn command(
    base: &ModuleBase,
    workers: &[Worker],
    module: &str,
    selected: Option<bool>,
) -> Result<String> {
    anyhow::ensure!(
        !module.is_empty()
            && module.len() <= 64
            && module
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "invalid module name"
    );
    let loaded = workers.iter().any(|w| w.name == module);
    let previous = base
        .db
        .config_get_blocking(&format!("{CONFIG_PREFIX}{module}"))?;
    anyhow::ensure!(
        loaded || previous.is_some(),
        "unknown module '{module}'; load it first"
    );
    let gate = gate(module);
    let _guard = gate.write().unwrap();
    if let Some(selected) = selected {
        base.db.config_set_blocking(
            &format!("{CONFIG_PREFIX}{module}"),
            Some(if selected { "enabled" } else { "disabled" }),
        )?;
        if !selected {
            base.recent.purge_highlight_module(module);
        }
        base.log.info(
            "modules",
            format!(
                "operator {} module {module} globally",
                if selected { "enabled" } else { "disabled" }
            ),
        );
    }
    let enabled = enabled(&base.db, module);
    Ok(format!("{module}: operator {} globally; loaded: {loaded}. Data is retained. Enabling permits normal dispatch; scoped settings and career selection still apply. Privacy export/deletion remain available.", if enabled { "enabled" } else { "disabled" }))
}
