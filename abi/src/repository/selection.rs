//! Resolve client requests from a single verified snapshot.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    directory: PathBuf,
    publisher_key: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Filter {
    Grayscale,
    Signed(Signed),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    managed: bool,
    pad: Option<Signed>,
    filter: Option<Filter>,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    allow_pad: bool,
}

pub(crate) fn project(s: sdk::Selected, active: Vec<sdk::ActivePlugin>) -> Result<Vec<u8>> {
    let filter = match s.filter {
        None => None,
        #[cfg(target_os = "linux")]
        Some(sdk::Filter::Native(..)) => {
            // A data-only ABI response cannot execute or export an isolated image.
            return Err(Error::failed("local filters require the player sandbox"));
        }
        Some(sdk::Filter::Grayscale) => Some(object!({"kind":"grayscale"})),
        Some(sdk::Filter::Signed(id, table)) => Some(object!({"kind":"signed","id":id,
            "eight": &table.video_table(false)[..256],"ten": &table.video_table(true)[..]})),
    };
    let pad = s.pad.map(|(id, map)| {
        let destinations = [0, 1, 2, 3].map(|i| map.apply(1 << (12 + i)).trailing_zeros() - 12);
        object!({"id":id,"destinations":destinations})
    });
    json(object!({"active":active,"filter":filter,"pad":pad}))
}

pub(super) fn resolve(manager: &Manager, input: &[u8]) -> Result<Vec<u8>> {
    let req: Request = parse(input)?;
    let pad = req.pad.map(|p| sdk::SignedFaceMap {
        directory: p.directory,
        publisher_key: p.publisher_key,
    });
    let filter = req.filter.map(|f| match f {
        Filter::Grayscale => sdk::PostProcess::Grayscale,
        Filter::Signed(s) => sdk::PostProcess::Signed {
            directory: s.directory,
            publisher_key: s.publisher_key,
        },
    });
    let mut selection = backend(sdk::Selection::for_request(
        req.managed,
        pad.as_ref(),
        filter.as_ref(),
    ))?;
    for flag in &req.flags {
        if !backend(selection.accept(flag))? {
            return Err(Error::invalid("unrecognized plugin selection option"));
        }
    }
    let (selected, active) = backend(selection.resolve(manager, req.allow_pad))?;
    project(selected, active)
}

// The selection parser also supports a host CLI interleaving non-plugin arguments.
pub(super) fn accept(input: &[u8]) -> Result<Vec<u8>> {
    let flags: Vec<String> = parse(input)?;
    let mut selection = sdk::Selection::default();
    let accepted = flags
        .iter()
        .map(|flag| backend(selection.accept(flag)))
        .collect::<Result<Vec<_>>>()?;
    json(accepted)
}

#[cfg(all(
    test,
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn isolated_filter_cannot_be_exported_or_silently_ignored() -> Result<()> {
    let dir = tempfile::tempdir().map_err(Error::failed)?;
    let manager = backend(Manager::new(
        "test.local",
        "1.0.0",
        Paths {
            private_data: Some(dir.path().to_owned()),
            bundled_plugins: Some(dir.path().to_owned()),
        },
    ))?;
    let binding = dir.path().join("levels.json");
    let library = dir.path().join("levels.so");
    std::fs::write(&binding, json(object!({
        "id":"core.video-filter.levels","name":"Levels","contract":"video-filter/1","version":"1.0.0"
    }))?).map_err(Error::failed)?;
    // The data-only API should never try to execute even a structurally valid image.
    let mut header = [0_u8; 64];
    header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    header[16] = 3;
    header[18] = if cfg!(target_arch = "x86_64") {
        62
    } else {
        183
    };
    std::fs::write(&library, header).map_err(Error::failed)?;
    backend(manager.request(&[
        "install-native",
        binding.to_str().unwrap(),
        library.to_str().unwrap(),
    ]))?;
    backend(manager.set_enabled("local.video-filter.levels", true))?;
    let error = resolve(&manager, br#"{"managed":true}"#).unwrap_err();
    assert_eq!(error.message, "local filters require the player sandbox");
    assert!(resolve(&manager, b"{}").is_ok());
    Ok(())
}
