//! Only a trusted application build can grant a channel authority over modules.
//! An operator-specified single-feed configuration always takes precedence.
use super::{Module, Result, Signed, Source, Store};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

static PINS: OnceLock<(Pins, PathBuf)> = OnceLock::new();
pub(crate) const NAMES: [&str; 2] = ["stable", "pre-release"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pins {
    repository: String,
    keys: BTreeMap<String, String>,
    modules: Vec<Coordinate>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Coordinate {
    id: String,
    contract: String,
    targets: Vec<String>,
}

/// Install immutable package pins once, before opening providers. The path
/// locates the private state directory. No keys are loaded from that path.
/// Registration owns the parsed pins, so callers may release the document on return.
pub fn register_channels(document: &str, path: PathBuf) -> Result<()> {
    let pins: Pins = serde_json::from_str(document)?;
    let uri = format!("https://github.com/{}", pins.repository);
    if !path.is_absolute()
        || super::github::canonical(&uri).is_none()
        || super::github::repository(&uri) != uri
        || pins.keys.len() != NAMES.len()
        || NAMES.iter().any(|name| {
            !pins
                .keys
                .get(*name)
                .is_some_and(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        })
        || pins
            .keys
            .values()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != NAMES.len()
    {
        return Err("invalid embedded release channels".into());
    }
    PINS.set((pins, path))
        .map_err(|_| "channels already registered".into())
}

pub(crate) fn registered() -> Option<(&'static Pins, &'static Path)> {
    let (pins, path) = PINS.get()?;
    env::var_os("STREAMING_MODULES")
        .is_none()
        .then_some((pins, path.as_path()))
}

impl Pins {
    pub(crate) fn release(&self, name: &str) -> Result<Arc<Release>> {
        let key = self.keys.get(name).ok_or("unknown release channel")?;
        Ok(Arc::new(Release {
            repository: self.repository.clone(),
            channel: name.to_owned(),
            key: key.clone(),
            cache: OnceLock::new(),
        }))
    }

    pub(crate) fn pin(&self, module: &Module, release: &Arc<Release>) -> Option<Source> {
        self.modules.iter().find(|c| {
            c.id == module.id
                && c.contract == module.contract
                && c.targets.iter().any(|t| t == module.target)
        })?;
        Some(Source {
            native: module.target != "any",
            key: release.key.clone(),
            repository: format!(
                "https://github.com/{}/releases/download/modules-{}",
                self.repository, release.channel
            ),
            release: Some(Arc::clone(release)),
        })
    }
}

pub(crate) struct Release {
    repository: String,
    pub(crate) channel: String,
    key: String,
    cache: OnceLock<Option<Catalog>>,
}

#[derive(Deserialize)]
struct Catalog {
    channel: String,
    repository: String,
    modules: BTreeMap<String, Signed>,
}

impl Release {
    fn catalog(&self, store: &Store) -> Result<Catalog> {
        let envelope: Signed = serde_json::from_slice(&store.fetch("latest.json", 256 * 1024)?)?;
        store.authenticate(&envelope)?;
        let catalog: Catalog = serde_json::from_str(&envelope.manifest)?;
        if catalog.channel != self.channel || catalog.repository != self.repository {
            return Err("unexpected signed release channel".into());
        }
        Ok(catalog)
    }

    // Cache only for one batch. The individual signatures are also verified
    // by the normal loader on every use, independently of the catalog.
    pub(crate) fn offer(&self, store: &Store, module: &Module) -> Result<Option<Signed>> {
        let catalog = self
            .cache
            .get_or_init(|| self.catalog(store).ok())
            .as_ref()
            .ok_or("could not verify the release channel")?;
        Ok(catalog
            .modules
            .get(&format!("{}--{}", module.id, module.target))
            .cloned())
    }
}
