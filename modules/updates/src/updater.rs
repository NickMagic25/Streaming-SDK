//! A shared scheduler for the application's trusted inventory. The cache is
//! display-only. Every installation independently fetches and verifies its offer.
pub use super::channels::register_channels;
use super::{Module, Result, Status, Store, atomic, channels, components, read, sources};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::File,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const INTERVAL: u64 = 6 * 60 * 60;

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Off,
    Check,
    Install,
}

#[derive(Default, Deserialize, Serialize)]
struct Schedule {
    #[serde(default)]
    channel: Option<String>,
    mode: Mode,
    last_check: Option<u64>,
    next_check: Option<u64>,
    results: BTreeMap<String, Cached>,
}

#[derive(Default, Deserialize, Serialize)]
struct Cached {
    available: Option<Version>,
    error: Option<Issue>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
enum Issue {
    Check,
    Update,
    Rollback,
    Replay,
    Corrupt,
    Busy,
}

impl Issue {
    fn message(self) -> &'static str {
        match self {
            Self::Check => {
                "Could not retrieve or verify the signed release. Check the feed and publisher."
            }
            Self::Update => "Could not download, verify or save this release. Selection unchanged.",
            Self::Rollback => "Could not restore the previous selection.",
            Self::Replay => {
                "This version was superseded, rolled back or conflicts with a previous release. A newer release is required."
            }
            Self::Corrupt => "The selected release could not be verified. Try rollback.",
            Self::Busy => "Another update is in progress. Try again later.",
        }
    }
}

