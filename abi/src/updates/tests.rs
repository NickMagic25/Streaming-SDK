use super::*;
use std::{fs, process::Command};

#[test]
fn rejects_invalid_requests() {
    assert!(open(br#"{"package_root":"relative"}"#, None).is_err());
    let mut endpoint = open(b"{}", None).unwrap();
    assert_eq!(
        endpoint
            .call("library_format", b"invalid")
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(endpoint.call("unknown", b"").unwrap_err().code, 3);
    assert!(
        endpoint
            .call("execute", br#"{"action":"update","id":"unknown"}"#)
            .is_err()
    );
    assert_eq!(
        endpoint.call("target", b"").unwrap(),
        json(sdk::TARGET).unwrap()
    );
}

#[test]
fn registration_and_inventory() {
    // Channel registration is immutable process state. Don't modify the test runner's
    // settings or allow an operator's configured repository into this fixture.
    let Ok(mode) = std::env::var("STREAMING_ABI_TEST_REGISTRATION") else {
        for mode in ["host", "override", "client"] {
            let mut process = Command::new(std::env::current_exe().unwrap());
            process
                .args(["--exact", "updates::tests::registration_and_inventory"])
                .env("STREAMING_ABI_TEST_REGISTRATION", mode)
                .env_remove("STREAMING_MODULAR_HOST")
                .env_remove("STREAMING_MODULES");
            if mode == "override" {
                process.env("STREAMING_MODULES", "invalid");
            }
            let result = process.output().unwrap();
            assert!(
                result.status.success(),
                "{mode}: {} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        }
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = format!("test.{}", std::env::consts::DLL_EXTENSION);
    let component = json!({"id":"test","contract":"app/1","bundled":"1.0.0","file":file,
            "digest":"5f54f8244fb5743d7369678d162fb8459dd4d6cd628139ca22f4ae2ec240ba6f"});
    fs::write(dir.join("components.json"), json([&component]).unwrap()).unwrap();
    fs::create_dir(dir.join("bundled")).unwrap();
    fs::create_dir(dir.join("active")).unwrap();
    let config = json(json!({"package_root": dir})).unwrap();
    let mut endpoint = open(&config, None).unwrap();
    let channels = json!({"repository":"Test/Package","keys":{"stable":"a".repeat(64),"pre-release":"c".repeat(64)},
         "modules":[{"id":"test","contract":"app/1","targets":[sdk::TARGET]}]});
    let (method, registration) = if mode == "client" {
        if !cfg!(feature = "viewer-managers") {
            assert_eq!(endpoint.call("register_client", b"{}").unwrap_err().code, 3);
            return;
        }
        assert!(
            endpoint
                .call(
                    "register_client",
                    &json(json!({"id":"../other","private_data":dir,"channels":channels})).unwrap()
                )
                .is_err()
        );
        (
            "register_client",
            json!({"id":"fixture","private_data":dir,"channels":channels}),
        )
    } else {
        (
            "register_channels",
            json!({"path":dir.join("channels.json"),"channels":channels}),
        )
    };
    let request = json(registration).unwrap();
    if mode == "override" {
        assert_eq!(endpoint.call(method, &request).unwrap(), b"false");
        return;
    }
    assert!(
        endpoint
            .call(
                "register_channels",
                &json(json!({"path":dir.join("channels.json"),"channels":{}})).unwrap()
            )
            .is_err()
    );
    assert_eq!(endpoint.call(method, &request).unwrap(), b"true");
    assert!(endpoint.call(method, &request).is_err());
    assert_eq!(endpoint.call("sources_enabled", b"").unwrap(), b"true");
    assert_eq!(endpoint.call("configured", br#""test""#).unwrap(), b"true");
    let status = endpoint
        .call("run", br#"{"app":"host","action":"status"}"#)
        .unwrap();
    let report: Value = parse(&status).unwrap();
    assert_eq!(report["modules"][0]["selected"], "1.0.0");
    assert_eq!(report["channel"], "stable");
    assert_eq!(endpoint.call("selected", br#""test""#).unwrap(), b"null");
    let active = dir.join("active").join(&file);
    let bundled = dir.join("bundled").join(&file);
    fs::write(&bundled, b"damaged").unwrap();
    assert!(endpoint.call("prepare", br#""test""#).is_err());
    assert!(!active.exists());
    fs::write(&bundled, b"bundled test bytes").unwrap();
    endpoint.call("prepare", br#""test""#).unwrap();
    assert_eq!(fs::read(&active).unwrap(), b"bundled test bytes");
    if mode == "client" {
        assert!(dir.join("fixture/plugins").is_dir());
    }
}

#[test]
fn descriptors_reject_unsafe_coordinates_and_missing_validator() {
    let module = json!({
        "id":"plugin","contract":"custom/1","target":sdk::TARGET,
        "bundled":"1.0.0","limit":1024,"validate":"peer"
    });
    let config = |m: &Value| json(json!({"modules":[m]})).unwrap();
    assert!(open(&config(&module), None).is_err());
    let peer = Some(Peer::new(|_, _| {
        panic!("opening an inventory must not load bytes")
    }));
    for (name, invalid) in [
        ("target", json!("../../target")),
        ("id", json!("../untrusted")),
        ("contract", json!("x\ny")),
        ("bundled", json!("invalid")),
        ("limit", json!(0)),
        ("validate", json!("unknown")),
    ] {
        let mut m = module.clone();
        m[name] = invalid;
        assert!(open(&config(&m), peer.clone()).is_err());
    }
    assert!(
        open(
            &json(json!({"modules":[module,module]})).unwrap(),
            peer.clone()
        )
        .is_err()
    );
    let mut ep = open(&config(&module), peer).unwrap();
    let inventory: Value = parse(&ep.call("inventory", b"").unwrap()).unwrap();
    assert_eq!(inventory[0]["id"], "plugin");
    assert!(ep.call("prepare", br#""plugin""#).is_err());
}

#[test]
fn signed_application_updates() {
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    const CHILD: &str = "STREAMING_ABI_TEST_UPDATE_FIXTURE";
    // Keep the per-process override out of concurrent tests.
    let Some(child_root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "updates::tests::signed_application_updates"])
            .env(CHILD, root.path())
            .env_remove("STREAMING_MODULAR_HOST")
            .env("STREAMING_MODULES", root.path().join("pins.json"))
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    };
    let root = PathBuf::from(child_root);
    let pins = root.join("pins.json");
    assert_eq!(
        std::env::var_os("STREAMING_MODULES").as_deref(),
        Some(pins.as_os_str())
    );
    let key = SigningKey::from_bytes(&[7; 32]);
    let publisher = json!({
        "plugin": {
            "repository":root,
            "key":hex::encode(key.verifying_key().to_bytes()),
            "native":true
        }
    });
    serde_json::to_writer(File::create_new(&pins).unwrap(), &publisher).unwrap();
    let magic: &[u8] = if cfg!(windows) {
        b"MZ"
    } else if cfg!(target_os = "macos") {
        b"\xcf\xfa\xed\xfe"
    } else {
        b"\x7fELF"
    };
    let bytes = [b"pkg".as_slice(), magic].concat();
    let digest = hex::encode(Sha256::digest(&bytes));
    let manifest =
        json!({"id":"plugin","target":sdk::TARGET,"contract":"custom/1","version":"1.0.1",
                        "sha256":digest,"size":bytes.len()})
        .to_string();
    let offer = |sig: &[u8]| {
        let envelope = json!({"manifest":manifest,"signature":hex::encode(sig)});
        fs::write(root.join("latest.json"), json(envelope).unwrap()).unwrap()
    };
    let accept = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let peer = {
        let accept = accept.clone();
        let calls = calls.clone();
        Peer::new(move |method, bytes| {
            assert!(bytes.starts_with(b"pkg"));
            match method {
                "updates.validate.plugin" => {
                    calls.fetch_add(1, Ordering::Relaxed);
                    json(accept.load(Ordering::Relaxed))
                }
                "updates.member.plugin" => Ok(bytes[3..].to_vec()),
                _ => Err(Error::unsupported()),
            }
        })
    };
    let config = |validate: &str| {
        json(
            json!({"modules":[{"id":"plugin","contract":"custom/1","target":sdk::TARGET,
        "bundled":"1.0.0","limit":1024,"validate":validate}]}),
        )
        .unwrap()
    };
    let mut ep = open(&config("peer"), Some(peer.clone())).unwrap();
    let id = br#""plugin""#;
    let update = br#"{"id":"plugin","action":"update"}"#;
    let run = br#"{"app":"host","action":"update","argument":"plugin"}"#;
    fs::write(root.join(&digest), &bytes).unwrap();
    offer(&[0; 64]);
    assert!(ep.call("execute", update).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    offer(&key.sign(manifest.as_bytes()).to_bytes());
    fs::write(root.join(&digest), vec![0; bytes.len()]).unwrap();
    assert!(ep.call("execute", update).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    fs::write(root.join(&digest), &bytes).unwrap();
    let mut native = open(&config("library_and_peer"), Some(peer)).unwrap();
    assert!(native.call("execute", update).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    // The scheduler and one-shot API must both honor application rejection.
    let report: Value = parse(&ep.call("run", run).unwrap()).unwrap();
    assert!(report["modules"][0]["error"].is_string());
    assert!(ep.call("execute", update).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(ep.call("selected", id).unwrap(), b"null");
    accept.store(true, Ordering::Relaxed);
    let result: Value = parse(&ep.call("execute", update).unwrap()).unwrap();
    assert_eq!(result["status"], "selected");
    assert_eq!(ep.call("selected_bytes", id).unwrap(), bytes);
    // Only the trusted grant's action-specific validator sees this signed
    // payload. A consumer peer cannot replace it or request raw package bytes.
    let service = ModuleGrant::share("plugin", "host", |action| {
        let mut module = granted("plugin");
        if action == "status" {
            module.validate = |_| Err("not approved".into());
        }
        Ok(module)
    })
    .unwrap();
    let mut scoped = with_shared(&[service], || {
        open(b"{}", Some(Peer::new(|_, _| panic!("unexpected peer"))))
    })
    .unwrap();
    assert!(
        scoped
            .call("execute", br#"{"id":"plugin","action":"status"}"#)
            .is_err()
    );
    assert!(scoped.call("selected_bytes", id).is_err());
    let unchanged: Value = parse(&scoped.call("execute", update).unwrap()).unwrap();
    assert_eq!(unchanged["status"], "already_installed");
    let blocked: Value = parse(
        &scoped
            .call("run", br#"{"app":"host","action":"status"}"#)
            .unwrap(),
    )
    .unwrap();
    assert!(blocked["modules"][0]["error"].is_string());

    let extracted: Value = parse(&ep.call("member", id).unwrap()).unwrap();
    assert_eq!(
        fs::read(extracted["path"].as_str().unwrap()).unwrap(),
        magic
    );
    assert_eq!(ep.call("member_bytes", id).unwrap(), magic);
    accept.store(false, Ordering::Relaxed);
    assert!(ep.call("member", id).is_err());
    assert!(ep.call("selected", id).is_err());
    accept.store(true, Ordering::Relaxed);
    ep.call("command", br#"{"id":"plugin","action":"rollback"}"#)
        .unwrap();
    assert_eq!(ep.call("selected", id).unwrap(), b"null");
}

fn granted(id: &'static str) -> sdk::Module<'static> {
    sdk::Module {
        id,
        contract: "custom/1",
        target: sdk::TARGET,
        bundled: "1.0.0",
        limit: 1024,
        validate: |payload| {
            if payload.starts_with(b"pkg") {
                Ok(())
            } else {
                Err("foreign package".into())
            }
        },
    }
}

#[test]
fn grants_bind_application_and_metadata_on_transfer() {
    let first = ModuleGrant::share("plugin", "host", |action| match action {
        "check" => Err("permission withdrawn".into()),
        "rollback" => Ok(sdk::Module {
            contract: "changed/1",
            ..granted("plugin")
        }),
        _ => Ok(granted("plugin")),
    })
    .unwrap();
    let next = ModuleGrant::share("next", "host", |_| Ok(granted("next"))).unwrap();
    let client = ModuleGrant::share("client", "client", |_| Ok(granted("client"))).unwrap();
    assert!(ModuleGrant::share("other", "host", |_| Ok(granted("plugin"))).is_err());
    assert!(with_shared(&[first.clone(), first.clone()], || open(b"{}", None)).is_err());
    assert!(with_shared(&[first.clone(), client], || open(b"{}", None)).is_err());
    let duplicate = json(json!({"modules":[{
        "id":"plugin", "contract":"other/1","bundled":"1.0.0",
        "target":sdk::TARGET,"limit":1024,"validate":"library"
    }]}))
    .unwrap();
    assert!(with_shared(std::slice::from_ref(&first), || open(&duplicate, None)).is_err());
    std::thread::spawn(move || {
        let mut ep = with_shared(&[first, next], || open(b"{}", None)).unwrap();
        let descriptors: Vec<Value> = parse(&ep.call("inventory", b"").unwrap()).unwrap();
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0]["id"], "plugin");
        assert_eq!(descriptors[1]["id"], "next");
        assert_eq!(
            ep.call("run", br#"{"app":"client","action":"status"}"#)
                .unwrap_err()
                .code,
            1
        );
        for method in [
            "selected",
            "selected_bytes",
            "member",
            "member_bytes",
            "prepare",
        ] {
            assert!(ep.call(method, br#""plugin""#).is_err());
        }
        for (action, expected) in [
            ("rollback", "changed module grant"),
            ("check", "module grant unavailable"),
        ] {
            let requested = json(json!({"id":"plugin","action":action})).unwrap();
            let failure = ep.call("execute", &requested).unwrap_err();
            assert_eq!(failure.message, expected);
        }
    })
    .join()
    .unwrap();
}
