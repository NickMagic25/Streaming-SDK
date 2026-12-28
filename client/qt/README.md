# Qt client adapter

A Qt 6 app can drive an SDK companion executable without linking a launcher or loading its QML. Build the [standalone companion](../../examples/client/) and point the adapter at its absolute path. Bundle the selected modules with that executable.

For qmake, include `client/qt/client.pri` from this SDK. It adds the headers to Qt's meta-object compiler and enables C++17, Core and Network. With Qt Gui it also builds the artwork adapter.

```cpp
#include <qt/client.h>

// Keep the bridge alive while the event loop runs.
StreamingQt::ClientBridge client(backendPath);
QObject::connect(&client, &StreamingQt::ClientBridge::snapshot,
                 [](QString name, QVariantList games, QString) {
                   // Display the validated library here.
                 });
client.run("ui-library-v3", pairedEndpoint, {});
```

The return value of `run` reports whether the command started. Wait for `done(bool)` before starting another command. Use `run("stream", pairedEndpoint, {appId})` after loading the matching library. The bridge supplies its identity and reports playback through `streamConnected`. The `plugins` and `calibration` properties expose the companion's plugin manager and calibration worker.

The app chooses storage. Pass an optional diagnostics directory as the second constructor argument to enable export. Override `libraryLoaded` to remember the validated `librarySnapshot()` and return a selected app ID. Override `restoreIdentity` to supply the previously saved identity for `restore-library`, and `saveCalibration` to persist a calibration profile. Without these overrides, restoring and saving fail closed. The `videoStarting`, `videoOutput`, and `videoFinished` signals support optional stream logs.

Use `StreamingQt::Artwork(backendPath, cacheDirectory)` from `<qt/artwork.h>` for validated thumbnails. For optional discovery, include `client/qt/discovery.pri`, set `MDNS_PREFIX` to an installed static qmdnsengine prefix or set `MDNS` and `MDNS_LIB` for a source build, and use `StreamingQt::Discovery(backendPath)` from `<qt/discovery.h>`. Treat candidates as suggestions until paired.

The [standalone Qt test](tests/test_adapter.cpp) doubles as a local companion fixture. In an empty build directory, run `qmake6 /path/to/sdk/client/qt/tests/adapter.pro && make && ./adapter`. It requires Qt Test and no display, real host or launcher.

## Plugin management with an existing player

Include [`client/qt/plugins.pri`](plugins.pri) in a Qt 6 project. It needs only
Qt Core. Ship the SDK’s `streaming-plugin-manager` executable with the app and
pass its absolute path. The app keeps its own streaming loop.

```cpp
#include <qt/launcherplugins.h>

// Keep this object alive while the event loop runs.
StreamingQt::LauncherPlugins plugins(helperPath, {
    "org.example.viewer", "1.0.0", privateData, bundledPlugins});
QObject::connect(&plugins, &StreamingQt::LauncherPlugins::changed, [&plugins] {
    if (plugins.busy()) return; // progress
    if (!plugins.ok()) return;  // display plugins.message()
    // Read available(), installed(), settingsPages() and choices() here.
});
plugins.run("state");
```

Use the same application ID, semantic version and paths as the player. Supply
existing absolute directories for private data and trusted packaged providers.
Leave either path empty for its desktop default. The helper creates a separate
profile for each application ID under an explicit private data directory.

After a successful state read, call `plugins.run("install", {repo, id})` with a
row’s repository address and ID. Installed plugins start disabled. Enable one
with `plugins.run("enable", {id})`. Wait for each operation to finish before
starting the next. Use the settings page’s revision for `save-settings`. The
[standalone viewer](../../examples/plugin-only/) shows how the player can open
the selected providers for a new stream.

The [Qt Core test](tests/test_plugins.cpp) uses the actual helper, temporary
profiles and the offline collection. Run from the SDK root with a default Cargo
target directory, or substitute your helper path in the last command.

```sh
cargo build --manifest-path plugins/Cargo.toml --locked --bin streaming-plugin-manager
sdk="$PWD"
build=$(mktemp -d)
(cd "$build" && qmake6 "$sdk/client/qt/tests/plugins.pro" && make && \
    ./plugins "$sdk/plugins/target/debug/streaming-plugin-manager")
```

## Optional launcher components

Use `StreamingQt::loadLauncherUi(package, backendPath)` from `<qt/launcherscene.h>` once at startup. Pass the absolute trusted `core-plugins` directory containing a `launcher-ui/1` descriptor and its matching `.rcc`. When module updates are enabled the companion verifies a selected replacement. Without a companion the loader uses only the bundled scene. An empty URL means no usable package was loaded. Reserve `qrc:/Main.qml` for the selected package.

Include `client/qt/gamepad.pri` to add Qt gamepad navigation without the companion. `<qt/paddevices.h>` provides `StreamingQt::LauncherInput::PadDevices` and `PadRouter`. SDL3 is selected through pkg-config or the Windows `SDL3_DIR` kit. Windows can also use XInput. A launcher with its own input source can supply `Sample` values directly.

Poll while the launcher is active and pass the samples to `router.update(window, devices.samples(), true)`. The window's `routePadButton(family, button)` handles positional presses and may return a Qt key code or zero. When handing off to a viewer, call `router.update(window, {}, false)` and `devices.releaseForPlayback()`. The next poll reacquires devices. One poller owns SDL gamepad event delivery while active.

### Signed launcher input

Pass the absolute companion path to `PadDevices devices(backend)` and use
`router.update(window, samples, enabled, devices.action())`. Read the samples
first so a failed poll can switch back to the bundled provider. Use the
default constructor for recovery tools that must start without a companion.

The companion resolves `client.launcher-input` through the
[SDK module store](../../modules/README.md). A native publisher controls
gamepad enumeration, family detection, stick thresholds and action mapping
through [launcher-input/1](launcher_input.h). The GUI owns focus, button edge
suppression, playback handoff, and key delivery. Never load a library path
from QML. Pin only a trusted native publisher in `STREAMING_MODULES`.
Missing, unverifiable, incompatible and failed providers fall back to built-in
controls. Restart the launcher to apply an update or rollback.

Build the standalone library with the target launcher's Qt and SDL3 toolchain.
For Windows pass the same `SDL3_DIR` used for the launcher. For Linux, from
the SDK root, run the following with a fresh output directory.

```sh
project="$PWD/client/qt/launcher_input.pro"
mkdir launcher-input-build
(cd launcher-input-build && qmake6 "$project" && make)
python3 -B client/qt/tests/test-launcher-input.py /absolute/path/to/tsuki
```

Use `modules/publish.py` with the resulting `libstreaming_launcher_input.so`,
module ID `client.launcher-input`, contract `launcher-input/1`, the exact target
reported by `modules list` and a version newer than the bundled version and
all previous releases. The test builds its own private feed and exercises
remapping, rollback, handoff, corruption and failed provider recovery.
