//! Descriptor-only registrations for the ABI. A dynamic descriptor is never
//! a library binding, a signed package, or a source of executable callbacks.
use super::*;

fn owned(mut descriptor: Descriptor<String>, fields: Vec<Setting>) -> Result<Provider> {
    if !valid_core_id(&descriptor.id)
        || !manifest::text(&descriptor.name, 128, false)
        || !manifest::text(&descriptor.contract, 128, false)
        || descriptor
            .version
            .as_ref()
            .is_some_and(|v| v.len() > 128 || semver::Version::parse(v).is_err())
        || !settings::supported(&fields)
    {
        return Err("invalid application descriptor".into());
    }
    descriptor.packaged = false;
    descriptor.fields = None;
    Ok(Provider {
        descriptor,
        settings: fields,
        library: None,
        links: Default::default(),
        provides: Default::default(),
        yield_to: Default::default(),
        modes: Default::default(),
        resolved: Default::default(),
        _old_conflict: (),
        _privileges: (),
        supports: Supports::new(),
        claims: None,
        incumbent: false,
        slot: None,
        protocol: None,
        path: PathBuf::new(),
        entry: None,
    })
}

impl Manager {
    /// Register runtime metadata in addition to any compiled-in defaults.
    /// This never touches package installation or native entry points.
    pub fn with_owned_builtins(
        mut self,
        providers: impl IntoIterator<Item = (Descriptor<String>, Vec<Setting>)>,
    ) -> Result<Self> {
        let mut ids: BTreeSet<String> = self
            .builtins
            .iter()
            .map(|d| d.id.to_owned())
            .chain(self.linked_defaults.iter().map(|p| p.descriptor.id.clone()))
            .collect();
        for (descriptor, fields) in providers {
            let p = owned(descriptor, fields)?;
            if !ids.insert(p.descriptor.id.clone()) {
                return Err("duplicate application descriptor".into());
            }
            std::sync::Arc::make_mut(&mut self.linked_defaults).push(p);
        }
        Ok(self)
    }
}
impl Preferences {
    /// Resolve a descriptor with run-time strings using this snapshot.
    pub fn linked_owned(
        &mut self,
        descriptor: Descriptor<String>,
        fields: Vec<Setting>,
    ) -> Result<Config> {
        self.config(&owned(descriptor, fields)?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn descriptor(id: &str) -> Descriptor<String> {
        Descriptor {
            id: id.into(),
            name: "Example".into(),
            contract: "video-filter/1".into(),
            version: Some("1.2.3".into()),
            packaged: true,
            fields: None,
        }
    }
    #[test]
    fn runtime_metadata_is_separate_from_executable_bindings() {
        let manager = Manager::new("org.example.test", "1.0.0", Default::default()).unwrap();
        let builtin = || (descriptor("core.sample"), Vec::new());
        assert!(
            manager
                .clone()
                .with_owned_builtins([builtin(), builtin()])
                .is_err()
        );
        assert!(
            manager
                .clone()
                .with_owned_builtins([(descriptor("other.sample"), vec![])])
                .is_err()
        );
        let active = manager.clone().with_owned_builtins([builtin()]).unwrap();
        assert!(metadata(&manager).next().is_none());
        let p = metadata(&active).next().unwrap();
        assert!(p.entry.is_none() && !p.descriptor.packaged && p.slot.is_none());
        assert!(Slot::VideoFilter.owner(&active).is_none());
        assert_eq!(defaults(&active, Slot::VideoFilter).count(), 1);
    }
}
