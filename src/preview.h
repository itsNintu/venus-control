#pragma once

#include "videomodes.h"
#include <QFutureWatcher>
#include <QQuickPaintedItem>
#include <QThread>
#include <QImage>
#include <atomic>

struct v4l2_pix_format;
class Backend;
QImage decodeFrame(const v4l2_pix_format &format, const uchar *data, size_t size);

class Capture final : public QThread {
    Q_OBJECT
public:
    explicit Capture(Device camera) : device(std::move(camera)) {}
    QString error;
    std::atomic_bool pending{false};
signals:
    void ready(QImage image);
private:
    Device device;
    void run() override;
};

class Preview : public QQuickPaintedItem {
    Q_OBJECT
    Q_PROPERTY(bool running READ running NOTIFY changed)
    Q_PROPERTY(bool live READ live NOTIFY changed)
    Q_PROPERTY(QString error READ error NOTIFY changed)
    Q_PROPERTY(QVariantMap videoModes READ videoModes NOTIFY modesChanged)
    Q_PROPERTY(bool configuring READ configuring NOTIFY modesChanged)
public:
    explicit Preview(Backend &backend);
    ~Preview() override;
    Q_INVOKABLE void start();
    Q_INVOKABLE void stop();
    Q_INVOKABLE void refreshModes();
    Q_INVOKABLE void setResolution(const QString &id);
    bool running() const { return resume || simulated || (capture && !capture->isInterruptionRequested()); }
    bool live() const { return !frame.isNull(); }
    QString error() const { return message; }
    QVariantMap videoModes() const { return modes.json().toVariantMap(); }
    bool configuring() const { return loading || !pendingMode.isEmpty(); }
    void paint(QPainter *painter) override;
signals:
    void changed();
    void modesChanged();
    void frameReady(const QImage &image);
private:
    void query(const QString &id);
    Device device, queried;
    VideoModes modes;
    QFutureWatcher<VideoModes> modeTask;
    QString pendingMode;
    bool demo, loading = false, resume = false;
    Capture *capture = nullptr;
    bool simulated = false;
    QImage frame;
    QString message;
};
