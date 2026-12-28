//! Trusted launch modules selected by the distributor.
pub(super) const LAUNCH_PROVIDERS: &[moonlight_launch_sdk::Module] = &[
    #[cfg(feature = "multiseat")]
    moonlight_multiseat::MODULE,
];

#[cfg(all(test, feature = "multiseat"))]
#[test]
fn linked_provider_accepts_only_unambiguous_metadata() {
    use super::recommendations::features;
    let valid = r#"<Feature id="multiseat" client="core.multiseat" provider="multiuser" version="1" capability="console"/>"#;
    let parse = |f: &str| {
        let xml = format!(r#"<root><VibeshinePlugins version="1">{f}</VibeshinePlugins></root>"#);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        features(doc.root_element())
    };

    assert!(super::launch::Request::parse("--seat=console").is_some());
    let provider = &moonlight_multiseat::MODULE;
    let storage = tempfile::tempdir().unwrap();
    let manager = streaming_plugins::Manager::new(
        "test",
        "1.0.0",
        streaming_plugins::Paths {
            private_data: Some(storage.path().to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    let config = manager
        .preferences()
        .linked(super::launch::descriptor(provider))
        .unwrap();
    assert_eq!(config["enabled"], true);
    let mut worker = super::launch::LaunchWorker::new(provider.id, Default::default()).unwrap();
    let plan = (provider.prepare)(&mut worker, "console", 1234, &config, true).unwrap();
    (plan.validate)(&mut worker, &parse(valid).unwrap()).unwrap();
    assert!(parse(&valid.repeat(2)).is_none());
    assert!(parse(&valid.replace("core.multiseat", "https://example.invalid")).is_none());
    assert!(parse(&valid.replace("console", &"x".repeat(65))).is_none());
}

#[cfg(all(test, not(feature = "multiseat")))]
#[test]
fn absent_provider_has_no_action_or_catalog_page() {
    assert!(super::launch::hosted_status().is_err());
    assert!(super::launch::Request::parse("--seat=console").is_none());
    assert!(!super::compiled().any(|d| d.id == "core.multiseat"));
}
