//! Share dependency identities, version checks and release pins with the SDK.
//! Tsuki checks legacy managed IDs in Manifest::validate and resolves the
//! user's operation choices separately from package metadata.
pub(super) use vibeshine_sdk::plugins::{
    Links, Lock, Pin, Required, Status, canonical, matches, release_redirect, repository, unique,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repository_and_manifest_are_distinct_identities() {
        assert_eq!(
            canonical("https://github.com/A/B/blob/Main/FX/plugin.json").as_deref(),
            Some("https://github.com/a/b/blob/Main/FX/plugin.json")
        );
        for bad in [
            "http://github.com/a/b",
            "https://github.com@bad/a/b",
            "https://github.com/a/b?c",
            "https://github.com/a/b.git",
            "https://github.com/a/b/",
            "https://github.com/a/b/blob/main/../x.json",
            "https://github.com/a/b/blob/main/%2fx.json",
            "https://github.com/a/b/tree/x",
        ] {
            assert!(canonical(bad).is_none(), "{bad}");
        }
        let links: Links = serde_json::from_str(
            r#"{
                "dependencies":{"https://github.com/A/B":"^1"},
                "optionalDependencies":{"https://github.com/a/b":"*"}
            }"#,
        )
        .unwrap();
        assert!(!links.valid("test", false));
        assert!(
            serde_json::from_str::<Links>(
                r#"{"dependencies":{"https://github.com/a/b":"*","https://github.com/a/b":"^1"}}"#
            )
            .is_err()
        );
    }
}

#[cfg(test)]
#[test]
fn github_release_download_does_not_enable_general_redirects() {
    let req = "https://github.com/example/test/releases/latest/download/index.json";
    let tag = "https://github.com/example/test/releases/download/v1.2/index.json";
    let asset = "https://release-assets.githubusercontent.com/assets/123?token=example";
    assert!(release_redirect(req, req, tag));
    assert!(release_redirect(req, tag, asset));
    for url in [
        "https://github.com/example/other/releases/download/v1.2/index.json",
        "https://release-assets.githubusercontent.com.example.org/a",
        "https://github.com/example/test/releases/download/../index.json",
        "https://github.com/example/test/releases/download/v1.2/other.json",
    ] {
        assert!(!release_redirect(req, req, url));
    }
    assert!(!release_redirect(
        "https://example.com/index.json",
        req,
        asset
    ));
}
