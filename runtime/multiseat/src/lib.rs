//! Trusted broker for the isolated Multiseat policy. Only the broker can
//! choose URLs, perform a paired lookup or turn a proposal into a route.
#![forbid(unsafe_code)]
use moonlight_launch_sdk::{
    Config, Contract, Feature, LibraryRow, Module, Placement, Plan, Result, Retry, Route, Setting,
    Target, WindowLayout, Worker,
};

mod policy;
pub use policy::request;
use policy::{Check, Lookup, Menu, Offer, Peer, Proposal, Query, Refusal, Settings};

const MANAGED_STATUS: &str = "seat-v1/isolated/serverinfo";

pub const MODULE: Module = Module {
    id: "core.multiseat",
    name: "Multiseat",
    contract: "multiseat/1",
    version: env!("CARGO_PKG_VERSION"),
    fields: Some(Multiseat::settings),
    argument_prefix: "--seat=",
    library_row: Some(Multiseat::library),
    hosted_status: Some(MANAGED_STATUS),
    prepare: Multiseat::prepare,
};

const SEAT: Contract = Contract {
    provider: "multiuser",
    feature: "multiseat",
    client: MODULE.id,
    version: 1,
    namespace: "seat",
};
const MANAGED: Contract = Contract {
    feature: "multiseat-managed",
    ..SEAT
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seat {
    Console,
    Isolated,
}

impl Seat {
    pub fn path(self, resume: bool) -> &'static str {
        match (self, resume) {
            (Self::Console, false) => "seat-v1/console/launch",
            (Self::Console, true) => "seat-v1/console/resume",
            (Self::Isolated, false) => "seat-v1/isolated/launch",
            (Self::Isolated, true) => "seat-v1/isolated/resume",
        }
    }

    fn route(self, managed: bool, automatic: bool) -> Route {
        // Only automatic Play can wait for Windows to finish retiring a worker.
        Route {
            path: match self {
                Seat::Isolated => |resume| Seat::Isolated.path(resume),
                Seat::Console => |resume| Seat::Console.path(resume),
            },
            local_video: managed,
            // The first launch on a PC can also set up Windows. Stay above the
            // host's own 180-second limit.
            launch_timeout: managed.then_some(std::time::Duration::from_secs(185)),
            resume_key: managed.then_some("parallel"),
            busy_message: if managed {
                "The isolated desktop is busy or could not start. The Amaterasu window on the host shows why. The console is unchanged."
            } else {
                "That desktop is busy or its paused game belongs to another device. No stream was replaced."
            },
            retry: (managed && automatic).then_some(Retry {
                stage: "Waiting for the previous isolated session to close…",
                delays_secs: &[4, 5],
            }),
        }
    }

    fn placement(self) -> Placement {
        std::sync::Arc::new(move |area, mode| {
            let half = area.0 / 2;
            let width = half.saturating_sub(16).min(mode.0).max(1);
            let height = (width * mode.1 / mode.0).max(1);
            let (title, offset) = match self {
                Self::Console => ("Tsuki · console", 0),
                Self::Isolated => ("Tsuki · isolated", half),
            };
            WindowLayout {
                title,
                width,
                height,
                x: offset + half.saturating_sub(width) / 2,
                y: area.1.saturating_sub(height) / 2,
            }
        })
    }
}

struct Multiseat;
impl Multiseat {
    fn settings() -> Vec<Setting> {
        vec![
            Setting {
                key: "enabled".into(),
                label: "Enable Multiseat".into(),
                help: "Show session choices on paired Amaterasu PCs. Managed sessions use the console pairing. Reopen the library after saving.".into(),
                kind: "boolean".into(), default: true.into(), min: None, max: None, choices: vec![],
            },
            Setting {
                key: "port".into(),
                label: "Legacy isolated desktop port".into(),
                help: "Only for older hosts with two independent pairings. Managed sessions use the console directly.".into(),
                kind: "integer".into(), default: 48189.into(), min: Some(1029), max: Some(65514), choices: vec![],
            }
        ]
    }

    fn port(config: &Config) -> Result<Option<u16>> {
        Ok(config
            .get("enabled")
            .and_then(|v| v.as_bool())
            .ok_or("Invalid Multiseat setting")?
            .then_some(
                config
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .ok_or("Invalid Multiseat port")?
                    .try_into()?,
            ))
    }

