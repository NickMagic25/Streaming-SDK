//! A release is a signed catalog plus content-addressed operations. ZIP paths
//! never become filesystem paths. Only the selected operation is installed.
use super::*;
use crate::plugins::dependencies;
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::Path,
};

const ZIP_LIMIT: usize = 4 * 1024 * 1024;
#[derive(Deserialize)]
struct ReleaseInfo {
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    tag_name: String,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
}
pub struct Import {
    pub source: Source,
    pub label: String,
    pub pin: String,
    pub(in crate::plugins) previews: bool,
    proof: Option<String>,
    payload: Payload,
}
enum Payload {
    Zip(Vec<u8>),
    Assets(Vec<Asset>),
}

fn entry(zip: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str, limit: usize) -> Result<Vec<u8>> {
    let bad = Problem::InvalidPackage;
    if zip.len() > 1024 {
        return Err(Problem::Limit.into());
    }
    let mut found = None;
    for path in zip.file_names() {
        if path == name || path.strip_suffix(name).is_some_and(|s| s.ends_with('/')) {
            if found.is_some() {
                return Err(bad.into());
            }
            found = Some(path.to_owned());
        }
    }
    let file = zip.by_name(&found.ok_or(bad)?).map_err(|_| bad)?;
    if file.enclosed_name().is_none() || !file.is_file() || file.size() > limit as u64 {
        return Err(bad.into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| bad)?;
    if bytes.len() > limit {
        return Err(Problem::Limit.into());
    }
    Ok(bytes)
}

// Preserve only catalog-referenced files (or numeric GitHub asset IDs). The
// ordinary library installer checks every digest and signature again on use.
#[derive(Serialize, Deserialize)]
pub enum Cache {
    Files(BTreeMap<String, String>),
    Github(BTreeMap<String, u64>),
}

impl Cache {
    pub fn artifact(&self, address: &str, hash: &str) -> Result<(Vec<u8>, Vec<u8>)> {
        let read = |ext: &str, limit: usize| -> Result<Vec<u8>> {
            let name = format!("{hash}.{ext}");
            match self {
                Self::Files(files) => hex::decode(files.get(&name).ok_or(Problem::InvalidPackage)?)
                    .map_err(|_| Problem::InvalidPackage.into()),
                Self::Github(assets) => {
                    let root = address
                        .strip_prefix("release:https://github.com/")
                        .filter(|_| imported(address))
                        .ok_or(Problem::BadAddress)?;
                    let id = assets.get(&name).ok_or(Problem::NotAvailable)?;
                    transport::github(
                        &format!("https://api.github.com/repos/{root}/releases/assets/{id}"),
                        limit,
                        true,
                    )
                }
            }
        };
        Ok((read("m7", MODULE_LIMIT)?, read("sig", 64)?))
    }
}
impl Payload {
    fn cache(&self, catalog: &Catalog) -> Result<Cache> {
        let names = catalog.plugins.iter().flat_map(|m| {
            [
                (format!("{}.m7", m.sha256), MODULE_LIMIT),
                (format!("{}.sig", m.sha256), 64),
            ]
        });
        match self {
            Self::Zip(data) => {
                let mut zip = zip::ZipArchive::new(Cursor::new(data.as_slice()))
                    .map_err(|_| Problem::InvalidPackage)?;
                let mut files = BTreeMap::new();
                for (name, limit) in names {
                    let bytes = entry(&mut zip, &name, limit)?;
                    files.insert(name, hex::encode(bytes));
                }
                Ok(Cache::Files(files))
            }
            Self::Assets(assets) => {
                let mut files = BTreeMap::new();
                for (name, _) in names {
                    let id = assets
                        .iter()
                        .find(|a| a.name == name)
                        .ok_or(Problem::NotAvailable)?
                        .id;
                    files.insert(name, id);
                }
                Ok(Cache::Github(files))
            }
        }
    }
}
fn select(releases: Vec<ReleaseInfo>, pre: bool) -> Option<ReleaseInfo> {
    releases
        .into_iter()
        .filter(|r| !r.draft && r.prerelease == pre && r.published_at.is_some())
        .max_by(|a, b| a.published_at.cmp(&b.published_at))
}

fn github(
    url: &str,
    pre: bool,
    fetch: impl Fn(&str, usize, bool) -> Result<Vec<u8>>,
) -> Result<Import> {
    let url = url.trim_end_matches('/');
    let root = url.strip_suffix("/releases").unwrap_or(url);
    let root = dependencies::canonical(root.strip_suffix(".git").unwrap_or(root))
        .filter(|s| dependencies::repository(s) == s)
        .ok_or(Problem::BadAddress)?;
    let slug = root
        .strip_prefix("https://github.com/")
        .ok_or(Problem::BadAddress)?;
    let base = format!("https://api.github.com/repos/{slug}/releases");
    let data = fetch(&format!("{base}?per_page=100"), 8 * 1024 * 1024, false)?;
    let r = select(
        serde_json::from_slice(&data).map_err(|_| Problem::BadCatalog)?,
        pre,
    )
    .ok_or(Problem::MissingRelease)?;
    let label = format!(
        "{} · {}",
        r.tag_name,
        if pre { "Prerelease" } else { "Stable" }
    );
    if !crate::plugins::manifest::text(&label, 256, false) {
        return Err(Problem::BadCatalog.into());
    }
    let zips: Vec<_> = r
        .assets
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
        .collect();
    if let Some(index) = r.assets.iter().find(|a| a.name == "index.json") {
        let data = fetch(&format!("{base}/assets/{}", index.id), INDEX_LIMIT, true)?;
        Import::open(Payload::Assets(r.assets), &data, Some(root), label, pre)
    } else {
        let named: Vec<_> = zips
            .iter()
            .filter(|a| a.name.to_ascii_lowercase().contains("tsuki"))
            .collect();
        let zip = match (named.as_slice(), zips.as_slice()) {
            ([a], _) => **a,
            (_, [a]) => *a,
            _ => return Err(Problem::MissingZip.into()),
        };
        let data = fetch(&format!("{base}/assets/{}", zip.id), ZIP_LIMIT, true)?;
        Import::zip(data, Some(root), label, pre)
    }
}

pub fn load(input: &str, channel: &str) -> Result<Import> {
    match channel {
        "zip" | "zip-prerelease" => {
            let path = Path::new(input);
            if !path.is_absolute()
                || !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
                || !path.symlink_metadata()?.is_file()
            {
                return Err(Problem::InvalidPackage.into());
            }
            let mut data = Vec::new();
            std::fs::File::open(path)?
                .take(ZIP_LIMIT as u64 + 1)
                .read_to_end(&mut data)?;
            if data.len() > ZIP_LIMIT {
                return Err(Problem::Limit.into());
            }
            Import::zip(data, None, "Local ZIP".into(), channel == "zip-prerelease")
        }
        "stable" | "prerelease" => github(input, channel == "prerelease", transport::github),
        _ => Err(Problem::InvalidRequest.into()),
    }
}

impl Import {
    fn zip(data: Vec<u8>, repo: Option<String>, label: String, previews: bool) -> Result<Self> {
        let index = {
            let mut zip = zip::ZipArchive::new(Cursor::new(data.as_slice()))
                .map_err(|_| Problem::InvalidPackage)?;
            entry(&mut zip, "index.json", INDEX_LIMIT)?
        };
        Self::open(Payload::Zip(data), &index, repo, label, previews)
    }

    fn open(
        payload: Payload,
        index: &[u8],
        repo: Option<String>,
        label: String,
        previews: bool,
    ) -> Result<Self> {
        let (mut source, proof) = source(String::new(), index)?;
        if source.catalog.plugins.is_empty() {
            return Err(Problem::BadCatalog.into());
        }
        source.address = repo.map_or_else(
            || format!("zip:{}", source.fingerprint),
            |url| format!("release:{url}"),
        );
        // A review of the stable entries cannot authorize pre-releases in
        // the same signed archive, even if its bytes and label are unchanged.
        let pin = hex::encode(sha256(&serde_json::to_vec(&(
            &source.address,
            &label,
            previews,
            index,
        ))?));
        Ok(Self {
            source,
            label,
            pin,
            previews,
            proof,
            payload,
        })
    }
    pub(in crate::plugins) fn candidates(&self) -> impl Iterator<Item = &Manifest> {
        let catalog = &self.source.catalog;
        catalog
            .plugins
            .iter()
            .filter(move |m| catalog.candidate(&m.id, self.previews) == Some(*m))
    }

    pub fn install(
        self,
        state: &mut crate::plugins::store::State,
        pin: &str,
        id: &str,
    ) -> Result<()> {
        if self.pin != pin {
            return Err(Problem::ReleaseChanged.into());
        }
        if self.source.catalog.candidate(id, self.previews).is_none() {
            return Err(Problem::NotAvailable.into());
        }
        let address = self.source.address.clone();
        let source = match state.repositories.get(&address) {
            Some(old) => validate_refresh(old, self.source, self.proof)?,
            None => self.source,
        };
        let update = state.installed.contains_key(id);
        let cache = self.payload.cache(&source.catalog)?;
        state.repositories.insert(address.clone(), source);
        state.release_files.insert(address.clone(), cache);
        // Save the explicit review choice for this plugin only, in the same
        // transaction as verification and installation. Ignore any older choice.
        state.set_channel(&address, id, self.previews)?;
        state.install(&address, id, update)
    }
}
pub fn imported(address: &str) -> bool {
    address.strip_prefix("release:").is_some_and(|s| {
        dependencies::canonical(s).as_deref() == Some(s) && dependencies::repository(s) == s
    }) || address
        .strip_prefix("zip:")
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Put the preview first and use different operation bytes. Looking up an
    // artifact by the first occurrence of the ID must fail this test.
    fn signed_zip(versions: &[&str]) -> Result<Vec<u8>> {
        use openssl::sign::Signer;
        use std::io::Write;
        let key = PKey::generate_ed25519()?;
        let sign = |data: &[u8]| Signer::new_without_digest(&key)?.sign_oneshot_to_vec(data);
        let mut catalog = official()?.catalog;
        let template = catalog.plugins.remove(0);
        let (payload, _) = embedded_artifact(&template.sha256).unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        catalog.plugins.clear();
        for (i, version) in versions.iter().enumerate() {
            let mut bytes = payload.to_vec();
            let last = bytes.len() - 2;
            bytes[last] ^= i as u8;
            let hash = hex::encode(sha256(&bytes));
            zip.start_file(format!("artifacts/{hash}.m7"), options)?;
            zip.write_all(&bytes)?;
            zip.start_file(format!("artifacts/{hash}.sig"), options)?;
            zip.write_all(&sign(&bytes)?)?;
            let mut entry = template.clone();
            entry.version = (*version).into();
            entry.sha256 = hash;
            catalog.plugins.push(entry);
        }
        let text = serde_json::to_string(&catalog)?;
        zip.start_file("index.json", options)?;
        zip.write_all(&serde_json::to_vec(&serde_json::json!({
            "key": hex::encode(key.raw_public_key()?),
            "signature": hex::encode(sign(text.as_bytes())?),
            "catalog": text
        }))?)?;
        Ok(zip.finish()?.into_inner())
    }

    #[test]
    fn zip_review_pins_the_channel_and_updates_by_selected_digest() -> Result<()> {
        use std::fs;
        let data = tempfile::tempdir()?;
        let file = data.path().join("signed.zip");
        let input = file.to_str().unwrap();
        let manager = crate::Manager::new(
            "test.channel",
            "1.0.0",
            crate::Paths {
                private_data: Some(data.path().into()),
                bundled_plugins: Some(data.path().into()),
            },
        )?;
        let review = |channel| -> Result<serde_json::Value> {
            let reply = manager.request(&["preview", input, channel])?;
            Ok(serde_json::from_slice::<serde_json::Value>(&reply)?["preview"].take())
        };
        fs::write(&file, signed_zip(&["2.0.0-rc.1"])?)?;
        assert_eq!(
            review("zip").unwrap_err().downcast_ref::<Problem>(),
            Some(&Problem::MissingRelease)
        );
        assert_eq!(
            review("zip-prerelease")?["items"][0]["channel"],
            "pre-release"
        );

        fs::write(&file, signed_zip(&["2.0.0-rc.1", "1.0.0"])?)?;
        let stable = review("zip")?;
        let opt_in = review("zip-prerelease")?;
        for (response, version) in [(&stable, "1.0.0"), (&opt_in, "2.0.0-rc.1")] {
            assert_eq!(response["pluginCount"], 1);
            assert_eq!(response["items"].as_array().unwrap().len(), 1);
            assert_eq!(response["items"][0]["version"], version);
        }
        let id = stable["items"][0]["id"].as_str().unwrap();
        let pin = stable["pin"].as_str().unwrap();
        let address = stable["address"].as_str().unwrap();
        let install = |channel, pin| manager.request(&["install-release", input, channel, pin, id]);
        assert_eq!(
            install("zip-prerelease", pin)
                .unwrap_err()
                .downcast_ref::<Problem>(),
            Some(&Problem::ReleaseChanged)
        );
        assert!(manager.state()?["installed"].as_array().unwrap().is_empty());
        install("zip", pin)?;
        assert_eq!(manager.state()?["installed"][0]["version"], "1.0.0");
        install("zip-prerelease", opt_in["pin"].as_str().unwrap())?;
        let state = manager.state()?;
        assert_eq!(state["installed"][0]["version"], "2.0.0-rc.1");
        assert_eq!(state["installed"][0]["channel"], "pre-release");
        assert_eq!(state["installed"][0]["packageStatus"], "verified");
        // The previous opt-in must not override a new stable review.
        manager.uninstall(id)?;
        install("zip", pin)?;
        assert_eq!(manager.state()?["installed"][0]["channel"], "stable");
        fs::remove_file(&file)?;
        manager.request(&["channel", id, address, "pre-release"])?;
        assert_eq!(manager.update(id)?["installed"][0]["version"], "2.0.0-rc.1");
        Ok(())
    }

    #[test]
    fn github_zip_respects_signed_versions_and_stable_promotions() -> Result<()> {
        for (stable, expected) in [("1.0.0", "2.0.0-rc.1"), ("2.0.0", "2.0.0")] {
            let archive = signed_zip(&["2.0.0-rc.1", stable])?;
            for (previews, version) in [(false, stable), (true, expected)] {
                let import = github(
                    "https://github.com/example/demo",
                    previews,
                    |_, _, binary| {
                        if binary {
                            return Ok(archive.clone());
                        }
                        Ok(serde_json::to_vec(&serde_json::json!([{
                            "draft":false,"prerelease":previews,"published_at":"2026-02-01",
                            "tag_name":"v2","assets":[{"name":"tsuki.zip","id":5}]
                        }]))?)
                    },
                )?;
                assert_eq!(
                    import
                        .candidates()
                        .map(|m| m.version.as_str())
                        .collect::<Vec<_>>(),
                    [version]
                );
                let id = import.candidates().next().unwrap().id.clone();
                let pin = import.pin.clone();
                let mut state = crate::plugins::store::State::default();
                import.install(&mut state, &pin, &id)?;
                assert_eq!(state.installed[&id].manifest.version, version);
                state.verify_installed(&id)?;
            }
        }
        Ok(())
    }

    #[test]
    fn github_review_uses_only_the_selected_release_and_tsuki_zip() {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("index.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(OFFICIAL_INDEX).unwrap();
        let archive = zip.finish().unwrap().into_inner();
        let list = serde_json::json!([
            {"published_at":"2026-02-01","draft":false,"prerelease":false,"tag_name":"stable","assets":[{"id":2,"name":"desktop.zip"}]},
            {"published_at":"2026-02-02","draft":false,"prerelease":true,"tag_name":"beta","assets":[{"id":3,"name":"host.zip"},{"id":4,"name":"tsuki.zip"}]}
        ]);
        let open = |pre| {
            github(
                "https://github.com/Studio/Demo/releases/",
                pre,
                |url, _, binary| {
                    if binary {
                        assert_eq!(
                            url,
                            format!(
                                "https://api.github.com/repos/studio/demo/releases/assets/{}",
                                if pre { 4 } else { 2 }
                            )
                        );
                        Ok(archive.clone())
                    } else {
                        assert_eq!(
                            url,
                            "https://api.github.com/repos/studio/demo/releases?per_page=100"
                        );
                        Ok(serde_json::to_vec(&list)?)
                    }
                },
            )
            .unwrap()
        };
        let stable = open(false);
        let beta = open(true);
        assert_eq!(stable.source.address, beta.source.address);
        assert_ne!(stable.pin, beta.pin);
        assert!(
            github("https://example.com/studio/demo", false, |_, _, _| panic!(
                "unexpected fetch"
            ))
            .is_err()
        );
    }

    #[test]
    fn github_review_fetches_only_the_catalog_and_keeps_only_its_assets() {
        let catalog = official().unwrap().catalog;
        let mut assets = vec![
            serde_json::json!({"name":"index.json","id":42}),
            serde_json::json!({"name":"other.zip","id":43}),
        ];
        for plugin in &catalog.plugins {
            for ext in ["sig", "m7"] {
                assets.push(serde_json::json!({"id":100 + assets.len(),
                    "name":format!("{}.{ext}", plugin.sha256)}));
            }
        }
        let releases = serde_json::json!([{
            "draft":false, "prerelease":false, "published_at":"2026-02-01",
            "tag_name":"1.0", "assets":assets
        }]);
        let import = github(
            "https://github.com/Example/Filter",
            false,
            |url, limit, binary| {
                if binary {
                    assert_eq!(
                        url,
                        "https://api.github.com/repos/example/filter/releases/assets/42"
                    );
                    assert_eq!(limit, INDEX_LIMIT);
                    Ok(OFFICIAL_INDEX.to_vec())
                } else {
                    assert_eq!(
                        url,
                        "https://api.github.com/repos/example/filter/releases?per_page=100"
                    );
                    Ok(serde_json::to_vec(&releases)?)
                }
            },
        )
        .unwrap();
        import.source.validate().unwrap();
        assert_eq!(
            import.source.address,
            "release:https://github.com/example/filter"
        );
        let Cache::Github(cached) = import.payload.cache(&catalog).unwrap() else {
            panic!("expected GitHub asset ids");
        };
        assert_eq!(cached.len(), catalog.plugins.len() * 2);
        assert!(!cached.contains_key("other.zip"));
        assert!(!cached.contains_key("index.json"));
    }

    #[test]
    fn ambiguous_index_and_oversized_entries_are_rejected() {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in ["index.json", "other/index.json", "data"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"123").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
        assert!(entry(&mut zip, "index.json", INDEX_LIMIT).is_err());
        assert!(entry(&mut zip, "data", 2).is_err());
    }

    #[test]
    fn channel_is_exact_and_drafts_are_never_seen() {
        let release = |date: &str, draft, prerelease| ReleaseInfo {
            draft,
            prerelease,
            published_at: Some(date.into()),
            tag_name: date.into(),
            assets: vec![],
        };
        let list = || {
            vec![
                release("04", true, true),
                release("01", false, false),
                release("03", false, true),
                release("02", false, false),
            ]
        };
        assert_eq!(select(list(), false).unwrap().tag_name, "02");
        assert_eq!(select(list(), true).unwrap().tag_name, "03");
        assert!(select(vec![release("01", false, false)], true).is_none());
    }
}
