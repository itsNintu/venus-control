#pragma once

#include <QCoreApplication>
#include <QJsonArray>
#include <QJsonObject>

// Only the listed imaging commands are reachable from the UI, CLI or presets.
class Controls {
    Q_DECLARE_TR_FUNCTIONS(Controls)
public:
    static const QMap<QString, int> ids;
    static QJsonObject unpack(const QJsonArray &data);
    static QJsonObject snapshot(const QJsonObject &state);
    static QJsonObject change(const QJsonObject &state, const QString &key, double value, int automatic = -1);
    static QJsonObject position(const QJsonObject &state, const QString &key, double x, double y);
    static QJsonObject tone(const QJsonObject &state, int index, const QString &channel, int value);
    static QJsonArray commands(const QJsonObject &state, const QJsonObject &patch, QString &error);
    static QStringList affected(const QJsonObject &patch);
    static QStringList mismatches(const QJsonObject &state, const QJsonObject &patch);
    static QJsonObject subset(const QJsonObject &state, const QStringList &keys);
};
