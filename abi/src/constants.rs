//! Public values from this build's SDK providers. No handlers, validators,
//! registrations or process environment are consulted during discovery.
use crate::common::{Error, Result, json};
use serde::Serialize;
use serde_json::{Value, json as object};
use std::collections::BTreeMap;

struct Values<'a> {
    prefix: &'a str,
    entries: BTreeMap<&'static str, Value>,
}

impl Values<'_> {
    fn put(&mut self, key: &'static str, value: impl Serialize) -> Result<()> {
        if key.starts_with(self.prefix)
            && self
                .entries
                .insert(key, serde_json::to_value(value)?)
                .is_some()
        {
            return Err(Error::failed("duplicate SDK constant"));
        }
        Ok(())
    }
}

// Paths in the public inventory can differ from the paths Rust re-exports
// to consumers. Never infer values from the spelling of a symbol.
macro_rules! values {
    ($out:ident, $prefix:literal, $module:path, $($item:ident),+ $(,)?) => {{
        use $module as source;
        $($out.put(concat!($prefix, "::", stringify!($item)), source::$item)?;)+
    }};
}

mod host_values;
#[cfg(any(feature = "host-console", feature = "viewer-modules"))]
mod modules;
mod portable;
#[cfg(test)]
mod tests;

pub(crate) fn read(input: &[u8]) -> Result<Vec<u8>> {
    let prefix = std::str::from_utf8(input).map_err(Error::invalid)?;
    if !prefix
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b':'))
    {
        return Err(Error::invalid("expected an SDK symbol prefix"));
    }
    let mut out = Values {
        prefix,
        entries: BTreeMap::new(),
    };
    host_values::add(&mut out)?;
    portable::add(&mut out)?;
    #[cfg(any(feature = "host-console", feature = "viewer-modules"))]
    modules::add(&mut out)?;
    #[cfg(any(feature = "viewer-managers", feature = "client"))]
    viewer(&mut out)?;
    #[cfg(feature = "client")]
    values!(out, "streaming_client", streaming_client, RUNTIME_VERSION);
    values!(out, "streaming_updates", streaming_updates, TARGET);
    values!(
        out,
        "tsuki_sdk::timing_feed",
        tsuki_sdk::timing_feed,
        CONTRACT
    );
    values!(
        out,
        "stream_compat::controller::HapticsPcm",
        stream_compat::controller::HapticsPcm,
        CAPABILITY,
        FRAME_BYTES,
        MAX_FRAMES,
        PACKET,
        RATE
    );
    values!(
        out,
        "stream_compat::offer",
        stream_compat::offer,
        HERMES,
        PYRO_MASK,
        REVISION
    );
    values!(
        out,
        "stream_compat::video",
        stream_compat::video,
        LOST,
        MAX_BYTES,
        MAX_PACKETS,
        RECORD_START
    );
    json(out.entries)
}

#[cfg(any(feature = "viewer-managers", feature = "client"))]
fn viewer(out: &mut Values<'_>) -> Result<()> {
    use streaming_plugins::{FaceMap, Slot};
    values!(
        out,
        "streaming_plugins::native",
        streaming_plugins::native,
        RENDER_DECODE_OUTPUT
    );
    values!(
        out,
        "streaming_plugins::plugins",
        streaming_plugins,
        GRAYSCALE_ID
    );
    values!(
        out,
        "streaming_plugins::plugins::packaged",
        streaming_plugins::packaged,
        EFFECT,
        KEYS,
        MOUSE,
        PLACE,
        TOUCH,
        VIEW
    );
    values!(
        out,
        "streaming_plugins::plugins::protocol",
        streaming_plugins::protocol,
        MAX_ARGUMENTS
    );
    values!(
        out,
        "streaming_plugins::plugins::repository",
        streaming_plugins::repository,
        OFFICIAL
    );
    values!(
        out,
        "streaming_plugins::routes",
        streaming_plugins::routes,
        MAX_HTTP
    );
    // Recover each destination by applying the provider's own permutation.
    let swap = [0, 1, 2, 3].map(|bit| FaceMap::SWAP.apply(0x1000 << bit).trailing_zeros() - 12);
    out.put("streaming_plugins::plugins::FaceMap::SWAP", swap)?;
    out.put(
        "streaming_plugins::plugins::packaged::Slot::MEDIA",
        Slot::MEDIA
            .iter()
            .map(|slot| slot.layout().0)
            .collect::<Vec<_>>(),
    )
}
