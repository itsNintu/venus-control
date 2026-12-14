#pragma once

#include "device.h"
#include <QCoreApplication>

class Hid {
    Q_DECLARE_TR_FUNCTIONS(Hid)
public:
    Hid() = default;
    ~Hid();
    Hid(const Hid &) = delete;
    Hid &operator=(const Hid &) = delete;

    bool open(const Device &device);
    bool send(const QByteArray &data);
    QByteArray receive(int timeoutMs);
    QString error;
private:
    int fd = -1;
};