    fn library(
        worker: &mut dyn Worker,
        features: &[Feature],
        current: u16,
        config: Option<&Config>,
    ) -> Result<Option<LibraryRow>> {
        let port = config.and_then(|config| Self::port(config).ok());
        let settings = match port {
            None => Settings::Unavailable,
            Some(None) => Settings::Disabled,
            Some(Some(port)) if port == current => Settings::SamePort,
            Some(Some(_)) => Settings::OtherPort,
        };
        let context = worker.context();
        let decision: Menu = call(
            worker,
            Query::Library(Offer::new(features), settings, context),
        )?;
        let (status, port) = match decision {
            Menu::Absent => return Ok(None),
            Menu::Unsupported => ("unsupported", 0),
            Menu::Isolated => ("isolated", 0),
            Menu::Disabled => ("disabled", 0),
            Menu::Unavailable => ("unavailable", 0),
            Menu::Managed
                if !context.hosted
                    && port.flatten().is_some()
                    && features.iter().any(|f| f.matches(SEAT, "console"))
                    && features
                        .iter()
                        .any(|f| f.matches(MANAGED, "session-worker")) =>
            {
                return Ok(Some(LibraryRow::Session {
                    row: "multiseat local 0".into(),
                    control: moonlight_launch_sdk::SessionControl {
                        status: MANAGED_STATUS,
                        cancel: "seat-v1/isolated/cancel",
                    },
                }));
            }
            Menu::Managed => ("local", 0),
            Menu::ConsoleOnly => ("console-only", 0),
            Menu::Conflict => ("conflict", current),
            Menu::Lookup => {
                // A proposal cannot supply an address, select an unconfigured
                // port or cause a disabled plugin to access another pairing.
                let port = port
                    .flatten()
                    .filter(|&p| p != current)
                    .ok_or("No separate Multiseat port configured")?;
                if context.hosted
                    || !features.iter().any(|f| f.matches(SEAT, "console"))
                    || features
                        .iter()
                        .any(|f| f.matches(MANAGED, "session-worker"))
                    || features.iter().any(is_local_advertisement)
                {
                    return Err("Multiseat lookup requires a legacy console".into());
                }
                return Ok(Some(LibraryRow::PairedPort {
                    port,
                    render: Self::render,
                }));
            }
        };
        Ok(Some(LibraryRow::Ready(format!(
            "multiseat {status} {port}"
        ))))
    }

    fn render(
        worker: &mut dyn Worker,
        port: u16,
        peer: Result<Option<Vec<Feature>>>,
    ) -> Result<String> {
        let peer = match peer {
            Ok(None) => Peer::Unpaired,
            Ok(Some(features)) => Peer::Connected(Offer::new(&features)),
            Err(_) => Peer::Offline,
        };
        let status = match call(worker, Query::Lookup(peer))? {
            Lookup::Unpaired => "unpaired",
            Lookup::Offline => "offline",
            Lookup::Incompatible => "incompatible",
            Lookup::Ready => "ready",
        };
        Ok(format!("multiseat {status} {port}"))
    }

    fn prepare(
        worker: &mut dyn Worker,
        value: &str,
        current: u16,
        config: &Config,
        automatic: bool,
    ) -> Result<Plan> {
        let port = Self::port(config)?;
        if value.len() > "isolated:65535".len() {
            return Err(Refusal::Changed.message().into());
        }
        let context = worker.context();
        let proposal: Proposal = call(
            worker,
            Query::Prepare {
                context,
                selector: value.to_owned(),
                current,
                port,
                automatic,
            },
        )?;
        // Bind the proposal to the caller's selection and validated local
        // settings. The worker cannot redirect Console, enable retries on a
        // manual request, or supply arbitrary path or port data.
        let port = port.ok_or(Refusal::Disabled.message())?;
        if context.hosted && !matches!(proposal, Proposal::Managed { .. }) {
            return Err(Refusal::Hosted.message().into());
        }
        let (seat, mut plan) = match proposal {
            Proposal::Console if value == "console" => (
                Seat::Console,
                Plan::new(Seat::Console.route(false, false), |w, f| {
                    verify(w, f, Check::Console)
                }),
            ),
            Proposal::Managed { retry } if value == "isolated" && (!retry || automatic) => {
                let validation: moonlight_launch_sdk::Validate =
                    |w, f| verify(w, f, Check::Managed);
                let mut plan = Plan::new(Seat::Isolated.route(true, retry), validation);
                plan.target = Target::Status {
                    path: MANAGED_STATUS,
                    source: validation,
                };
                (Seat::Isolated, plan)
            }
            Proposal::Legacy if value == format!("isolated:{port}") && current != port => {
                let mut plan = Plan::new(Seat::Isolated.route(false, false), |w, f| {
                    verify(w, f, Check::Isolated)
                });
                plan.target = Target::PairedPort {
                    port,
                    source: |w, f| verify(w, f, Check::Legacy),
                };
                (Seat::Isolated, plan)
            }
            _ => return Err(Refusal::Changed.message().into()),
        };
        plan.foreground_only = true;
        plan.local_audio = Some(if matches!(plan.target, Target::Status { .. }) {
            "Isolated desktop sound is available only on the client."
        } else {
            "Local audio is unavailable. Multiseat cannot switch to host speakers."
        });
        plan.placement = cfg!(target_os = "macos").then(|| seat.placement());
        Ok(plan)
    }
}

