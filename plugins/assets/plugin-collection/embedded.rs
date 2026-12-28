// Compiled release pin. Never derive a trust anchor from an index at runtime.
const OFFICIAL_KEY: &str = "10e2087462e327aaf53c71b7cececc876ae530f3eff06f5861feac74e99bda9e";
const OFFICIAL_INDEX: &[u8] = include_bytes!("index.json");

fn embedded_artifact(sha256: &str) -> Option<(&'static [u8], &'static [u8])> {
    macro_rules! modules {
        ($($sha:literal),+ $(,)?) => {
            match sha256 {
                $($sha => Some((
                    include_bytes!(concat!("artifacts/", $sha, ".m7")),
                    include_bytes!(concat!("artifacts/", $sha, ".sig")),
                )),)+
                _ => None,
            }
        };
    }
    modules!(
        "4b7ccea3b4cee52891553c3a52b97324e1feaf2f5ab2cad4493e733776af420b", // Shadow Lift
        "b5ebbb34807fd3457e330e0386ca3bf466b31588f602f21e054b7355b4bc0c2b", // Evening Paper
        "431cf187052ff1663b6c1d55557108f0a5becd8771e6e2be56631f92c154f3ec", // Southpaw Face Layout
    )
}
