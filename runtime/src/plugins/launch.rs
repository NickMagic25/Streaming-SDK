//! Trusted linked extensions of the GameStream provider. Discovery only
//! supplies data. A selected local action can propose a paired destination,
//! never replace the host pin check, app lookup or session transport.
use super::{
    Descriptor, LAUNCH_PROVIDERS, client_protocol::Protocol, packaged::Preferences,
    sdk_worker::Builtin,
};
use crate::{
    control::{App, Endpoint, LaunchServer as Server, Paired, Result},
    session::Options,
};

pub(crate) use moonlight_launch_sdk::Route;
use moonlight_launch_sdk::{LaunchContext, LibraryRow, Module, Plan, Target, Validate, Worker};

// The outer launcher already occupies the ordinary library. Resolve the
// provider's game status before reading metadata or accepting a launch plan.
pub(crate) fn hosted_status() -> Result<&'static str> {
    let mut claims = LAUNCH_PROVIDERS.iter().filter_map(|m| m.hosted_status);
    match (claims.next(), claims.next()) {
        (Some(path), None) if !path.is_empty() && path != "serverinfo" => Ok(path),
        (None, _) => Err("No launch provider supports hosted playback".into()),
        _ => Err("Ambiguous or invalid hosted launch provider".into()),
    }
}

pub(super) struct LaunchWorker {
    backend: Builtin,
    context: LaunchContext,
}

impl LaunchWorker {
    pub(super) fn new(id: &'static str, context: LaunchContext) -> Result<Self> {
        Ok(Self {
            backend: Builtin::new(id)?,
            context,
        })
    }
}

impl Worker for LaunchWorker {
    fn context(&self) -> LaunchContext {
        self.context
    }

    fn request(&mut self, input: &[u8], max_reply: usize) -> Result<Vec<u8>> {
        self.backend.request(input, max_reply)
    }
}

pub(super) fn descriptor(module: &Module) -> Descriptor {
    Descriptor {
        id: module.id,
        name: module.name,
        version: Some(module.version),
        contract: module.contract,
        packaged: false,
        fields: module.fields,
    }
}

pub(crate) struct Request {
    provider: &'static Module,
    value: String,
}

pub(crate) struct Destination {
    pub status_path: &'static str,
    pub endpoint: Endpoint,
    pub expected: String,
    pub run: Option<String>,
    pub resume: Option<bool>,
    pub plan: Plan,
    source_app: Option<App>,
    worker: LaunchWorker,
}

fn verify(worker: &mut dyn Worker, server: &Server, validate: Validate) -> Result<()> {
    if !server.paired_session_control {
        return Err("The paired host no longer offers session control".into());
    }
    validate(worker, &server.features)
}

impl Destination {
    pub fn validate(&mut self, server: &Server, app: &App) -> Result<()> {
        verify(&mut self.worker, server, self.plan.validate)?;
        if self
            .source_app
            .as_ref()
            .is_some_and(|source| source.title != app.title || source.identity != app.identity)
        {
            return Err("The selected game does not match the destination library".into());
        }
        Ok(())
    }
}

// The plugin supplies policy. Only the transport can confirm a busy response.
#[derive(Debug)]
pub(crate) struct Busy(pub Route);

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.busy_message)
    }
}
impl std::error::Error for Busy {}

/// Replay the full preflight only after a confirmed busy response. Never
/// replay transport failures or assume the next proposal is still retryable.
pub(crate) fn play(
    mut attempt: impl FnMut() -> Result<()>,
    mut wait: impl FnMut(&str, u8) -> bool,
) -> Result<()> {
    let mut index = 0;
    loop {
        let Err(error) = attempt() else { return Ok(()) };
        let Some(retry) = error.downcast_ref::<Busy>().and_then(|busy| busy.0.retry) else {
            return Err(error);
        };
        let Some(&seconds) = retry.delays_secs.get(index) else {
            return Err(error);
        };
        index += 1;
        if !wait(retry.stage, seconds) {
            return Ok(());
        }
    }
}

/// Only a linked, currently enabled provider may select worker routes.
/// Recompute its proposal on quit, never accept a path from the UI.
pub(crate) fn quit(
    endpoint: Endpoint,
    app: u32,
    provider: &str,
    generation: &str,
    expected: &str,
) -> Result<()> {
    let module = LAUNCH_PROVIDERS
        .iter()
        .find(|m| m.id == provider)
        .ok_or("Unknown launch provider")?;
    let project = module.library_row.ok_or("No provider session control")?;
    let config = super::preferences().linked(descriptor(module))?;
    let host = Paired::open(endpoint)?;
    let server = host.launch_server()?;
    if !server.paired_session_control || hex::encode(&server.id) != expected {
        return Err("The selected paired library has changed".into());
    }
    let mut worker = LaunchWorker::new(module.id, host.launch_context())?;
    let row = project(
        &mut worker,
        &server.features,
        endpoint.0.port(),
        Some(&config),
    )?;
    let Some(LibraryRow::Session { control, .. }) = row else {
        return Err("The provider no longer offers this session".into());
    };
    host.quit_worker(control, expected, app, generation)
}

fn session_row(
    endpoint: Endpoint,
    server: &Server,
    row: String,
    control: moonlight_launch_sdk::SessionControl,
) -> String {
    match Paired::open(endpoint).and_then(|p| {
        p.with_status(control.status)
            .worker_session(&hex::encode(&server.id))
    }) {
        Ok(Some((app, generation))) => format!("{row} {app} {generation}"),
        _ => row,
    }
}

