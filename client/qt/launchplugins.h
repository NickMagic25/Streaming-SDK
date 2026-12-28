#pragma once
#include <QLockFile>
#include <QVariantMap>
#include <memory>

// Read-only runtime facts shared by every linked launch adapter.
// Recomputed from the configured client, never supplied by the scene.
struct LaunchContext {
  bool hosted = false;
};

// The package selects the trusted launcher adapter alongside its backend.
#if !defined(TSUKI_NO_LAUNCH_PLUGIN) && __has_include("plugins/multiseat.h")
#include "plugins/multiseat.h"
using LaunchPlugin = Multiseat;
inline constexpr bool acceptsLaunchRows = true;
#else
inline constexpr bool acceptsLaunchRows = false;
struct LaunchPlugin {
  template <class Rows, class Split> bool parse(Rows &, Split) { return true; }
  template <class Library> QVariantMap options(LaunchContext, const Library &) const {
    return {};
  }
  template <class Library> bool setPreference(LaunchContext, const Library &, bool) const {
    return false;
  }
  bool acceptsQuit(LaunchContext, const QStringList &) const { return false; }
  bool prepare(LaunchContext context, const QString &, const QStringList &, bool &,
               std::unique_ptr<QLockFile> &) const {
    return !context.hosted;
  }
};
#endif
