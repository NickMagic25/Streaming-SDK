//! Administrative APIs for a client's existing data-only plugin store.
use crate::common::*;
use serde::Deserialize;
use serde_json::{Value, json as object};
use std::path::PathBuf;
use streaming_plugins::{
    self as sdk, Manager, Operation, Paths, Problem, Slot,
    manifest::{self, Config, Issue, Manifest},
    packaged::{self, Provider, Selection, Sharing},
    repository::{self, Source},
    storage, store,
};

mod selection;
pub(crate) use selection::project;
#[cfg(test)]
mod tests;
mod transaction;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Client {
    id: String,
    version: String,
    private_data: Option<PathBuf>,
    bundled_plugins: Option<PathBuf>,
}

struct Library {
    peer: Option<Peer>,
    manager: Option<Manager>,
    preferences: Option<sdk::Preferences>,
    operation: Option<Operation>,
}

fn backend<T>(r: sdk::Result<T>) -> Result<T> {
    r.map_err(|e| match e.downcast_ref::<Problem>() {
        Some(p) => Error::failed(format!("{}: {}", p.code(), p.message())),
        None => Error::failed("client repository operation failed"),
    })
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let manager = if parse::<Value>(config)? == object!({}) {
        None
    } else {
        let Client {
            id,
            version,
            private_data,
            bundled_plugins,
        } = parse(config)?;
        Some(backend(Manager::new(
            &id,
            &version,
            Paths {
                private_data,
                bundled_plugins,
            },
        ))?)
    };
    Ok(Box::new(Library {
        peer,
        manager,
        preferences: None,
        operation: None,
    }))
}

fn issue(i: Option<Issue>) -> Result<Vec<u8>> {
    json(i.map(|i| object!({"code":i.code,"message":i.message})))
}

fn slot(input: &[u8]) -> Result<Slot> {
    Slot::from_contract(&parse::<String>(input)?)
        .ok_or_else(|| Error::invalid("unknown packaged contract"))
}

fn provider(p: Provider) -> Value {
    object!({"id":p.id(),"descriptor":p.descriptor,"settings":p.settings,"claims":p.claims(false),"disabled_claims":p.claims(true),"path":p.path()})
}
fn selection(s: Selection) -> Value {
    object!({"provider":provider(s.provider),"config":s.config,"next":s.next})
}

fn manifest_call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "valid_id" => json(manifest::valid_id(&parse::<String>(input)?)),
        "catalog" => json(backend(parse::<manifest::Catalog>(input)?.validate())?),
        "validate" => json(backend(parse::<Manifest>(input)?.validate())?),
        "preference" => {
            let m: Manifest = parse(input)?;
            backend(m.validate())?;
            json(m.conflicting_preference())
        }
        "platform" => {
            let (m, v): (Manifest, String) = parse(input)?;
            backend(m.validate())?;
            issue(m.platform_detail(&v))
        }
        "config" | "effective" => {
            let (m, c): (Manifest, Config) = parse(input)?;
            if method == "config" {
                return json(backend(m.validate_config(&c))?);
            }
            backend(m.validate())?;
            json(manifest::effective_config(&m, &c))
        }
        "relationships" => {
            let (candidate, enabled): (Manifest, Vec<Manifest>) = parse(input)?;
            backend(candidate.validate())?;
            for m in &enabled {
                backend(m.validate())?;
            }
            issue(manifest::relationship_detail(
                &candidate,
                &enabled.iter().collect::<Vec<_>>(),
            ))
        }
        _ => Err(Error::unsupported()),
    }
}

fn source_call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "public_key" => {
            let source: Source = parse(input)?;
            backend(source.validate())?;
            backend(source.public_key())?
                .raw_public_key()
                .map_err(|_| Error::failed("public key unavailable"))
        }
        "official" => json(backend(repository::official())?),
        "preview" => json(backend(repository::preview(&parse::<String>(input)?))?),
        "confirm" => {
            let (addr, pin): (String, String) = parse(input)?;
            json(backend(repository::trust(&addr, &pin))?)
        }
        "validate" => json(backend(parse::<Source>(input)?.validate())?),
        "receipt" => json(backend(parse::<Source>(input)?.validate_receipt())?),
        "admits" => {
            let (current, receipt): (Source, Source) = parse(input)?;
            backend(current.validate())?;
            backend(receipt.validate_receipt())?;
            json(current.admits_receipt(&receipt))
        }
        "trusts_key" => {
            let (source, key): (Source, String) = parse(input)?;
            backend(source.validate())?;
            json(source.trusts_key(&key))
        }
        "refresh" => json(backend(repository::refresh(&parse(input)?))?),
        _ => Err(Error::unsupported()),
    }
}

