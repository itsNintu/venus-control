#pragma once

#include "device.h"
#include <QCoreApplication>
#include <QJsonObject>
#include <functional>

// This is a mixer, never a PCM stream. Only the capture controls on the
// sound card belonging to this physical camera may be read or changed.
struct Microphone {
    Q_DECLARE_TR_FUNCTIONS(Microphone)
public:
    static QString node(const Device &camera, const QString &sys = "/sys/class");
    static bool accepts(const QString &key, int value);
    static QJsonObject run(const Device &camera, const QString &key = {}, int value = -1);
    static QJsonObject demo(QJsonObject previous = {}, const QString &key = {}, int value = -1);
    using Ioctl = std::function<int(unsigned long, void *)>;
    static QJsonObject transact(const Ioctl &call, const QString &key = {}, int value = -1);
};