fn call<T: serde::de::DeserializeOwned>(worker: &mut dyn Worker, query: Query) -> Result<T> {
    let message = serde_json::to_vec(&query)?;
    if message.len() > policy::MAX_REQUEST {
        return Err("Multiseat request too large".into());
    }
    let reply = worker.request(&message, policy::MAX_REPLY)?;
    if reply.len() > policy::MAX_REPLY {
        return Err("Multiseat reply too large".into());
    }
    let reply: std::result::Result<T, Refusal> =
        serde_json::from_slice(&reply).map_err(|_| "Invalid Multiseat worker decision")?;
    reply.map_err(|e| e.message().into())
}

fn is_local_advertisement(f: &Feature) -> bool {
    f.provider == SEAT.provider
        && f.id == "multiseat-local"
        && f.client == SEAT.client
        && f.version == 2
}

fn verify(worker: &mut dyn Worker, features: &[Feature], expected: Check) -> Result<()> {
    let seat = if expected == Check::Isolated {
        "isolated"
    } else {
        "console"
    };
    let managed = expected == Check::Managed;
    let legacy = expected == Check::Legacy;
    call::<()>(worker, Query::Verify(Offer::new(features), expected))?;
    // Authenticated advertisements bound to these contracts are required,
    // independently of whether the plugin is willing to handle the request.
    if !features.iter().any(|f| f.matches(SEAT, seat))
        || legacy && features.iter().any(is_local_advertisement)
        || managed
            && !features
                .iter()
                .any(|f| f.matches(MANAGED, "session-worker"))
    {
        return Err("The authenticated host does not advertise the requested seat".into());
    }
    Ok(())
}