impl Library {
    fn manager(&self) -> Result<&Manager> {
        self.manager
            .as_ref()
            .ok_or_else(|| Error::invalid("open with client identity and trusted paths"))
    }
    fn admit(&mut self, verified: sdk::Verified, strength: Option<u8>) -> Result<Vec<u8>> {
        let mut op = verified.operation;
        if let Some(s) = strength {
            match &mut op {
                Operation::Luma(table) if s <= 100 => table.set_strength(s),
                _ => return Err(Error::invalid("expected luma strength in 0..=100")),
            }
        }
        let response = json(object!({"id":verified.id,"contract":op.contract()}))?;
        self.operation = Some(op);
        Ok(response)
    }
    fn prepare(&mut self, input: &[u8], export: bool) -> Result<Vec<u8>> {
        // A failed replacement must not leave a previous operation active.
        self.operation = None;
        let (address, id, strength): (String, String, Option<u8>) = parse(input)?;
        let state = backend(store::read(self.manager()?))?;
        let source = state
            .repositories
            .get(&address)
            .ok_or_else(|| Error::invalid("unknown repository"))?;
        let m = source
            .catalog
            .plugins
            .iter()
            .find(|m| m.id == id)
            .ok_or_else(|| Error::invalid("unknown package"))?;
        if state.issue_detail(m).is_some() {
            return Err(Error::failed("incompatible package"));
        }
        let (bytes, signature) = backend(repository::artifact(source, m))?;
        let verified = backend(sdk::verify_bytes(
            &bytes,
            &signature,
            &backend(source.public_key())?,
        ))?;
        if verified.id != m.id || verified.operation.contract() != m.contract {
            return Err(Error::failed("artifact does not match manifest"));
        }
        if export {
            if strength.is_some() {
                return Err(Error::invalid("raw artifacts have no strength override"));
            }
            return json(object!({"bytes":bytes,"signature":signature}));
        }
        self.admit(verified, strength)
    }
    fn preferences(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let manager = self
            .manager
            .as_ref()
            .ok_or_else(|| Error::invalid("open with client identity and trusted paths"))?;
        if method == "slot.begin" {
            self.preferences = Some(manager.preferences());
            return json(());
        }
        if method == "slot.end" {
            self.preferences = None;
            return json(());
        }
        let mut fresh;
        let prefs = match &mut self.preferences {
            Some(prefs) => prefs,
            None => {
                fresh = manager.preferences();
                &mut fresh
            }
        };
        match method {
            "slot.linked" => {
                let (descriptor, settings): (sdk::Descriptor<String>, Vec<manifest::Setting>) =
                    parse(input)?;
                json(backend(prefs.linked_owned(descriptor, settings))?)
            }
            "slot.select" => {
                let target = slot(input)?;
                if target.sharing() == Sharing::Shared || target.can_support() {
                    return Err(Error::invalid("use slot.arrange for provider chains"));
                }
                json(backend(prefs.select(target))?.map(selection))
            }
            "slot.arrange" => {
                let a = backend(prefs.arrange(slot(input)?))?;
                json(
                    object!({"plugins":a.plugins.into_iter().map(selection).collect::<Vec<_>>(),"chain":a.chain}),
                )
            }
            _ => Err(Error::unsupported()),
        }
    }
    fn administrative(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let m = self.manager()?;
        let p = m.paths();
        let id = m.id();
        let text = || parse::<String>(input);
        let pair = || parse::<(String, String)>(input);
        let reply = match method {
            "selection.resolve" => return selection::resolve(m, input),
            "store.change" => return transaction::change(m, self.peer.as_ref()),
            "module_command" => {
                let (action, module) = pair()?;
                return json(backend(packaged::module_command(m, &action, &module))?);
            }
            "paths" => {
                return json(
                    object!({"private_data":p.private_data,"bundled_plugins":p.bundled_plugins,"id":id,"version":m.version()}),
                );
            }
            "paths.pairing" => return json(backend(storage::pairing_root(p, id))?),
            "paths.bundled" => return json(backend(storage::bundled_plugins(p))?),
            "paths.existing" => return json(backend(storage::existing_plugin_root(p, id))?),
            "paths.ensure" => return json(backend(storage::ensure_plugin_root(p, id))?),
            "core" => return json(sdk::core(m).collect::<Vec<_>>()),
            "slot.beside" => return json(backend(slot(input)?.beside_backend(m))?.map(provider)),
            "store.read" => return json(backend(store::read(m))?),
            "store.verify" => {
                return json(backend(
                    backend(store::read(m))?.verify_installed(&text()?),
                )?);
            }
            "store.issue" => {
                let candidate: Manifest = parse(input)?;
                backend(candidate.validate())?;
                return issue(backend(store::read(m))?.issue_detail(&candidate));
            }
            "state" => m.state(),
            "preview" => m.preview_repository(&text()?),
            "trust" => {
                let (a, pin) = pair()?;
                m.trust_repository(&a, &pin)
            }
            "refresh" => m.refresh_repository(&text()?),
            "remove" => m.remove_repository(&text()?),
            "install" => {
                let (a, id) = pair()?;
                m.install(&a, &id)
            }
            "update" => m.update(&text()?),
            "uninstall" => m.uninstall(&text()?),
            "enable" => {
                let (id, on): (String, bool) = parse(input)?;
                m.set_enabled(&id, on)
            }
            "save" => {
                let (owner, revision, c): (String, String, Config) = parse(input)?;
                m.save_settings(&owner, &revision, &c)
            }
            "choose" => {
                let (claim, id) = pair()?;
                m.choose(&claim, &id)
            }
            _ => return Err(Error::unsupported()),
        };
        json(backend(reply)?)
    }
}

