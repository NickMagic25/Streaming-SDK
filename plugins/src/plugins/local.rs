//! Unsigned admission. The binding identifies a filter, never a path or a
//! host privilege. Store the original bytes separately from signed receipts.
use crate::{
    Result,
    plugins::{
        manifest::{Manifest, Setting},
        packaged,
        protocol::Problem,
        settings,
        store::Installed,
    },
};
use openssl::sha::sha256;
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

pub(crate) const SOURCE: &str = "local:sandbox";
pub(crate) const CONTRACT: &str = "sandbox/video-filter/1";
const MAX_BINDING: usize = 64 * 1024;
pub const MAX_IMAGE: usize = 3 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    id: String,
    name: String,
    contract: String,
    version: String,
    #[serde(default)]
    settings: Vec<Setting>,
}

/// Immutable image admitted from the local store. Only the player sends
/// these bytes to a worker. A catalog cannot create or replace this object.
pub struct Image {
    id: String,
    bytes: Vec<u8>,
    sdk_owner: Option<String>,
}

impl Image {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn sdk_owner(&self) -> Option<&str> {
        self.sdk_owner.as_deref()
    }
}

fn parse(binding: &[u8], image: &[u8]) -> Result<(Manifest, String, bool)> {
    let b: Binding = serde_json::from_slice(binding).map_err(|_| Problem::InvalidPackage)?;
    let machine = match std::env::consts::ARCH {
        "x86_64" => 62u16,
        "aarch64" => 183,
        _ => return Err(Problem::Incompatible.into()),
    };
    let sdk = b.contract == "video-filter-worker/1";
    if !packaged::valid_core_id(&b.id)
        || !b.id.starts_with("core.video-filter.")
        || (!sdk && b.contract != "video-filter/1")
        || !settings::supported(&b.settings)
        || image.len() < 64
        || !image.starts_with(b"\x7fELF\x02\x01\x01")
        || !(image[16..18] == 3u16.to_le_bytes() || (sdk && image[16..18] == 2u16.to_le_bytes()))
        || image[18..20] != machine.to_le_bytes()
    {
        return Err(Problem::InvalidPackage.into());
    }
    let description = if sdk {
        "Local SDK filter. Receives decoded pictures and frame timing in its own User sandbox."
    } else {
        "Local native filter. Receives decoded pictures and frame timing."
    };
    let manifest: Manifest = serde_json::from_value(json!({
        "id": format!("local.{}", &b.id[5..]), "name": b.name, "version": b.version,
        "description": description,
        "publisher": "Unsigned local plugin", "category": "Video", "contract": CONTRACT,
        "platforms": ["linux"], "settings": b.settings, "sha256": hex::encode(sha256(image))
    }))?;
    manifest.validate().map_err(|_| Problem::InvalidPackage)?;
    Ok((manifest, b.id, sdk))
}

pub(crate) fn import(binding: &Path, library: &Path) -> Result<Installed> {
    let read = |path: &Path, limit| {
        crate::plugins::bounded_file(path, limit).map_err(|_| Problem::InvalidPackage)
    };
    let declaration = read(binding, MAX_BINDING)?;
    let image = read(library, MAX_IMAGE)?;
    let (manifest, _, sdk) = parse(&declaration, &image)?;
    if sdk != (library.extension().is_some_and(|ext| ext == "worker")) {
        return Err(Problem::InvalidPackage.into());
    }
    Ok(Installed {
        manifest,
        repo: SOURCE.to_owned(),
        bytes: hex::encode(image),
        local_binding: Some(String::from_utf8(declaration)?),
        enabled: false,
        key: String::new(),
        signature: String::new(),
        receipt: String::new(),
        config: Default::default(),
    })
}

pub(crate) fn checked(item: &Installed) -> Result<Image> {
    let binding = item
        .local_binding
        .as_deref()
        .ok_or(Problem::DamagedPackage)?;
    if item.repo != SOURCE
        || !item.key.is_empty()
        || !item.signature.is_empty()
        || !item.receipt.is_empty()
        || item.bytes.len() > MAX_IMAGE * 2
        || binding.len() > MAX_BINDING
    {
        return Err(Problem::DamagedPackage.into());
    }
    let bytes = hex::decode(&item.bytes).map_err(|_| Problem::DamagedPackage)?;
    let (manifest, id, sdk) =
        parse(binding.as_bytes(), &bytes).map_err(|_| Problem::DamagedPackage)?;
    if item.manifest != manifest {
        return Err(Problem::DamagedPackage.into());
    }
    Ok(Image {
        id,
        bytes,
        sdk_owner: sdk.then_some(manifest.id),
    })
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use super::*;

    #[test]
    fn local_images_start_disabled_and_are_rechecked_before_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let binding = dir.path().join("levels.json");
        let library = dir.path().join("levels.so");
        let executable = dir.path().join("levels.worker");
        // A header suffices for admission. No executable code is needed here.
        let mut image = [0_u8; 64];
        image[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        image[16] = 3;
        image[18] = if cfg!(target_arch = "x86_64") {
            62
        } else {
            183
        };
        for path in [&library, &executable] {
            std::fs::write(path, image)?;
        }
        for (contract, file, other, owner) in [
            ("video-filter/1", &library, &executable, None),
            (
                "video-filter-worker/1",
                &executable,
                &library,
                Some("local.video-filter.levels"),
            ),
        ] {
            let descriptor = json!({
                "id": "core.video-filter.levels", "name": "Levels",
                "version": "1.0.0", "contract": contract,
                "settings": [{ "key":"invert", "label":"Invert", "kind":"boolean", "default":false }]
            });
            std::fs::write(&binding, serde_json::to_vec(&descriptor)?)?;
            assert!(import(&binding, other).is_err());
            let mut item = import(&binding, file)?;
            assert!(!item.enabled);
            assert!(item.manifest.platform_detail("1.0.0").is_none());
            let admitted = checked(&item)?;
            assert_eq!(admitted.id(), "core.video-filter.levels");
            assert_eq!(admitted.bytes(), image);
            assert_eq!(admitted.sdk_owner(), owner);
            item.receipt = "repository".into();
            assert!(checked(&item).is_err());
            item.receipt.clear();
            item.bytes.push_str("00");
            assert!(checked(&item).is_err());
        }
        Ok(())
    }
}
