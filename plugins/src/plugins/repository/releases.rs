//! Reviewed as part of the application release, never supplied by local state or
//! the network. Append only, in strictly increasing serial order. The last entry is
//! the one and only install/update source; earlier entries authenticate receipts only.
#[derive(Clone, Copy)]
pub(super) struct Release<'a> {
    pub serial: u64,
    pub signer: &'a str,
    pub catalog_sha256: &'a str, // exact signed UTF-8, not the envelope or reserialized JSON
}

pub(super) const LEDGER: &[Release<'static>] = &[
    Release {
        serial: 1,
        signer: "b5803be4fd5f2d56b3f3d76fe86b37f7c4ae94db1ad671d8d23197d2695dddd9",
        catalog_sha256: "20e499d6a90d65e467afc60f03655481cbe63675b14b3309f665a2c360099f2a",
    },
    Release {
        serial: 2,
        signer: "10e2087462e327aaf53c71b7cececc876ae530f3eff06f5861feac74e99bda9e",
        catalog_sha256: "23c4c224689ef7c2e9606c407e914715bc61273e493cfbd2bf982cc5c01b3c07",
    },
];
