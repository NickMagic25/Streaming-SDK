//! Stop at the authenticated launch response. No display or RTSP peer is needed.
use super::*;
use openssl::ssl::SslAcceptor;
use std::{net::TcpListener, thread};

pub(crate) struct Peer {
    listener: TcpListener,
    tls: SslAcceptor,
}

impl Peer {
    pub(crate) fn paired() -> Result<(Self, Paired)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let client = Identity::new()?;
        let host = Identity::new()?;
        let mut tls = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
        tls.set_certificate(&host.cert)?;
        tls.set_private_key(&host.key)?;
        tls.cert_store_mut().add_cert(client.cert.clone())?;
        tls.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
        let paired = Paired {
            launcher: false,
            status_path: "serverinfo",
            endpoint: Endpoint(addr),
            host_id: "fixture".into(),
            https_port: addr.port(),
            identity: client,
            host_cert: host.cert,
        };
        Ok((
            Self {
                listener,
                tls: tls.build(),
            },
            paired,
        ))
    }

    pub(crate) fn reply(&self, path: &str, body: &str) -> Result<String> {
        self.on_request(path, body, || {})
    }

    fn on_request(&self, path: &str, body: &str, received: impl FnOnce()) -> Result<String> {
        let deadline = Instant::now() + TIMEOUT;
        let tcp = loop {
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e.into()),
            }
        };
        tcp.set_nonblocking(false)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        let mut request = BufReader::new(self.tls.accept(tcp)?);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(request.read_line(&mut headers)?, 0);
        }
        let query = headers
            .strip_prefix(&format!("GET /{path}?"))
            .and_then(|s| s.split_once(" HTTP/1.1\r\n"))
            .ok_or("unexpected request to paired fixture")?
            .0;
        received();
        let xml = format!(r#"<root status_code="200">{body}</root>"#);
        write!(
            request.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{xml}",
            xml.len()
        )?;
        Ok(query.to_owned())
    }
}

fn expect(query: &str, key: &str, expected: Option<&str>) {
    let mut values = query
        .split('&')
        .filter_map(|s| s.split_once('='))
        .filter_map(|(k, value)| k.eq_ignore_ascii_case(key).then_some(value));
    assert_eq!(values.next(), expected, "unexpected value for {key}");
    assert!(values.next().is_none(), "duplicate {key}");
}

