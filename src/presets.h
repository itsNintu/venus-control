#pragma once
#include <QCoreApplication>
#include <QJsonObject>

class Presets {
    Q_DECLARE_TR_FUNCTIONS(Presets)
public:
    static QString path(const QString &serial, int slot, const QString &base = {});
    static QJsonObject read(const QString &file, QString &error);
    static QString save(const QString &file, const QString &name, const QJsonObject &state, bool overwrite);
};
