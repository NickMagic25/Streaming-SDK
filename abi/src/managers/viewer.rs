use super::*;
use streaming_plugins::{incident, protocol};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    level: String,
    operation: String,
    message: String,
    reason: String,
    outcome: String,
}

pub(super) fn event(input: &[u8]) -> Result<Vec<u8>> {
    let Event {
        level,
        operation,
        message,
        reason,
        outcome,
    } = parse(input)?;
    if [&operation, &message, &reason, &outcome]
        .iter()
        .any(|s| s.is_empty() || s.len() > 2048 || s.contains(char::is_control))
    {
        return Err(Error::invalid(
            "expected concise, single-line incident fields",
        ));
    }
    match level.as_str() {
        "warn" => incident::warn(&operation, &message, &reason, &outcome),
        "error" => incident::emit(
            incident::Level::Error,
            &operation,
            &message,
            &reason,
            &outcome,
        ),
        _ => return Err(Error::invalid("unknown incident level")),
    }
    json(())
}

pub(super) fn run(
    manager: &Viewer,
    peer: Option<&Peer>,
    method: &str,
    args: &[&str],
) -> Result<Vec<u8>> {
    match method {
        "run_command" => json(manager.run_command(args).map_err(Error::failed)?),
        "run_preflight" => {
            let peer =
                peer.ok_or_else(|| Error::invalid("missing native preflight authorization peer"))?;
            let request = json(
                json!({"id":manager.id(),"version":manager.version(),"bundled_plugins":manager.paths().bundled_plugins,"args":args}),
            )?;
            if !parse::<bool>(&peer.invoke("managers.authorize_preflight", &request)?)? {
                return Err(Error::failed("host rejected native preflight"));
            }
            // SAFETY: the trusted application explicitly attests to the installed package ABI and lifetime.
            json(unsafe { manager.run_preflight(args) }.map_err(Error::failed)?)
        }
        "protocol.run" => {
            protocol::run(manager, args).map_err(Error::failed)?;
            json(())
        }
        _ => manager.request(args).map_err(|error| {
            if let Some(problem) = error.downcast_ref::<Problem>() {
                Error::failed(format!("{}: {}", problem.code(), problem.message()))
            } else {
                Error::failed("failed: plugin manager request failed")
            }
        }),
    }
}
pub(super) struct Client {
    pub(super) manager: Viewer,
    pub(super) pins: Vec<Resource>,
    pub(super) peer: Option<Peer>,
}
impl Endpoint for Client {
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "viewer" => Ok(Shared::new((self.manager.clone(), self.pins.clone()))),
            _ => Err(Error::unsupported()),
        }
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let args: Vec<String> = match method {
            "state" => vec!["state".into()],
            "request" | "run_command" | "run_preflight" | "protocol.run" => parse(input)?,
            "identity" => {
                return json(
                    json!({"id":self.manager.id(),"version":self.manager.version(),"private_data":self.manager.paths().private_data,"bundled_plugins":self.manager.paths().bundled_plugins}),
                );
            }
            "incident" => return viewer::event(input),
            "module" => {
                let (action, id): (String, Option<String>) = parse(input)?;
                let id = id.unwrap_or_default();
                return json(self.manager.module(&action, &id).map_err(Error::failed)?);
            }
            "module_updater" => {
                let (action, arg): (String, Option<String>) = parse(input)?;
                return json(
                    self.manager
                        .module_updater(&action, arg.as_deref())
                        .map_err(Error::failed)?,
                );
            }
            "selected" => {
                let slot = streaming_plugins::Slot::from_contract(&parse::<String>(input)?)
                    .ok_or_else(|| Error::invalid("unknown plugin contract"))?;
                return json(self.manager.selected(slot).map_err(Error::failed)?);
            }
            "managed" => {
                let (selection, active) =
                    self.manager.managed(parse(input)?).map_err(Error::failed)?;
                return crate::repository::project(selection, active);
            }
            _ => return Err(Error::unsupported()),
        };
        // Companion CLI requests include the leading "plugins manage" pair.
        if args.len() > protocol::MAX_ARGUMENTS + 2
            || (method == "request" && !(1..=protocol::MAX_ARGUMENTS).contains(&args.len()))
            || args
                .iter()
                .any(|arg| arg.len() > 16 * 1024 || arg.contains('\0'))
        {
            return Err(Error::invalid("invalid plugin arguments"));
        }
        viewer::run(
            &self.manager,
            self.peer.as_ref(),
            method,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Builtin {
    id: String,
    name: String,
    contract: String,
    version: Option<String>,
    #[serde(default)]
    settings: Vec<streaming_plugins::manifest::Setting>,
}
impl Builtin {
    pub(super) fn owned(
        self,
    ) -> (
        streaming_plugins::Descriptor<String>,
        Vec<streaming_plugins::manifest::Setting>,
    ) {
        (
            streaming_plugins::Descriptor {
                id: self.id,
                name: self.name,
                contract: self.contract,
                version: self.version,
                packaged: false,
                fields: None,
            },
            self.settings,
        )
    }
}