#[test]
fn paired_launch_and_resume_use_only_current_public_fields() -> Result<()> {
    use SessionAction::{Launch, Resume, ResumePaired};
    let settings = serde_json::from_str::<Vec<_>>(
        r#"[
        {"key":"enabled","kind":"boolean","label":"Enable","default":true},
        {"key":"disabled","kind":"boolean","label":"Disable","default":false}
    ]"#,
    )?;
    let protocol = Protocol::fixture(
        br#"{"query":[
        {"on":"launch","field":"sampleLaunch","setting":"enabled","requires":["SampleCapability"]},
        {"on":"launch","field":"sampleSkip","setting":"disabled","omit":false},
        {"on":"resume","field":"sampleResume","setting":"disabled","requires":["SampleCapability"]},
        {"on":"applist","field":"sampleList","setting":"enabled"}
    ]}"#,
        &settings,
    );
    let stock = Protocol::default();
    let (peer, host) = Peer::paired()?;
    let stop = Cancellation::default();
    let audio = crate::session::AudioRoute {
        pad: Default::default(),
        speaker_mask: 3,
        host_speakers: false,
        portable: false,
        optimize: false,
    };
    let yes = "<SampleCapability>1</SampleCapability>";
    let paired = "<VibeshinePairedSessionControl>1</VibeshinePairedSessionControl>";
    let idle = "<state>TEST_SERVER_FREE</state><currentgame>0</currentgame>";
    let busy = "<state>TEST_SERVER_BUSY</state><currentgame>42</currentgame>";
    for (profile, action, state, control, capability, launch, resume) in [
        (&stock, Launch, idle, "", yes, None, None),
        (&protocol, Launch, idle, "", yes, Some("1"), None),
        (&protocol, Launch, idle, "", "", None, None),
        (&protocol, Resume, busy, "", yes, None, Some("0")),
        (&protocol, ResumePaired, busy, paired, yes, None, Some("0")),
        (&protocol, ResumePaired, busy, paired, "", None, None),
        // Paired resume support was withdrawn before the request.
        (&protocol, ResumePaired, busy, "", yes, None, None),
    ] {
        let info = format!(
            "<hostname>test</hostname><uniqueid>fixture</uniqueid><PairStatus>1</PairStatus>\
             <appversion>7.1.0.0</appversion>{state}{control}{capability}"
        );
        let (fields, query) = thread::scope(|scope| {
            let server = scope.spawn(|| peer.reply("serverinfo", &info));
            let fields = host.start_fields(profile, 42, action, &stop);
            (fields, server.join().unwrap())
        });
        assert_eq!(query?.split('&').count(), 2);
        if action == ResumePaired && control.is_empty() {
            assert!(fields.is_err());
            continue;
        }
        let fields = fields?;
        let (path, result) = if action == Launch {
            ("launch", "gamesession")
        } else {
            ("resume", "resume")
        };
        let body =
            format!("<{result}>1</{result}><sessionUrl0>rtsp://127.0.0.1:48010</sessionUrl0>");
        let (started, query) = thread::scope(|scope| {
            let server = scope.spawn(|| peer.reply(path, &body));
            let started = host.launch(
                profile,
                42,
                action,
                None,
                "&corever=1",
                &fields,
                audio,
                Default::default(),
                false,
                crate::video::Mode::default(),
                &stop,
                #[cfg(any(windows, target_os = "linux"))]
                false,
            );
            (started, server.join().unwrap())
        });
        let started = started?;
        let query = query?;
        expect(&query, "uniqueid", Some(&host.identity.id));
        expect(&query, "appid", Some("42"));
        expect(&query, "mode", Some("1280x720x60"));
        expect(&query, "corever", Some("1"));
        expect(
            &query,
            "pairedSessionApp",
            (action == ResumePaired).then_some("42"),
        );
        let key = format!("rikey={}", hex::encode(started.key));
        assert!(query.split('&').any(|pair| pair == key));
        expect(&query, "sampleLaunch", launch);
        expect(&query, "sampleResume", resume);
        expect(&query, "sampleSkip", None);
        expect(&query, "sampleList", None);
    }
    Ok(())
}