pub(crate) fn project(endpoint: Endpoint, server: &Server, context: LaunchContext) {
    if !server.paired_session_control {
        return;
    }
    let inspect = |port| {
        let mut target = endpoint;
        target.0.set_port(port);
        if context.hosted || target.0 == endpoint.0 || !Paired::configured(target)? {
            return Ok(None);
        }
        let peer = Paired::open(target)?.launch_server()?;
        Ok(Some(
            if peer.id != server.id && peer.paired_session_control {
                peer.features
            } else {
                Vec::new()
            },
        ))
    };
    let mut preferences = super::preferences();
    for module in LAUNCH_PROVIDERS {
        let Some(project) = module.library_row else {
            continue;
        };
        let config = preferences.linked(descriptor(module)).ok();
        let row = || -> Result<Option<String>> {
            let mut worker = LaunchWorker::new(module.id, context)?;
            let proposal = project(
                &mut worker,
                &server.features,
                endpoint.0.port(),
                config.as_ref(),
            )?;
            Ok(match proposal {
                Some(LibraryRow::Ready(row)) => Some(row),
                Some(LibraryRow::Session { row, control }) => {
                    Some(session_row(endpoint, server, row, control))
                }
                Some(LibraryRow::PairedPort { port, render }) => {
                    Some(render(&mut worker, port, inspect(port))?)
                }
                None => None,
            })
        };
        match row() {
            Ok(Some(row)) => println!("{row}"),
            Ok(None) => (),
            Err(e) => crate::incident::warn(
                "launch.project",
                "Launch plugin unavailable",
                e,
                "The paired library remains available without this action",
            ),
        }
    }
}

impl Request {
    pub fn parse(flag: &str) -> Option<Self> {
        LAUNCH_PROVIDERS.iter().find_map(|provider| {
            flag.strip_prefix(provider.argument_prefix)
                .map(|value| Self {
                    provider,
                    value: value.into(),
                })
        })
    }

    pub fn prepare(
        self,
        endpoint: Endpoint,
        library: &Paired,
        app_id: u32,
        options: &Options,
        preferences: &mut Preferences,
        protocol: &Protocol,
    ) -> Result<Destination> {
        let mut expected = options
            .library_host
            .clone()
            .ok_or("Select a paired library before launching this action")?;
        let config = preferences.linked(descriptor(self.provider))?;
        let automatic = options.resume_requested.is_none() && options.trace_dir.is_none();
        let context = library.launch_context();
        let mut worker = LaunchWorker::new(self.provider.id, context)?;
        let plan = (self.provider.prepare)(
            &mut worker,
            &self.value,
            endpoint.0.port(),
            &config,
            automatic,
        )?;
        if context.hosted {
            let path = hosted_status()?;
            if self.provider.hosted_status != Some(path)
                || !matches!(plan.target, Target::Status { path: status, .. } if status == path)
                || options.resume_requested.is_some()
            {
                return Err("The selected action cannot run inside the hosted launcher".into());
            }
        }
        let mut target = endpoint;
        let mut status_path = "serverinfo";
        let mut resume = options.resume_requested;
        let mut run = None;
        let mut source_app = None;
        if let Target::Status { source, .. } | Target::PairedPort { source, .. } = plan.target {
            if options.invocation.is_some() {
                return Err("A library invocation cannot be forwarded to another session".into());
            }
            let (server, query) = library.list_info(protocol)?;
            if server.id != expected {
                return Err("Authenticated host no longer matches the selected library".into());
            }
            verify(&mut worker, &server, source)?;
            match plan.target {
                Target::Status { path, .. } => {
                    status_path = path;
                    // Only the requested status resource knows its current activity.
                    resume = None;
                }
                Target::PairedPort { port, .. } => {
                    target.0.set_port(port);
                    if target.0 == endpoint.0 {
                        return Err("Destination must have a separate pairing".into());
                    }
                    let apps = library.apps(&query, Some(protocol))?;
                    let mut matches = apps.into_iter().filter(|a| a.id == app_id);
                    source_app = Some(matches.next().ok_or("App no longer in library")?);
                    if matches.next().is_some() {
                        return Err("Ambiguous library app".into());
                    }
                    let (dest, _) = Paired::open(target)?.list_info(protocol)?;
                    if dest.id == server.id {
                        return Err("Destination must have a distinct library identity".into());
                    }
                    verify(&mut worker, &dest, plan.validate)?;
                    if dest.app == app_id {
                        run = dest.run.clone();
                    }
                    resume = Some(dest.session_action(app_id, resume)?.is_resume());
                    expected = dest.server.id;
                }
                Target::Library => unreachable!(),
            }
        }
        Ok(Destination {
            status_path,
            endpoint: target,
            expected,
            run,
            resume,
            plan,
            source_app,
            worker,
        })
    }
}

#[test]
fn retry_only_replays_confirmed_busy_responses() {
    let mut route = Route::new(|_| "test", "busy");
    route.retry = Some(moonlight_launch_sdk::Retry {
        stage: "waiting",
        delays_secs: &[1, 2],
    });
    let busy = || Err(Busy(route).into());
    let mut attempts = [busy(), Ok(())].into_iter();
    play(|| attempts.next().unwrap(), |_, _| true).unwrap();
    assert!(attempts.next().is_none());
    let mut delays = Vec::new();
    assert!(
        play(busy, |_, s| {
            delays.push(s);
            true
        })
        .is_err()
    );
    assert_eq!(delays, [1, 2]);
    assert!(play(busy, |_, _| false).is_ok());
    assert!(play(|| Err("transport lost".into()), |_, _| panic!()).is_err());
}
