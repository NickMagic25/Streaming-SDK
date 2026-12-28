# GitHub module releases

[Amaterasu-Modules](https://github.com/Nonary/Amaterasu-Modules) and
[Tsuki-Modules](https://github.com/Nonary/Tsuki-Modules) host the updater feeds.
Each workflow checks out the application and its pinned SDK at the same source
revision in every job. Application releases are independent of module releases.

* **Pre-Release** checks main daily. A new application revision triggers read-only
  platform builds. The publisher checks the exact inventory and formats. Only
  a changed SHA-256 or contract advances a module version. Identical rebuilds
  leave the entire catalog alone. There are no per-build snapshot assets.
* **Stable** starts with a signed empty catalog. The app keeps its bundled
  modules until a maintainer chooses a tested Pre-Release. In the module repository
  open **Actions → Core module releases → Run workflow** on main. Select
  **stable** and enter the numeric Pre-Release ID from the release. Promotion checks
  the current signed Pre-Release, contracts and payload hashes and signs those exact
  bytes for Stable. An outdated ID fails. No timer promotes a build.
* **Verify** rebuilds main on new runners and compares each target with the
  signed Pre-Release without publishing or accessing signing keys. Run it while
  main matches the Pre-Release source to check reproducibility. Compiler, linker
  and dependency changes can legitimately affect output bytes.

The tags are `modules-pre-release` and `modules-stable`. Their Git commits belong
to the distribution repository. The signed `latest.json` records the application
source commit. Each app embeds the corresponding repository, public keys,
contracts and targets in `updates/channels.json`. Each distribution repository
uses separate main-only GitHub environments named after the tags. Provision a
distinct `MODULE_SIGNING_KEY` (hex-encoded 32-byte Ed25519 seed) in each.
Store recovery copies encrypted outside Git. Changing a key requires new app
pins. Internal signatures are independent of platform code signing.

Disable the distribution workflow to pause new versions. Existing assets
remain readable. Run `python3 -B modules/release/test_release.py` from the SDK
with Python and cryptography for offline checks. Private Rust ABI modules use
the [separate distribution publisher](../README.md).
