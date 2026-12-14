#pragma once

#include "camera.h"
#include "firmware.h"
#include <QFileSystemWatcher>
#include <QFutureWatcher>
#include <QTimer>
#include <QProcess>

class Backend : public QObject {
    Q_OBJECT
    Q_PROPERTY(QVariantMap controls READ controls NOTIFY changed)
    Q_PROPERTY(QVariantMap details READ details NOTIFY changed)
    Q_PROPERTY(QVariantMap firmwareUpdate READ firmwareUpdate NOTIFY changed)
    Q_PROPERTY(bool readingDetails READ readingDetails NOTIFY changed)
    Q_PROPERTY(QString video READ video NOTIFY cameraChanged)
    Q_PROPERTY(QString hid READ hid NOTIFY cameraChanged)
    Q_PROPERTY(QString error READ error NOTIFY changed)
    Q_PROPERTY(QString message READ message NOTIFY changed)
    Q_PROPERTY(bool busy READ busy NOTIFY changed)
    Q_PROPERTY(bool cropPending READ cropPending NOTIFY changed)
    Q_PROPERTY(bool needsAccess READ needsAccess NOTIFY changed)
    Q_PROPERTY(bool online READ online NOTIFY changed)
    Q_PROPERTY(bool demo READ isDemo CONSTANT)
    Q_PROPERTY(bool canUndo READ canUndo NOTIFY changed)
    Q_PROPERTY(bool canRedo READ canRedo NOTIFY changed)
    Q_PROPERTY(QVariantList matches READ matches NOTIFY changed)
    Q_PROPERTY(QStringList presets READ presets NOTIFY changed)

public:
    explicit Backend(bool demo = false, const QString &config = {}, QObject *parent = nullptr);
    ~Backend() override;
    QVariantMap controls() const;
    QVariantMap details() const { return deviceInfo.toVariantMap(); }
    bool readingDetails() const { return inspecting; }
    Q_INVOKABLE void readDetails();
    Q_INVOKABLE void checkFirmware();
    QVariantMap firmwareUpdate() const;
    Q_INVOKABLE void setMicrophone(const QString &key, int value);
    bool needsAccess() const;
    bool authorizing() const { return authorization.state() != QProcess::NotRunning; }
    Q_INVOKABLE void requestAccess();
    QString video() const { return device.video; }
    Device camera() const { return device; }
    QString hid() const { return device.hid; }
    QString error() const { return lastError; }
    QString message() const { return lastMessage; }
    bool busy() const { return working; }
    bool cropPending() const { return editing() && request.contains("crop"); }
    bool online() const { return !state.isEmpty(); }
    bool isDemo() const { return simulation; }
    bool canUndo() const { return !past.isEmpty() && online() && !busy(); }
    bool canRedo() const { return !future.isEmpty() && online() && !busy(); }
    QVariantList matches() const;
    QStringList presets() const { return names; }

    Q_INVOKABLE void refresh();
    Q_INVOKABLE void setValue(const QString &key, double number);
    Q_INVOKABLE void setAuto(const QString &key, bool automatic);
    Q_INVOKABLE void place(const QString &key, double x, double y);
    Q_INVOKABLE void setTone(int index, const QString &channel, int value);
    Q_INVOKABLE void undo();
    Q_INVOKABLE void redo();
    Q_INVOKABLE void save(int slot, const QString &name, bool overwrite);
    Q_INVOKABLE void recall(int slot);

signals:
    void cameraChanged();
    void unplugged();
    void changed();

private:
    void scan(bool force);
    void inspect(const QString &key = {}, int value = -1);
    bool editing() const { return working && !action && request.size() == 1; }
    void edit(const QString &key, const QJsonObject &patch);
    void submit(const QJsonObject &patch, int history = 0);
    void finish();
    void readNames();
    QString file(int slot) const;
    struct Edit { QJsonObject before, after; };
    QList<Edit> past, future;
    Device device;
    QString lastError, lastMessage, config;
    QJsonObject saved[3];
    QStringList names{"", "", ""};
    QJsonObject state, request, queued;
    QProcess authorization;
    int action = 0;
    bool simulation, working = false, pendingScan = false, hadCamera = false;
    QFileSystemWatcher watcher;
    QTimer debounce;
    QFutureWatcher<Result> task;
    QFutureWatcher<QJsonObject> detailTask;
    QJsonObject deviceInfo;
    FirmwareCheck firmware;
    Device inspected;
    bool inspecting = false;
};
