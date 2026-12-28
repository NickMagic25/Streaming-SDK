#pragma once
#include <QCryptographicHash>
#include <QDir>
#include <QLockFile>
#include <QRegularExpression>
#include <QSettings>
#include <QStandardPaths>
#include <QVariantMap>
#include <memory>

// The linked provider supplies the authenticated library row. Markers
// prevent unintended automatic launches and never grant access.
class Multiseat {
  QString state, isolatedGame, generation;
  uint port = 0;
  // Only suppress automatic Play in a second launcher. Explicit actions still
  // go through the host's atomic reservation and ownership checks.
  std::unique_ptr<QLockFile> viewerMarker(const QString &identity,
                                          bool isolated) const {
    const auto base =
        QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (base.isEmpty() || !QDir().mkpath(base))
      return {};
    const auto key =
        QCryptographicHash::hash(identity.toUtf8(), QCryptographicHash::Sha256)
            .toHex();
    auto file = std::make_unique<QLockFile>(
        base + "/viewer-" + QString::fromLatin1(key) +
        (isolated ? "-isolated.lock" : "-console.lock"));
    file->setStaleLockTime(0);
    return file->tryLock() ? std::move(file) : nullptr;
  }

public:
  template <class Rows, class Split> bool parse(Rows &lines, Split fields) {
    if (!lines.isEmpty() && lines.first().startsWith("multiseat ")) {
      const auto row = fields(lines.takeFirst());
      if (row.size() == 5 && row[1] == "local" && row[3].toUInt() &&
          QByteArray::number(row[3].toUInt()) == row[3] && row[4].size() == 32 &&
          QByteArray::fromHex(row[4]).toHex() == row[4]) {
        isolatedGame = QString::fromLatin1(row[3]);
        generation = QString::fromLatin1(row[4]);
      } else if (row.size() != 3)
        return false;
      const auto port = row[2].toUInt();
      const auto state = QString::fromLatin1(row[1]);
      const bool configured = QStringList{"ready", "unpaired", "conflict",
                                          "offline", "incompatible"}
                                  .contains(state);
      if (QByteArray::number(port) != row[2] ||
          (configured ? (port < 1029 || port > 65514)
                      : (port || !QStringList{"disabled", "unavailable",
                                              "unsupported", "isolated", "local", "console-only"}
                                      .contains(state))))
        return false;
      this->state = state;
      this->port = port;
    }
    return true;
  }

  template <class Library> QVariantMap options(LaunchContext context, const Library &library) const {
    if (library.identity.isEmpty())
      return {};
    // The hosted menu has one possible desktop and no persistent default.
    if (context.hosted)
      return {{"state", state}};
    const bool viewingElsewhere =
        !state.isEmpty() && (!viewerMarker(library.identity, false) ||
                             !viewerMarker(library.identity, true));
    return {{"state", state},
            {"isolatedGame", isolatedGame}, {"generation", generation},
            {"port", port},
            {"viewingElsewhere", viewingElsewhere},
            {"always",
             QSettings().value(library.key("alwaysIsolated"), false).toBool()}};
  }
  template <class Library>
  bool setPreference(LaunchContext context, const Library &library, bool value) const {
    if (context.hosted || library.identity.isEmpty() || (value && state != "ready" && state != "local"))
      return false;
    QSettings settings;
    settings.setValue(library.key("alwaysIsolated"), value);
    settings.sync();
    return settings.status() == QSettings::NoError;
  }

  bool acceptsQuit(LaunchContext context, const QStringList &args) const {
    return !context.hosted && state == "local" && !isolatedGame.isEmpty() && !generation.isEmpty() &&
           args == QStringList{isolatedGame, "core.multiseat", generation};
  }

  bool prepare(LaunchContext context, const QString &identity, const QStringList &args, bool &useRun,
               std::unique_ptr<QLockFile> &marker) const {
    const auto seats = args.filter(QRegularExpression("^--seat="));
    const bool isolated =
        seats.size() == 1 &&
        (state == "local" ? seats.first() == "--seat=isolated"
                          : seats.first() == "--seat=isolated:" + QString::number(port));
    if (context.hosted && (state != "local" || !isolated))
      return false;
    if (!seats.isEmpty()) {
      const bool console =
          seats.size() == 1 && seats.first() == "--seat=console";
      if (isolated ? (state != "ready" && state != "local") : (!console || (!port && state != "local" && state != "console-only")))
        return false;
    }
    useRun = !isolated;
    if (!state.isEmpty())
      marker = viewerMarker(identity, isolated);
    return true;
  }
};
