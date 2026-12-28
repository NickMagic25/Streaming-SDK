use super::*;
use ed25519_dalek::{Signer, SigningKey};

const ITEM: Module = Module {
    id: "demo",
    contract: "test/1",
    target: "any",
    bundled: "1.0.0",
    limit: 8,
    validate: |data| {
        if data == b"ok" {
            Ok(())
        } else {
            Err("bad data".into())
        }
    },
};

#[test]
fn unconfigured_inventory_is_inert_and_commands_are_scoped() {
    let run = |action, arg| run_at("host", &[&ITEM], action, arg, None, 1);
    for action in ["status", "tick"] {
        let report = run(action, None).unwrap();
        assert_eq!(report["mode"], "off");
        assert_eq!(report["modules"][0]["configured"], false);
        assert_eq!(report["modules"][0]["selected"], "1.0.0");
    }
    for (action, arg) in [
        ("update", Some("demo")),
        ("check", Some("")),
        ("rollback", None),
        ("status", Some("x")),
        ("tick", Some("install")),
        ("policy", Some("install")),
        ("policy", Some("on")),
        ("anything", None),
    ] {
        assert!(run(action, arg).is_err());
    }
    assert!(run_at("host", &[&ITEM, &ITEM], "status", None, None, 0).is_err());
}

#[test]
fn due_time_and_operator_changes_are_durable_and_scoped() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let config = tmp.path().join("modules.json");
    let key = SigningKey::from_bytes(&[8; 32]);
    let pins = |repo: &Path| {
        fs::write(
            &config,
            json!({
                "demo": {"repository":repo,"key":hex::encode(key.verifying_key().to_bytes())}
            })
            .to_string(),
        )
    };
    pins(tmp.path())?;
    let run = |action, arg, now| run_at("client", &[&ITEM], action, arg, Some(&config), now);
    let offer = |version, data: &[u8]| -> Result<()> {
        let hash = hex::encode(Sha256::digest(data));
        let manifest = json!({"id":ITEM.id, "target":ITEM.target, "contract":ITEM.contract,
                              "version":version, "sha256":hash, "size":data.len()})
        .to_string();
        fs::write(tmp.path().join(hash), data)?;
        fs::write(tmp.path().join("latest.json"), json!({
            "manifest":manifest, "signature":hex::encode(key.sign(manifest.as_bytes()).to_bytes())
        }).to_string())?;
        Ok(())
    };
    offer("1.0.0", b"no")?;
    let current = run("update", None, 100)?;
    assert!(current["modules"][0]["error"].is_null());
    assert_eq!(current["modules"][0]["changed"], false);
    assert_eq!(run("policy", Some("check"), 101)?["next_check"], 101);
    offer("1.0.1", b"ok")?;
    let tick = run("tick", None, 101)?;
    assert_eq!(tick["modules"][0]["available"], "1.0.1");
    assert_eq!(tick["next_check"], 101 + INTERVAL);
    assert_eq!(
        run_at("host", &[&ITEM], "tick", None, Some(&config), 102)?["mode"],
        "off"
    );
    assert_eq!(
        run("policy", Some("check"), 103)?["next_check"],
        101 + INTERVAL
    );
    let lock = File::open(tmp.path().join("modules.installed/updater-client/lock"))?;
    lock.try_lock()?;
    assert!(run("tick", None, 101 + INTERVAL).is_err());
    assert_eq!(run("tick", None, 100 + INTERVAL)?, tick);
    drop(lock);
    offer("1.0.2", b"ok")?;
    assert_eq!(
        run("tick", None, 101 + INTERVAL)?["modules"][0]["available"],
        "1.0.2"
    );
    pins(&tmp.path().join("private-source"))?;
    assert!(run("status", None, 102 + INTERVAL)?["modules"][0]["available"].is_null());
    let failed = run("check", None, 103 + INTERVAL)?;
    assert!(failed["modules"][0]["error"].is_string());
    assert!(!failed.to_string().contains("private-source"));
    pins(tmp.path())?;
    run("policy", Some("install"), 104 + INTERVAL)?;
    let installed = run("tick", None, 104 + INTERVAL)?;
    assert_eq!(installed["modules"][0]["changed"], true);
    assert_eq!(installed["modules"][0]["selected"], "1.0.2");
    let blob = tmp
        .path()
        .join("modules.installed/demo/any")
        .join(format!("{}.json", hex::encode(Sha256::digest(b"ok"))));
    fs::write(blob, b"no")?;
    let damaged = run("status", None, 105 + INTERVAL)?;
    assert_eq!(damaged["modules"][0]["can_rollback"], true);
    assert!(damaged["modules"][0]["error"].is_string());
    let restored = run("rollback", Some("demo"), 106 + INTERVAL)?;
    assert_eq!(restored["modules"][0]["selected"], "1.0.0");
    assert_eq!(restored["modules"][0]["changed"], true);
    Ok(())
}

#[test]
fn retired_feeds_keep_policy_and_discard_old_offers() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("schedule.json");
    for (old, new) in [("canary", "pre-release"), ("nightly", "pre-release")] {
        let state = json!({"channel":old, "mode":"check", "last_check":1, "next_check":2,
            "results":{"old":{"available":"2.0.0","error":null}}});
        fs::write(&file, state.to_string()).unwrap();
        let schedule = Schedule::read(&file).unwrap();
        assert_eq!(schedule.channel.as_deref(), Some(new));
        assert!(schedule.mode == Mode::Check && schedule.due(0, INTERVAL));
        assert!(schedule.results.is_empty() && schedule.last_check.is_none());
    }
}