impl Endpoint for Library {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if let Some(name) = method.strip_prefix("manifest.") {
            return manifest_call(name, input);
        }
        if let Some(name) = method.strip_prefix("source.") {
            return source_call(name, input);
        }
        match method {
            "paths.valid_id" => json(storage::valid_id(&parse::<String>(input)?)),
            "paths.system_launcher" => json(storage::system_launcher(&parse::<PathBuf>(input)?)),
            "slot.begin" | "slot.end" | "slot.linked" | "slot.select" | "slot.arrange" => {
                self.preferences(method, input)
            }
            "slot.key_claim" => json(packaged::key_claim(&parse::<String>(input)?)),
            "slot.layout" => {
                let s = slot(input)?;
                let mode = match s.sharing() {
                    Sharing::Single => "single",
                    Sharing::Shared => "shared",
                    Sharing::Exclusive => "exclusive",
                };
                json(
                    object!({"layout":s.layout(),"sharing":mode,"extra":s.is_extra(),"supports":s.can_support()}),
                )
            }
            "selection.accept" => selection::accept(input),
            "face.supported" => json(sdk::stream_supports_face_maps()),
            "face.apply" => {
                let (map, buttons): ([u8; 4], u32) = parse(input)?;
                json(
                    sdk::FaceMap::parse(&map)
                        .ok_or_else(|| Error::invalid("invalid face map"))?
                        .apply(buttons),
                )
            }
            "artifact" | "artifact.bytes" => self.prepare(input, method == "artifact.bytes"),
            "verify.bytes" => {
                // A signature result does not grant installation or enablement.
                let (address, bytes, signature): (String, Vec<u8>, Vec<u8>) = parse(input)?;
                let state = backend(store::read(self.manager()?))?;
                let source = state
                    .repositories
                    .get(&address)
                    .ok_or_else(|| Error::invalid("unknown repository"))?;
                let verified = backend(sdk::verify_bytes(
                    &bytes,
                    &signature,
                    &backend(source.public_key())?,
                ))?;
                json(object!({"id":verified.id,"contract":verified.operation.contract()}))
            }
            "verify" => {
                self.operation = None;
                let (dir, key, strength): (PathBuf, PathBuf, Option<u8>) = parse(input)?;
                if !dir.is_absolute() || !key.is_absolute() {
                    return Err(Error::invalid(
                        "absolute package and trusted key paths required",
                    ));
                }
                self.admit(backend(sdk::verify(&dir, &key))?, strength)
            }
            "map" | "luma8" | "luma10" | "table" => match (&self.operation, method) {
                (Some(Operation::Face(map)), "map") => json(map.apply(parse(input)?)),
                (Some(Operation::Luma(lut)), "table") => json(&lut.video_table(parse(input)?)[..]),
                (Some(Operation::Luma(lut)), "luma8" | "luma10") => {
                    if method == "luma10" && !input.len().is_multiple_of(2) {
                        return Err(Error::invalid("incomplete ten bit sample"));
                    }
                    let mut data = input.to_vec();
                    lut.map_luma(&mut data, method == "luma10");
                    Ok(data)
                }
                _ => Err(Error::invalid("no matching verified operation")),
            },
            "release" => {
                self.operation = None;
                json(())
            }
            _ => self.administrative(method, input),
        }
    }
}