impl Schedule {
    fn read(file: &Path) -> Result<Self> {
        match File::open(file) {
            Ok(f) => {
                let mut schedule: Self = serde_json::from_slice(&read(f, 1 << 20)?)?;
                if !matches!(schedule.channel.as_deref(), Some("nightly" | "canary")) {
                    return Ok(schedule);
                }
                schedule.channel = Some("pre-release".into());
                schedule.results.clear();
                schedule.last_check = None;
                schedule.next_check = None;
                Ok(schedule)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn due(&self, now: u64, interval: u64) -> bool {
        self.mode != Mode::Off
            && self
                .next_check
                .is_none_or(|t| t <= now || t > now.saturating_add(interval))
    }

    fn set_mode(&mut self, mode: Mode, now: u64) {
        if self.mode != mode {
            self.mode = mode;
            self.next_check = (mode != Mode::Off).then_some(now);
        }
    }
}

pub(crate) fn channel(path: &Path) -> Result<String> {
    let file = path
        .with_extension("installed")
        .join("channels/schedule.json");
    Ok(Schedule::read(&file)?
        .channel
        .unwrap_or_else(|| "stable".into()))
}

fn cache_key(module: &Module, store: &Store) -> String {
    // Never reuse an offer after a pin, package or baseline change.
    let mut hash = Sha256::new();
    for field in [
        module.id,
        module.target,
        module.contract,
        module.bundled,
        &store.source.key,
        &store.source.repository,
    ] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    hex::encode(hash.finalize())
}

fn apply(store: &Store, module: &Module, action: &str, cache: &mut Cached) -> bool {
    // A stale or unsigned offer must not survive a failed check.
    *cache = Cached::default();
    match store.action(module, action) {
        Ok(outcome) => {
            if outcome.status == Status::Available {
                cache.available = Version::parse(&outcome.version).ok();
            }
            outcome.status == Status::Selected
        }
        Err(error) => {
            // Never return raw HTTP, filesystem, key or manifest errors to a UI.
            cache.error = Some(if error.is::<super::Replay>() {
                Issue::Replay
            } else if error.is::<std::fs::TryLockError>() {
                Issue::Busy
            } else {
                match action {
                    "rollback" => Issue::Rollback,
                    "update" => Issue::Update,
                    _ => Issue::Check,
                }
            });
            false
        }
    }
}

// Idle ticks verify only the signed pointer. Explicit status also verifies the
// selected artifact. The normal loader always validates the actual bytes.
fn selection(module: &Module, store: &Store, full: bool) -> Result<Option<Version>> {
    let Some(signed) = store.state()?.current else {
        return Ok(None);
    };
    if full {
        Ok(Some(store.load(module, &signed, false)?.version))
    } else {
        Ok(Some(store.verify(module, &signed)?.version))
    }
}

/// Run a single command on the approved inventory. App is "client" or "host".
/// Status and idle ticks require no repository access. Check and update accept
/// an optional ID, rollback requires one, and policy takes off/check/install.
/// One failed module never aborts the remaining independent releases.
pub fn run(
    app: &str,
    modules: &[Module<'_>],
    action: &str,
    argument: Option<&str>,
) -> Result<Value> {
    run_with(app, modules, action, argument, None)
}

/// Like [run], with a scoped application validator on each loaded payload.
/// The application validator applies only to its own supplied descriptors.
/// Private bootstrap components retain the distribution's validator.
pub fn run_with(
    app: &str,
    modules: &[Module<'_>],
    action: &str,
    argument: Option<&str>,
    validation: super::Validation<'_>,
) -> Result<Value> {
    let flag = match app {
        "host" => "STREAMING_MODULAR_HOST",
        "client" => "STREAMING_MODULAR_CLIENT",
        _ => return Err("unknown updater application".into()),
    };
    let components = if env::var_os(flag).is_some() {
        let executable = env::current_exe()?;
        components::inventory(executable.parent().ok_or("no application directory")?)?
    } else {
        Vec::new()
    };
    let private: Vec<_> = components.iter().map(|c| c.module()).collect();
    let inventory: Vec<_> = private
        .iter()
        .chain(
            modules
                .iter()
                .filter(|m| !private.iter().any(|p| p.id == m.id)),
        )
        .collect();
    let path = env::var_os("STREAMING_MODULES")
        .map(PathBuf::from)
        .or_else(|| channels::registered().map(|(_, p)| p.to_owned()));
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let check = |module: &Module, data: &[u8]| {
        if let Some(check) = validation
            && modules.iter().any(|m| std::ptr::eq(m, module))
        {
            check(module, data)?;
        }
        Ok(())
    };
    run_at_with(
        app,
        &inventory,
        action,
        argument,
        path.as_deref(),
        now,
        validation.map(|_| &check as _),
    )
}

#[cfg(test)]
fn run_at(
    app: &str,
    modules: &[&Module<'_>],
    action: &str,
    argument: Option<&str>,
    path: Option<&Path>,
    now: u64,
) -> Result<Value> {
    run_at_with(app, modules, action, argument, path, now, None)
}

fn run_at_with(
    app: &str,
    modules: &[&Module<'_>],
    action: &str,
    argument: Option<&str>,
    path: Option<&Path>,
    now: u64,
    validation: super::Validation<'_>,
) -> Result<Value> {
    let embedded = channels::registered().map(|(pins, _)| pins);
    let interval = if embedded.is_some() {
        4 * 60 * 60
    } else {
        INTERVAL
    };
    let (requested, target) = match (action, argument) {
        ("channel", Some(name)) if embedded.is_some() && channels::NAMES.contains(&name) => (None,None),
        ("policy", Some("off")) => (Some(Mode::Off), None),
        ("policy", Some("check")) => (Some(Mode::Check), None),
        ("policy", Some("install")) => (Some(Mode::Install), None),
        ("status" | "tick", None) | ("check" | "update", None) => (None, None),
        ("check" | "update" | "rollback", Some(id)) if !id.is_empty() => (None, Some(id)),
        _ => return Err("expected status, tick, check [ID], update [ID], rollback ID or policy off|check|install".into()),
    };
    let mut schedule = Schedule::default();
    let mut writer = None;
    if let Some(path) = path {
        let root = path
            .with_extension("installed")
            .join(if embedded.is_some() {
                "channels".to_owned()
            } else {
                format!("updater-{app}")
            });
        let file = root.join("schedule.json");
        schedule = Schedule::read(&file)?;
        if action != "status" && (action != "tick" || schedule.due(now, interval)) {
            super::private_dir(&root)?;
            let lock = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(root.join("lock"))?;
            lock.try_lock()?;
            // A different launcher may have completed the same scheduled tick.
            schedule = Schedule::read(&file)?;
            writer = Some((file, lock));
        }
    }
    let release = if let Some(pins) = embedded {
        let selected = schedule.channel.get_or_insert_with(|| "stable".into());
        if action == "channel"
            && let Some(channel) = argument
            && selected != channel
        {
            *selected = channel.to_owned();
            schedule.last_check = None;
            schedule.next_check = (schedule.mode != Mode::Off).then_some(now);
            schedule.results.clear();
        }
        Some(pins.release(selected)?)
    } else {
        None
    };
    let mut pins = path
        .filter(|_| embedded.is_none())
        .map(sources)
        .transpose()?
        .unwrap_or_default();
    let mut ids = BTreeSet::new();
    let mut inventory = Vec::new();
    for &module in modules {
        if !ids.insert(module.id) {
            return Err("duplicate module in application inventory".into());
        }
        let store = match path {
            Some(path) => {
                let source = match (embedded, &release) {
                    (Some(pins), Some(release)) => pins.pin(module, release),
                    _ => pins.remove(module.id),
                };
                Store::for_pin(module, path, source)?.map(|mut store| {
                    store.validation = validation;
                    store
                })
            }
            None => None,
        };
        inventory.push((module, store));
    }
    if let Some(id) = target
        && !inventory
            .iter()
            .any(|(m, store)| m.id == id && store.is_some())
    {
        return Err("unknown module or missing publisher pin".into());
    }
    let configured = inventory.iter().any(|(_, store)| store.is_some());
    if let Some(mode) = requested {
        if mode != Mode::Off && !configured {
            return Err(
                "configure a trusted module source before enabling automatic updates".into(),
            );
        }
        schedule.set_mode(mode, now);
    }

    let job = match action {
        "tick" if writer.is_some() && schedule.due(now, interval) => {
            Some(if schedule.mode == Mode::Install {
                "update"
            } else {
                "check"
            })
        }
        "check" | "update" | "rollback" if configured => Some(action),
        _ => None,
    };
    let mut entries = Vec::new();
    let mut results = BTreeMap::new();
    for (module, store) in inventory {
        let mut selected = module.bundled.to_owned();
        let mut changed = false;
        let mut rollback = false;
        let mut available = None;
        let mut error = None;
        if let Some(store) = &store {
            let key = cache_key(module, store);
            let mut cache = schedule.results.remove(&key).unwrap_or_default();
            if let Some(job) = job
                && target.is_none_or(|id| id == module.id)
            {
                changed = apply(store, module, job, &mut cache);
            }
            error = cache.error;
            match selection(module, store, action == "status") {
                Ok(current) => {
                    rollback = current.is_some();
                    if let Some(version) = current {
                        selected = version.to_string();
                    }
                    if let Some(new) = &cache.available
                        && Version::parse(&selected).is_ok_and(|v| v < *new)
                    {
                        available = Some(new.to_string());
                    }
                }
                Err(_) => {
                    rollback = store.state().is_ok_and(|s| s.current.is_some());
                    error = Some(Issue::Corrupt);
                }
            }
            results.insert(key, cache);
        }
        entries.push(json!({
            "id":module.id,"contract":module.contract,"target":module.target,"bundled":module.bundled,
            "configured":store.is_some(),"selected":selected,"can_rollback":rollback,
            "available":available,"error":error.map(Issue::message),"changed":changed
        }));
    }
    if matches!(job, Some("check" | "update")) {
        schedule.last_check = Some(now);
        if schedule.mode != Mode::Off && target.is_none() {
            schedule.next_check = Some(now.saturating_add(interval));
        }
    }
    if let Some((file, _lock)) = writer {
        schedule.results = results;
        atomic(&file, &serde_json::to_vec(&schedule)?)?;
    }
    Ok(
        json!({"channel":release.as_ref().map(|r| &r.channel),"mode":schedule.mode, "last_check":schedule.last_check,
              "next_check":schedule.next_check, "modules":entries}),
    )
}

#[cfg(test)]
use std::fs;
#[cfg(test)]
mod tests;
