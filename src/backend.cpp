#include "backend.h"
#include "microphone.h"
#include "presets.h"

#include <QFile>
#include <QtConcurrent/QtConcurrentRun>
#include <cmath>
#include <QDir>
#include <unistd.h>

Backend::Backend(bool demo, const QString &config, QObject *parent)
    : QObject(parent), config(config), simulation(demo) {
    connect(&task, &QFutureWatcher<Result>::finished, this, &Backend::finish);
    connect(&firmware, &FirmwareCheck::changed, this, &Backend::changed);
    connect(&detailTask, &QFutureWatcher<QJsonObject>::finished, this, [this] {
        inspecting = false;
        if (inspected == device)
            deviceInfo = detailTask.result();
        else if (deviceInfo.isEmpty() && !device.video.isEmpty())
            readDetails();
        emit changed();
    });
    connect(&authorization, &QProcess::finished, this, [this](int code, QProcess::ExitStatus status) {
        working = false;
        if (code == 0 && status == QProcess::NormalExit) {
            refresh();
        } else {
            lastError = tr("USB access was not granted.");
            emit changed();
        }
    });
    connect(&authorization, &QProcess::errorOccurred, this, [this](QProcess::ProcessError e) {
        if (e != QProcess::FailedToStart)
            return;
        working = false;
        lastError = tr("Cannot start the system authentication prompt.");
        emit changed();
    });
    if (!demo) {
        debounce.setSingleShot(true);
        debounce.setInterval(300);
        watcher.addPath("/dev");
        if (QFile::exists("/dev/input/by-id"))
            watcher.addPath("/dev/input/by-id");
        connect(&watcher, &QFileSystemWatcher::directoryChanged, this, [this] { debounce.start(); });
        connect(&debounce, &QTimer::timeout, this, [this] { scan(false); });
    }
    refresh();
}

Backend::~Backend() {
    // A queued USB write must finish and release the device before exit.
    authorization.disconnect(this);
    task.waitForFinished();
    detailTask.waitForFinished();
}

void Backend::readDetails() {
    if (!inspecting && (simulation || !device.video.isEmpty()))
        inspect();
}

void Backend::checkFirmware() {
    if (simulation || !device.video.isEmpty())
        firmware.start(simulation);
}

QVariantMap Backend::firmwareUpdate() const {
    return firmware.listing().compare(deviceInfo["firmware"].toString()).toVariantMap();
}

void Backend::setMicrophone(const QString &key, int value) {
    const auto mic = deviceInfo.value("microphone").toObject();
    if (inspecting || !Microphone::accepts(key, value) || !mic[key + "Writable"].toBool())
        return;
    inspect(key, value);
}

void Backend::inspect(const QString &key, int value) {
    inspected = device;
    inspecting = true;
    if (!key.isEmpty()) {
        // Optimistic display until the sound card confirms this one edit.
        auto mic = deviceInfo.value("microphone").toObject();
        mic[key] = key == "mute" ? QJsonValue(bool(value)) : QJsonValue(value);
        deviceInfo["microphone"] = mic;
    }
    emit changed();
    detailTask.setFuture(QtConcurrent::run([camera = inspected, previous = deviceInfo, key, value, demo = simulation] {
        // A mixer edit must neither query HID nor touch the imaging history.
        auto info = key.isEmpty() ? (demo ? Camera::demoDetails() : Camera::details(camera)) : previous;
        info["microphone"] = demo ? Microphone::demo(previous["microphone"].toObject(), key, value)
                                  : Microphone::run(camera, key, value);
        return info;
    }));
}

bool Backend::needsAccess() const {
    return !simulation && !working && !online() && !device.hid.isEmpty()
        && ::access(QFile::encodeName(device.hid), R_OK | W_OK) < 0 && errno == EACCES;
}

