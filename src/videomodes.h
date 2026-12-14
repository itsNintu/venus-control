#pragma once

#include "device.h"
#include <QCoreApplication>
#include <QJsonObject>
#include <functional>

// A USB capture mode. The V4L2 interval is seconds per frame, including for
// rates which cannot be expressed as an integer number of frames per second.
struct VideoMode {
    unsigned width = 0, height = 0, format = 0, numerator = 0, denominator = 0;
    double fps() const { return numerator ? double(denominator) / numerator : 0; }
    QString id() const;
    QString fourcc() const;
    QJsonObject json() const;
};

struct VideoModes {
    Q_DECLARE_TR_FUNCTIONS(VideoModes)
public:
    VideoMode current;
    QList<VideoMode> choices;
    QString error;
    bool busy = false;
    QList<VideoMode> variants{};
    QStringList formats(const QString &id) const;
    QJsonObject json() const;
    static VideoModes run(const Device &camera, const QString &requested = {});
    static VideoModes demo(const QString &requested = {}, const VideoMode &current = {});
    using Ioctl = std::function<int(unsigned long, void *)>;
    static VideoModes negotiate(const Ioctl &call, const QString &requested);
};
