#pragma once
#include <QProcess>
#include <QSettings>

inline constexpr auto coreSandboxKey = "launcher/v1/sandboxCorePlugins";

// Require an explicit opt-out. Missing, malformed and pre-worker settings
// must all keep the SDK's default User workers.
inline bool savedCoreSandbox(const QSettings &settings) {
#if defined(Q_OS_LINUX) || defined(Q_OS_WIN)
  return settings.value(coreSandboxKey, true).toString() != "false";
#else
  Q_UNUSED(settings);
  return false;
#endif
}

inline bool coreWorkerIsolation = true;
inline bool coreSandboxActive() { return coreWorkerIsolation; }

#ifdef Q_OS_LINUX
#include "../../plugins/native/plugin_guest.h"

inline bool localFilterWorkersReady = false;

// Never pass the namespace to unrelated children (including URL handlers).
// The viewer passes it on only to a worker for a locally installed filter.
inline int pluginGuestFd = -1;
inline bool pluginGuestRequested = false;
inline void configurePluginWorker(QProcess &process, bool stream) {
  auto env = QProcessEnvironment::systemEnvironment();
  env.remove("M7_PLUGIN_USERNS_FD");
  env.remove("M7_PLUGIN_GUEST_ADMIN");
  env.remove("M7_PLUGIN_GPU");
  int fd = -1;
  if (stream && localFilterWorkersReady) {
    const auto gpu = QSettings().value("launcher/v1/pluginGpu").toString();
    if (!gpu.isEmpty()) env.insert("M7_PLUGIN_GPU", gpu);
    if (pluginGuestRequested) {
      fd = pluginGuestFd;
      env.insert("M7_PLUGIN_GUEST_ADMIN", "on");
      env.insert("M7_PLUGIN_USERNS_FD", QString::number(fd));
    }
  }
  process.setProcessEnvironment(env);
  process.setChildProcessModifier([fd] {
    if (fd >= 3 && fcntl(fd, F_SETFD, 0) < 0) _exit(1);
  });
}
#endif

// Freeze the mode before starting Qt or any backend. The SDK confines each
// worker independently. Its Linux launcher needs Python and Bubblewrap.
inline bool initializePluginRuntime(bool smoke) {
  for (const char *key : {"M7_PLUGIN_SANDBOX", "M7_PLUGIN_GUEST_ADMIN",
                          "M7_PLUGIN_USERNS_FD", "M7_PLUGIN_GPU"})
    if (qEnvironmentVariableIsSet(key) && !qunsetenv(key)) return false;
  const QSettings settings;
  coreWorkerIsolation = savedCoreSandbox(settings);
  if (!qputenv("M7_CORE_SANDBOX", coreSandboxActive() ? "on" : "off")) return false;
  if (!coreSandboxActive())
    qWarning("Core plugin isolation disabled in Diagnostics. Core plugins have full client access.");
#ifdef Q_OS_LINUX
  if (!smoke && settings.value("launcher/v1/pluginGuestAdmin", false).toBool()) {
    pluginGuestRequested = true;
    pluginGuestFd = m7_guest_namespace();
    if (pluginGuestFd < 0) qWarning("Cannot create a guest administrator namespace for local filters");
  }
  localFilterWorkersReady = !smoke;
#else
  Q_UNUSED(smoke);
#endif
  return true;
}