void Backend::requestAccess() {
    if (!needsAccess() || !Device::discover().contains(device))
        return;
    // The stable link disappears on removal. A recycled hidraw number could
    // otherwise refer to an unrelated device while authentication is pending.
    QDir links("/dev/input/by-id");
    for (const QString &entry : links.entryList({"usb-*-if04-hidraw"}, QDir::System | QDir::Files)) {
        const QString link = links.filePath(entry);
        if (QFileInfo(link).canonicalFilePath() != device.hid)
            continue;
        working = true;
        lastError.clear();
        authorization.start("/usr/bin/pkexec", {"/usr/bin/setfacl", "-m", "u:" + QString::number(getuid()) + ":rw", link});
        emit changed();
        return;
    }
    lastError = tr("No stable control link. Install the Venus udev rule and reconnect.");
    emit changed();
}

QVariantMap Backend::controls() const {
    // Show the most recent gesture while the camera is still verifying a
    // previous one. Presets and undo always use the confirmed state instead.
    auto display = state;
    if (editing()) {
        const auto &patch = queued.isEmpty() ? request : queued;
        const auto key = patch.constBegin().key();
        auto record = state.value(key).toObject();
        const auto target = patch.value(key).toObject();
        for (auto field : {"cur", "isAuto", "cx", "cy"})
            if (record.contains(field) && target.contains(field))
                record[field] = target.value(field);
        display[key] = record;
    }
    return display.toVariantMap();
}

void Backend::refresh() {
    scan(true);
}

void Backend::scan(bool force) {
    if (working) {
        pendingScan = true;
        return;
    }
    QList<Device> devices;
    if (simulation)
        devices.append(Device{{}, {}, "example", "Demo"});
    else
        devices = Device::discover();
    // Keep a manually opened diagnostic window usable while waiting for
    // its first device. A failed HID read is not a physical removal.
    const bool removed = hadCamera && devices.isEmpty();
    hadCamera = !simulation && !devices.isEmpty();
    const auto next = devices.size() == 1 ? devices.first() : Device{};
    bool same = device == next;
    if (same && !force && online())
        return;
    if (!same) {
        device = next;
        state = {};
        deviceInfo = {};
        firmware.reset();
        past.clear();
        future.clear();
        emit cameraChanged();
    }
    readNames();
    if (devices.size() != 1) {
        lastError = devices.isEmpty() ? tr("Connect a VenusLiv Air with a USB data cable.")
                                      : tr("Connect one VenusLiv Air at a time.");
        lastMessage.clear();
        emit changed();
        if (removed)
            emit unplugged();
        return;
    }
    submit({});
}

void Backend::submit(const QJsonObject &patch, int history) {
    if (working || (!patch.isEmpty() && state.isEmpty()))
        return;
    request = patch;
    action = history;
    working = true;
    lastError.clear();
    lastMessage.clear();
    emit changed();
    task.setFuture(QtConcurrent::run([camera = device, current = state, patch, demo = simulation] {
        return demo ? Camera::demo(current, patch) : Camera::run(camera, current, patch);
    }));
}

void Backend::finish() {
    const Result result = task.result();
    auto before = Controls::snapshot(state);
    state = result.state;
    working = false;
    lastError = result.error;
    if (!request.isEmpty() && !state.isEmpty()) {
        auto after = Controls::snapshot(state);
        QStringList keys;
        for (const auto &key : Controls::affected(request)) {
            if ((before.value(key) != after.value(key) || (key == "shutter" && request.contains("flicker")))
                && before.contains(key) && after.contains(key)) {
                if (key == "spot" && !request.contains(key))
                    continue;
                keys << key;
            }
        }
        if (action == -1 && lastError.isEmpty())
            future.append(past.takeLast());
        else if (action == 1 && lastError.isEmpty())
            past.append(future.takeLast());
        else if (!keys.isEmpty()) {
            past.append({Controls::subset(before, keys), Controls::subset(after, keys)});
            if (past.size() > 80)
                past.removeFirst();
            future.clear();
        }
        if (lastError.isEmpty())
            lastMessage = simulation ? tr("Demo updated") : tr("Confirmed by camera");
    } else if (!state.isEmpty()) {
        if (state["face"].toObject()["cur"].toInt() == 1)
            before.remove("spot");
        if (!before.isEmpty() && !Controls::mismatches(state, before).isEmpty()) {
            future.clear();
            past.clear();
        }
        lastMessage = simulation ? tr("Demo mode") : tr("Settings read from camera");
    }
    if (result.uncertain)
        lastError = tr("Change unverified. Refresh to check the camera. %1").arg(result.error);
    if (!queued.isEmpty()) {
        auto more = queued;
        queued = {};
        if (!pendingScan && lastError.isEmpty() && online()) {
            submit(more);
            return;
        }
    }
    if (pendingScan) {
        pendingScan = false;
        scan(false);
    }
    emit changed();
}

