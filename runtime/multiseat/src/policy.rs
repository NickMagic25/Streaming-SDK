//! Multiseat decisions only. The worker never receives a pairing, address,
//! host identity, app list, authentication material or an invocation.
use super::{MANAGED, SEAT, Seat};
use moonlight_launch_sdk::{Feature, LaunchContext};
use serde::{Deserialize, Serialize};

pub(super) const MAX_REQUEST: usize = 2048;
pub(super) const MAX_REPLY: usize = 128;

#[derive(Serialize, Deserialize)]
#[serde(remote = "Feature")]
struct FeatureFields {
    provider: String,
    id: String,
    client: String,
    version: u16,
    capability: String,
}

#[derive(Serialize, Deserialize)]
struct Row(#[serde(with = "FeatureFields")] Feature);

/// The broker sends at most one row per relevant advertisement. It strips all
/// other rows, including the capabilities of unrelated launch providers.
#[derive(Serialize, Deserialize)]
pub(super) struct Offer(Vec<Row>);

impl Offer {
    pub fn new(features: &[Feature]) -> Self {
        Self(
            [SEAT.feature, MANAGED.feature, "multiseat-local"]
                .into_iter()
                .filter_map(|id| {
                    features
                        .iter()
                        .find(|f| f.id == id && f.provider == SEAT.provider)
                })
                .cloned()
                .map(Row)
                .collect(),
        )
    }

    fn announced(&self) -> Result<Option<Seat>> {
        let Some(Row(f)) = self
            .0
            .iter()
            .find(|Row(f)| f.id == SEAT.feature && f.provider == SEAT.provider)
        else {
            return Ok(None);
        };
        if f.matches(SEAT, "console") {
            Ok(Some(Seat::Console))
        } else if f.matches(SEAT, "isolated") {
            Ok(Some(Seat::Isolated))
        } else {
            Err(Refusal::Unsupported)
        }
    }

    fn managed(&self) -> bool {
        self.0
            .iter()
            .any(|Row(f)| f.matches(MANAGED, "session-worker"))
    }

    // V2 multiplexes two streams in the same desktop. Older hosts incorrectly
    // advertised that capability as an independent Windows desktop.
    fn local(&self) -> Option<&str> {
        self.0
            .iter()
            .find_map(|Row(f)| super::is_local_advertisement(f).then_some(f.capability.as_str()))
    }

    fn unavailable(&self) -> Refusal {
        match self.local() {
            Some("profile-unbound") => Refusal::Unbound,
            Some("profile-invalid") => Refusal::Invalid,
            Some("session-inactive") => Refusal::Inactive,
            Some("session-ambiguous") => Refusal::Ambiguous,
            Some("session-unavailable") => Refusal::Unavailable,
            Some("display-unverified") => Refusal::Display,
            _ => Refusal::Shared,
        }
    }

    fn verify(&self, expected: Check) -> Result<()> {
        let seat = self.announced()?;
        if expected == Check::Isolated {
            return if seat == Some(Seat::Isolated) {
                Ok(())
            } else {
                Err(Refusal::WrongDesktop)
            };
        }
        if seat != Some(Seat::Console) {
            return Err(Refusal::WrongConsole);
        }
        match expected {
            Check::Managed if !self.managed() => Err(self.unavailable()),
            Check::Legacy if self.local().is_some() => Err(self.unavailable()),
            _ => Ok(()),
        }
    }

    fn menu(&self, settings: Settings, context: LaunchContext) -> Menu {
        match self.announced() {
            Ok(None) => Menu::Absent,
            Err(_) => Menu::Unsupported,
            Ok(Some(Seat::Isolated)) => Menu::Isolated,
            Ok(Some(Seat::Console)) => match settings {
                Settings::Unavailable => Menu::Unavailable,
                Settings::Disabled => Menu::Disabled,
                _ if self.managed() => Menu::Managed,
                _ if context.hosted => Menu::Unavailable,
                _ if self.local().is_some() => Menu::ConsoleOnly,
                Settings::SamePort => Menu::Conflict,
                Settings::OtherPort => Menu::Lookup,
            },
        }
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) enum Check {
    Console,
    Managed,
    Legacy,
    Isolated,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Settings {
    Unavailable,
    Disabled,
    SamePort,
    OtherPort,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Peer {
    Unpaired,
    Offline,
    Connected(Offer),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Query {
    Library(Offer, Settings, LaunchContext),
    Lookup(Peer),
    Verify(Offer, Check),
    Prepare {
        context: LaunchContext,
        selector: String,
        current: u16,
        port: Option<u16>,
        automatic: bool,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Menu {
    Absent,
    Unsupported,
    Isolated,
    Disabled,
    Unavailable,
    Managed,
    ConsoleOnly,
    Conflict,
    Lookup,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Lookup {
    Unpaired,
    Offline,
    Incompatible,
    Ready,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Proposal {
    Console,
    Managed { retry: bool },
    Legacy,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Refusal {
    Hosted,
    Disabled,
    Changed,
    Unsupported,
    WrongConsole,
    WrongDesktop,
    Unbound,
    Invalid,
    Inactive,
    Ambiguous,
    Unavailable,
    Display,
    Shared,
}

type Result<T> = std::result::Result<T, Refusal>;

fn prepare(
    context: LaunchContext,
    selector: &str,
    current: u16,
    port: Option<u16>,
    automatic: bool,
) -> Result<Proposal> {
    let port = port.ok_or(Refusal::Disabled)?;
    if context.hosted && selector != "isolated" {
        return Err(Refusal::Hosted);
    }
    match selector {
        "console" => Ok(Proposal::Console),
        "isolated" => Ok(Proposal::Managed { retry: automatic }),
        _ if current != port && selector == format!("isolated:{port}") => Ok(Proposal::Legacy),
        _ => Err(Refusal::Changed),
    }
}

fn reply<T: Serialize>(value: Result<T>) -> Option<Vec<u8>> {
    serde_json::to_vec(&value)
        .ok()
        .filter(|bytes| bytes.len() <= MAX_REPLY)
}

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() > MAX_REQUEST {
        return None;
    }
    match serde_json::from_slice(input).ok()? {
        Query::Library(offer, settings, context) => reply(Ok(offer.menu(settings, context))),
        Query::Lookup(peer) => reply(Ok(match peer {
            Peer::Unpaired => Lookup::Unpaired,
            Peer::Offline => Lookup::Offline,
            Peer::Connected(peer) if peer.verify(Check::Isolated).is_ok() => Lookup::Ready,
            Peer::Connected(_) => Lookup::Incompatible,
        })),
        Query::Prepare {
            context,
            selector,
            current,
            port,
            automatic,
        } => reply(prepare(context, &selector, current, port, automatic)),
        Query::Verify(offer, expected) => reply(offer.verify(expected)),
    }
}
