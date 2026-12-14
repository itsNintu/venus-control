#include "presets.h"
#include "controls.h"

#include <QCryptographicHash>
#include <QDir>
#include <QFile>
#include <QJsonDocument>
#include <QSaveFile>
#include <QStandardPaths>

QString Presets::path(const QString &serial, int slot, const QString &base) {
    auto root = base.isEmpty() ? QStandardPaths::writableLocation(QStandardPaths::AppConfigLocation) : base;
    auto id = QCryptographicHash::hash(serial.toUtf8(), QCryptographicHash::Sha256).toHex().left(16);
    return root + "/presets/" + QString::fromLatin1(id) + "/" + QString::number(slot) + ".json";
}

QJsonObject Presets::read(const QString &file, QString &error) {
    QFile input(file);
    if (!input.open(QIODevice::ReadOnly)) {
        error = input.errorString();
        return {};
    }
    auto doc = QJsonDocument::fromJson(input.read(65537)).object();
    if (input.size() > 65536 || doc["version"].toInt() != 1 || doc["settings"].toObject().isEmpty()
        || doc["name"].toString().trimmed().isEmpty() || doc["name"].toString().size() > 36) {
        error = tr("Invalid preset file.");
        return {};
    }
    error.clear();
    return doc;
}

QString Presets::save(const QString &file, const QString &name, const QJsonObject &state, bool overwrite) {
    if (!overwrite && QFile::exists(file))
        return tr("This slot is already in use.");
    if (name.trimmed().isEmpty() || name.size() > 36 || state.isEmpty())
        return tr("Choose a preset name up to 36 characters long.");
    auto settings = Controls::snapshot(state);
    for (const auto &key : state.keys())
        if (state[key].toObject()["enable"].toInt() != 1)
            settings.remove(key);
    if (state["face"].toObject()["cur"].toInt() == 1)
        settings.remove("spot");
    if (!QDir().mkpath(QFileInfo(file).absolutePath()))
        return tr("Could not create the preset folder.");
    QSaveFile output(file);
    output.setDirectWriteFallback(false);
    QJsonDocument doc(QJsonObject{{"version", 1}, {"name", name.trimmed()}, {"settings", settings}});
    auto data = doc.toJson(QJsonDocument::Indented);
    if (!output.open(QIODevice::WriteOnly) || output.write(data) != data.size() || !output.commit())
        return output.errorString();
    return {};
}