impl Refusal {
    fn message(self) -> &'static str {
        match self {
            Self::Disabled => "Multiseat is disabled. Enable it in Plugins and reopen the library.",
            Self::Hosted => "Hosted Multiseat requires a managed isolated session.",
            Self::Changed => "Isolated desktop settings changed. Reopen the library.",
            Self::Unsupported => "Unsupported Multiseat plugin or version",
            Self::WrongConsole => "The selected console no longer offers Multiseat",
            Self::WrongDesktop => "The selected desktop no longer offers this session",
            Self::Unbound => "This pairing has no managed Windows profile.",
            Self::Invalid => {
                "The host could not verify the managed Windows profile for this pairing."
            }
            Self::Inactive => {
                "The paired device has no active Windows session separate from the console."
            }
            Self::Ambiguous => {
                "Several Windows sessions match the paired device. No desktop was selected."
            }
            Self::Unavailable => "The host could not verify Windows session ownership.",
            Self::Display => "The paired Windows session has no verified exclusive display worker.",
            Self::Shared => {
                "This host shares the Windows console. A separate Windows session is required for isolation."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Local;
    impl Worker for Local {
        fn request(&mut self, input: &[u8], max_reply: usize) -> Result<Vec<u8>> {
            let reply = request(input).ok_or("invalid request")?;
            assert!(reply.len() <= max_reply);
            Ok(reply)
        }
    }
    #[test]
    fn hosted_context_only_offers_the_managed_route() {
        struct Hosted(Option<&'static [u8]>);
        impl Worker for Hosted {
            fn context(&self) -> moonlight_launch_sdk::LaunchContext {
                moonlight_launch_sdk::LaunchContext { hosted: true }
            }
            fn request(&mut self, input: &[u8], max: usize) -> Result<Vec<u8>> {
                match self.0 {
                    Some(fixed) => Ok(fixed.to_vec()),
                    None => Local.request(input, max),
                }
            }
        }
        let config = Config::from([
            ("enabled".into(), true.into()),
            ("port".into(), 48189.into()),
        ]);
        let features = [
            ("multiseat", "console"),
            ("multiseat-managed", "session-worker"),
        ]
        .map(|(id, capability)| Feature {
            provider: SEAT.provider.into(),
            client: MODULE.id.into(),
            id: id.into(),
            capability: capability.into(),
            version: 1,
        });
        let project = MODULE.library_row.unwrap();
        let mut hosted = Hosted(None);
        assert!(
            matches!(project(&mut hosted, &features, 48089, Some(&config)).unwrap(),
            Some(LibraryRow::Ready(row)) if row == "multiseat local 0")
        );
        assert!(
            matches!(project(&mut hosted, &features[..1], 48089, Some(&config)).unwrap(),
            Some(LibraryRow::Ready(row)) if row == "multiseat unavailable 0")
        );
        assert!(
            project(
                &mut Hosted(Some(br#"{"Ok":"Lookup"}"#)),
                &features[..1],
                48089,
                Some(&config)
            )
            .is_err()
        );
        for (selector, forged) in [
            ("console", br#"{"Ok":"Console"}"#.as_slice()),
            ("isolated:48189", br#"{"Ok":"Legacy"}"#.as_slice()),
        ] {
            for worker in [&mut hosted, &mut Hosted(Some(forged))] {
                assert!((MODULE.prepare)(worker, selector, 48089, &config, true).is_err());
            }
            let standalone = (MODULE.prepare)(&mut Local, selector, 48089, &config, true).unwrap();
            assert!(!standalone.route.local_video);
        }
        let plan = (MODULE.prepare)(&mut hosted, "isolated", 48089, &config, true).unwrap();
        assert!(
            matches!(plan.target, Target::Status { path, .. } if Some(path) == MODULE.hosted_status)
        );
        assert!(plan.route.local_video);
        assert!((plan.validate)(&mut hosted, &features[..1]).is_err());
        (plan.validate)(&mut hosted, &features).unwrap();
    }

    #[test]
    fn only_automatic_managed_play_retries_busy() {
        let route = Seat::Isolated.route(true, true);
        assert_eq!(route.resume_key, Some("parallel"));
        assert_eq!(route.launch_timeout.unwrap().as_secs(), 185);
        assert_eq!(route.retry.unwrap().delays_secs, &[4, 5]);
        assert!(Seat::Isolated.route(true, false).retry.is_none());
        for seat in [Seat::Console, Seat::Isolated] {
            let other = seat.route(false, true);
            assert!(
                other.retry.is_none()
                    && other.resume_key.is_none()
                    && other.launch_timeout.is_none()
            );
        }
    }

    #[test]
    fn selected_seat_places_windows_on_opposite_sides() {
        let layout = |seat: Seat| seat.placement()((1920, 1080), (1920, 1080));
        let left = layout(Seat::Console);
        let right = layout(Seat::Isolated);
        assert!(left.x + left.width <= 960 && right.x >= 960);
        assert_eq!((left.y, left.height), (right.y, right.height));
        assert_ne!(left.title, right.title);
    }

    #[test]
    fn only_known_compatible_recommendations_are_actionable() {
        let feature = |id: &str, capability: &str, version| Feature {
            provider: "multiuser".into(),
            id: id.into(),
            client: MODULE.id.into(),
            version,
            capability: capability.into(),
        };
        let console = feature("multiseat", "console", 1);
        let managed = feature("multiseat-managed", "session-worker", 1);
        let project = |f: &[Feature], current, config: Option<&Config>| {
            MODULE.library_row.unwrap()(&mut Local, f, current, config).unwrap()
        };
        let mut config: Config = Multiseat::settings()
            .into_iter()
            .map(|field| (field.key, field.default))
            .collect();
        let first = [console.clone(), managed.clone()];
        assert!(matches!(project(&first, 47989, Some(&config)),
            Some(LibraryRow::Session { row, control }) if row == "multiseat local 0"
                && control.status == MANAGED_STATUS && control.cancel == "seat-v1/isolated/cancel"));
        let plan = Multiseat::prepare(&mut Local, "isolated", 47989, &config, false).unwrap();
        (plan.validate)(&mut Local, &first).unwrap();
        config.insert("enabled".into(), false.into());
        assert!(matches!(project(&first, 47989, Some(&config)),
            Some(LibraryRow::Ready(row)) if row == "multiseat disabled 0"));
        let source = std::slice::from_ref(&console);
        assert!(
            matches!(project(source, 47989, Some(&config)), Some(LibraryRow::Ready(row)) if row == "multiseat disabled 0")
        );
        config.insert("enabled".into(), true.into());
        assert!(
            matches!(project(&[console.clone(),managed.clone()],47989,Some(&config)), Some(LibraryRow::Session {row, ..}) if row == "multiseat local 0")
        );
        let Some(LibraryRow::PairedPort { port, render }) = project(source, 47989, Some(&config))
        else {
            panic!("expected legacy pairing lookup")
        };
        assert_eq!(port, 48189);
        let render = |port, peer| render(&mut Local, port, peer).unwrap();
        assert_eq!(render(port, Ok(None)), "multiseat unpaired 48189");
        assert_eq!(
            render(port, Err("unavailable".into())),
            "multiseat offline 48189"
        );
        assert_eq!(
            render(port, Ok(Some(vec![console.clone()]))),
            "multiseat incompatible 48189"
        );
        assert_eq!(
            render(port, Ok(Some(vec![feature("multiseat", "isolated", 1)]))),
            "multiseat ready 48189"
        );
        assert!(
            verify(
                &mut Local,
                &[console.clone(), managed.clone()],
                Check::Managed
            )
            .is_ok()
        );
        for capability in [
            "isolated",
            "console-only",
            "session-inactive",
            "display-unverified",
        ] {
            let shared = [console.clone(), feature("multiseat-local", capability, 2)];
            assert!(verify(&mut Local, &shared, Check::Legacy).is_err());
            let error = verify(&mut Local, &shared, Check::Managed).unwrap_err();
            if capability == "session-inactive" {
                assert!(error.to_string().contains("no active Windows session"));
            }
        }
        for bad in [
            Feature {
                capability: "isolated".into(),
                ..managed.clone()
            },
            Feature {
                provider: "other".into(),
                ..managed.clone()
            },
            Feature {
                client: "foreign".into(),
                ..managed.clone()
            },
            Feature {
                version: 2,
                ..managed
            },
        ] {
            assert!(verify(&mut Local, &[console.clone(), bad], Check::Managed).is_err());
        }
        for wrong in [
            Feature {
                client: "foreign".into(),
                ..console.clone()
            },
            Feature {
                capability: "unknown".into(),
                ..console.clone()
            },
            Feature {
                version: 2,
                ..console.clone()
            },
        ] {
            assert!(matches!(project(&[wrong], 47989, Some(&config)),
                Some(LibraryRow::Ready(row)) if row == "multiseat unsupported 0"));
        }
        assert!(
            project(
                &[Feature {
                    provider: "other".into(),
                    ..console
                }],
                47989,
                Some(&config)
            )
            .is_none()
        );
    }

    #[test]
    fn worker_cannot_redirect_or_invent_approvals() {
        struct Fixed(&'static [u8]);
        impl Worker for Fixed {
            fn request(&mut self, _: &[u8], _: usize) -> Result<Vec<u8>> {
                Ok(self.0.to_vec())
            }
        }
        let config = Config::from([
            ("enabled".into(), true.into()),
            ("port".into(), 48189.into()),
        ]);
        for bad in [
            br#"{"Ok":"Legacy"}"#.as_slice(),
            b"garbage",
            br#"{"Ok":{"Managed":{"retry":true}}}"#,
        ] {
            assert!((MODULE.prepare)(&mut Fixed(bad), "console", 47989, &config, true).is_err());
        }
        assert!(verify(&mut Fixed(br#"{"Ok":null}"#), &[], Check::Managed).is_err());
        assert!(
            MODULE.library_row.unwrap()(
                &mut Fixed(br#"{"Ok":"Lookup"}"#),
                &[],
                47989,
                Some(&config)
            )
            .is_err()
        );
        assert!(request(&[0; policy::MAX_REQUEST + 1]).is_none());
        assert!(request(b"{}").is_none());
    }
}