void Backend::edit(const QString &key, const QJsonObject &patch) {
    // Keep at most one follow-up for the same control. Older targets would
    // make a fast sequence of drags play back after the pointer had stopped.
    if (editing() && request.contains(key)) {
        if (patch == (queued.isEmpty() ? request : queued))
            return;
        queued = patch == request ? QJsonObject{} : patch;
        emit changed();
        return;
    }
    submit(patch);
}

void Backend::setValue(const QString &key, double number) {
    if (!state.contains(key) || !std::isfinite(number))
        return;
    auto automatic = state[key].toObject()["isAuto"].toInt(2);
    edit(key, Controls::change(state, key, number, automatic == 0 ? 1 : -1));
}

void Backend::setAuto(const QString &key, bool automatic) {
    if (state.contains(key))
        submit(Controls::change(state, key, state[key].toObject()["cur"].toDouble(), automatic ? 0 : 1));
}

void Backend::place(const QString &key, double x, double y) {
    if (!state.contains(key) || (key != "spot" && key != "crop") || !std::isfinite(x) || !std::isfinite(y))
        return;
    const auto patch = Controls::position(state, key, x, y);
    if (key == "crop") {
        const auto crop = state.value(key).toObject();
        const auto target = patch.value(key).toObject();
        if (!working && crop.value("cx") == target.value("cx") && crop.value("cy") == target.value("cy"))
            return;
        edit(key, patch);
    } else {
        submit(patch);
    }
}

void Backend::setTone(int index, const QString &channel, int value) {
    if (state.contains("tone"))
        submit(Controls::tone(state, index, channel, value));
}

void Backend::undo() {
    if (canUndo())
        submit(past.last().before, -1);
}

void Backend::redo() {
    if (canRedo())
        submit(future.last().after, 1);
}

QString Backend::file(int slot) const {
    return Presets::path(device.serial, slot, config);
}

QVariantList Backend::matches() const {
    // Compare confirmed settings. Automatic measurements and tracking can
    // change while a preset is active, just as they can during readback.
    QVariantList result;
    for (const auto &preset : saved)
        result << (online() && !preset.isEmpty() && Controls::mismatches(state, preset).isEmpty());
    return result;
}

void Backend::readNames() {
    for (int slot = 1; slot <= 3; ++slot) {
        QString error;
        auto data = Presets::read(file(slot), error);
        saved[slot - 1] = data["settings"].toObject();
        names[slot - 1] = QFile::exists(file(slot)) && !error.isEmpty()
            ? tr("Unreadable preset") : data["name"].toString();
    }
}

void Backend::save(int slot, const QString &name, bool overwrite) {
    if (!online() || working || slot < 1 || slot > 3)
        return;
    lastError = Presets::save(file(slot), name, state, overwrite);
    if (lastError.isEmpty()) {
        readNames();
        lastMessage = tr("Preset saved locally");
    }
    emit changed();
}

void Backend::recall(int slot) {
    if (!online() || working || slot < 1 || slot > 3 || names.at(slot - 1).isEmpty())
        return;
    auto patch = Presets::read(file(slot), lastError)["settings"].toObject();
    if (lastError.isEmpty())
        submit(patch);
    else
        emit changed();
}
