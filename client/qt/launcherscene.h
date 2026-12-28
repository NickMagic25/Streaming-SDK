#pragma once
#include "launchermodule.h"
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QResource>
#include <QUrl>
#include <QJsonArray>
#include <QProcess>
#include <QVariantMap>

namespace StreamingQt {
// launcher-ui/1 is a trusted *application package* slot. A repository, a
// preference or a CLI URL must never be able to select executable QML.
struct LauncherUi {
  QUrl scene;
  QString id;
  QVariantMap layout;
};

// Both modes require ordinary User privileges and no extra worker grants.
inline bool defaultLauncherPrivileges(const QJsonValue &value) {
  if (value.isUndefined()) return true;
  if (!value.isObject()) return false;
  const QJsonObject defaults{{"level", "user"}, {"required", QJsonArray{}}, {"optional", QJsonArray{}}};
  const auto request = value.toObject();
  for (auto it = request.begin(); it != request.end(); ++it)
    if (defaults.value(it.key()) != it.value()) return false;
  return true;
}

// Only numeric choices from a fixed vocabulary cross the display boundary.
// Each navigation group must be a permutation, so Diagnostics stays reachable.
inline QVariantMap launcherLayout(const QByteArray &data) {
  if (data.size() != 40 || !data.startsWith("M7UI1")) return {};
  int offset = 5;
  auto order = [&](QList<int> allowed) {
    QVariantList result;
    while (!allowed.isEmpty()) {
      const int value = data.at(offset++);
      if (!allowed.removeOne(value)) return QVariantList{};
      result.append(value);
    }
    return result;
  };
  const auto sections = order({0, 1, 2});
  const auto attached = order({0, 1, 2});
  const auto detached = order({0, 2});
  const auto categories = order({0, 1, 2, 3, 4, 5, 6, 7, 8});
  if (sections.isEmpty() || attached.isEmpty() || detached.isEmpty() || categories.isEmpty())
    return {};
  QVariantList modes;
  for (; offset < data.size(); ++offset) {
    const auto mode = static_cast<unsigned char>(data.at(offset));
    if (mode > 2) return {};
    modes.append(int(mode));
  }
  return {{"sections", sections}, {"attached", attached}, {"detached", detached},
          {"categories", categories}, {"modes", modes}};
}

inline QVariantMap requestLauncherLayout(const QString &program) {
  QProcess backend;
  backend.setProcessChannelMode(QProcess::ForwardedErrorChannel);
  backend.start(program, {"plugins", "launcher-layout"});
  const QByteArray request("launcher-ui/1\n");
  if (!backend.waitForStarted(2000) || backend.write(request) != request.size()) return {};
  backend.closeWriteChannel();
  if (!backend.waitForFinished(8000) || backend.exitStatus() != QProcess::NormalExit ||
      backend.exitCode() != 0 || backend.bytesAvailable() != 40)
    return {};
  return launcherLayout(backend.read(40));
}

// Accept a trusted package directory and an optional companion executable.
// Without an absolute companion path only the bundled scene is eligible.
inline LauncherUi loadLauncherUi(const QDir &directory, const QString &backend = {}, bool isolated = false) {
  if (!directory.isAbsolute()) return {};
  QFile binding(directory.filePath("launcher-ui.json"));
  if (!binding.open(QIODevice::ReadOnly)) return {};
  const auto bytes = binding.read(4097);
  if (bytes.size() > 4096) return {};
  const auto descriptor = QJsonDocument::fromJson(bytes).object();
  const auto id = descriptor.value("id").toString();
  const auto name = descriptor.value("name").toString();
  static const QRegularExpression allowed(QStringLiteral(R"(\Acore\.launcher-ui(?:\.[a-z][a-z0-9-]*)*\z)"));
  if (descriptor.value("contract").toString() != "launcher-ui/1" ||
      !defaultLauncherPrivileges(descriptor.value("privileges")) ||
      id.size() > 64 || !allowed.match(id).hasMatch() ||
      name.trimmed().isEmpty() || name.toUtf8().size() > 128) return {};
  for (auto ch : name) if (ch.category() == QChar::Other_Control) return {};
  if (isolated) {
    // Never register external resources in SDK mode. An alternate UI must
    // first have an isolated implementation of its display contract.
    if (id != "core.launcher-ui" || !QFile::exists(":/Main.qml")) return {};
    const auto layout = requestLauncherLayout(backend);
    if (layout.isEmpty()) {
      qCritical("The isolated launcher worker did not supply a valid layout.");
      return {};
    }
    qInfo().noquote() << "[launcher] isolated" << id << "(launcher-ui/1)";
    return {QUrl(QStringLiteral("qrc:/Main.qml")), id, layout};
  }
  const auto bundled = directory.filePath(id + ".rcc");
  auto load = [](const QString &path) {
    if (!QResource::registerResource(path)) return false;
    if (QFile::exists(":/Main.qml")) return true;
    QResource::unregisterResource(path);
    return false;
  };
  if (!QFileInfo(bundled).isFile()) return {};
  const auto selected = selectedLauncherModule(backend, id);
  if ((selected.isEmpty() || !load(selected)) && !load(bundled)) return {};
  qInfo().noquote() << "[launcher] loaded" << id << "(launcher-ui/1)";
  return {QUrl(QStringLiteral("qrc:/Main.qml")), id, {}};
}
} // namespace StreamingQt
