#pragma once

#include <QString>
#include <QList>

struct Device {
    QString hid;
    QString video;
    QString serial;
    QString model;
    static QList<Device> discover(const QString &sys = "/sys/class");
    bool operator==(const Device &other) const {
        return hid == other.hid && video == other.video && serial == other.serial && model == other.model;
    }
};