#[test]
fn paired_preparation_is_released_once_after_cancelled_start() -> Result<()> {
    let mut protocol = Protocol::fixture(br#"{"extensions":{"routes":[
        {"operation":"before","scope":"prepare","path":"pre","method":"GET","write":true,"max_reply":512},
        {"operation":"after","scope":"release","path":"post","method":"GET","write":true,"max_reply":512}
    ]}}"#, &[]);
    protocol.bind(serde_json::from_str(
        r#"{
        "prepare":{"operation":"before","write":true},
        "release":{"operation":"after","write":true}
    }"#,
    )?)?;
    let (peer, host) = Peer::paired()?;
    let stop = Cancellation::default();
    let info = "<hostname>test</hostname><uniqueid>fixture</uniqueid><PairStatus>1</PairStatus><appversion>7.1.0.0</appversion><state>TEST_SERVER_FREE</state><currentgame>0</currentgame>";
    thread::scope(|s| -> Result<()> {
        let worker = s.spawn(|| -> Result<()> {
            peer.reply("serverinfo", info)?;
            peer.on_request("pre", "accepted", || stop.stop())?;
            peer.reply("serverinfo", info)?;
            peer.reply("post", "released")?;
            Ok(())
        });
        let lease = host.prepare(&protocol, &stop)?.unwrap();
        assert!(stop.stopped());
        assert_eq!(lease.reply.status, 200);
        drop(lease);
        worker.join().unwrap()
    })?;
    assert!(host.prepare(&protocol, &stop).is_err());

    // Cancelling the authenticated read must prevent the mutation itself.
    let stop = Cancellation::default();
    thread::scope(|s| {
        let server = s.spawn(|| peer.on_request("serverinfo", info, || stop.stop()));
        assert!(host.prepare(&protocol, &stop).is_err());
        let _ = server.join().unwrap(); // the read socket was interrupted
    });
    assert_eq!(
        peer.listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn launch_features_require_current_paired_identity_and_selected_status_path() -> Result<()> {
    let (peer, host) = Peer::paired()?;
    let host = host.with_status("managed/status");
    let info = r#"<hostname>test</hostname><uniqueid>fixture</uniqueid><PairStatus>1</PairStatus>
        <appversion>7.1.0.0</appversion><state>TEST_SERVER_FREE</state><currentgame>0</currentgame>
        <VibeshinePairedSessionControl>1</VibeshinePairedSessionControl>
        <VibeshinePlugins version="1"><Feature id="multiseat" client="core.multiseat"
            provider="multiuser" version="1" capability="console"/></VibeshinePlugins>"#;
    let read = |body: &str| {
        thread::scope(|scope| {
            let server = scope.spawn(|| peer.reply("managed/status", body));
            let result = host.launch_server();
            server.join().unwrap().unwrap();
            result
        })
    };
    let snapshot = read(info)?;
    assert_eq!(snapshot.features.len(), 1);
    assert_eq!(snapshot.features[0].capability, "console");
    assert!(read(&info.replace("fixture", "other")).is_err());
    assert!(read(&info.replace("PairStatus>1", "PairStatus>0")).is_err());
    // A malformed feature disables that action while the library remains usable.
    assert!(
        read(&info.replace("console", "http://example.invalid/"))?
            .features
            .is_empty()
    );
    Ok(())
}

#[test]
fn retry_requires_a_gamestream_busy_response() {
    let http = read_http(&b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n"[..]).unwrap_err();
    let busy = document(r#"<root status_code="409"/>"#).unwrap_err();
    let missing = document(r#"<root status_code="404"/>"#).unwrap_err();
    assert!(is_gamestream_busy(busy.as_ref()));
    assert!(!is_gamestream_busy(http.as_ref()));
    assert!(!is_gamestream_busy(missing.as_ref()));
}

#[test]
fn worker_quit_rechecks_generation_and_addresses_only_the_isolated_session() -> Result<()> {
    let active = "0123456789abcdef0123456789abcdef";
    let stale = "123456789abcdef0123456789abcdef0";
    let info = format!(
        "<hostname>test</hostname><uniqueid>fixture</uniqueid><PairStatus>1</PairStatus>\
         <appversion>7.1.0.0</appversion><state>TEST_SERVER_BUSY</state><currentgame>42</currentgame>\
         <VibeshinePairedSessionControl>1</VibeshinePairedSessionControl>\
         <WorkerGeneration>{active}</WorkerGeneration>"
    );
    for generation in [stale, active] {
        let (peer, host) = Peer::paired()?;
        let route = moonlight_launch_sdk::SessionControl {
            status: "isolated/status",
            cancel: "isolated/cancel",
        };
        thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| -> Result<()> {
                peer.reply("isolated/status", &info)?;
                if generation == active {
                    let query = peer.reply("isolated/cancel", "<cancel>1</cancel>")?;
                    expect(&query, "pairedSessionApp", Some("42"));
                    expect(&query, "workerGeneration", Some(active));
                }
                Ok(())
            });
            let result = host.quit_worker(route, &hex::encode("fixture"), 42, generation);
            server.join().unwrap()?;
            if generation == active {
                result?;
            } else {
                assert!(result.unwrap_err().to_string().contains("game has changed"));
                assert_eq!(
                    peer.listener.accept().unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
            }
            Ok(())
        })?;
    }
    Ok(())
}
