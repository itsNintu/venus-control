#include "camera.h"
#include "firmware.h"
#include "protocol.h"

#include <QDeadlineTimer>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QRandomGenerator>
#include <QRegularExpression>
#include <QThread>

namespace {
int randomId() { return QRandomGenerator::global()->bounded(1, 1000000000); }
}

bool Camera::send(int type, int id, const QJsonArray &objects) {
    auto reports = Protocol::encode(type, id, objects, randomId());
    if (reports.isEmpty()) {
        error = tr("Invalid camera request");
        return false;
    }
    for (const auto &report : reports) {
        if (!channel.send(report)) {
            error = channel.error;
            return false;
        }
    }
    return true;
}

QJsonObject Camera::read(const QStringList &keys) {
    QJsonArray request;
    for (const auto &key : keys)
        request.append(QJsonObject{{"cmd", Controls::ids[key]}});
    const auto settings = Controls::subset(Controls::unpack(query(request)), keys);
    if (settings.isEmpty() && error.isEmpty())
        error = tr("No compatible controls in camera response.");
    return settings;
}

QJsonArray Camera::query(const QJsonArray &request) {
    int id = randomId();
    if (!send(Protocol::Get, id, request))
        return {};
    Protocol::Decoder decoder(id);
    QDeadlineTimer timer(1800);
    while (!timer.hasExpired()) {
        auto report = channel.receive(int(qMax(1LL, timer.remainingTime())));
        if (!channel.error.isEmpty()) {
            error = channel.error;
            return {};
        }
        auto data = decoder.feed(report);
        if (!data.isEmpty())
            return data;
    }
    error = tr("Camera timed out. Check the USB connection and refresh.");
    return {};
}

QJsonObject Camera::describe(const QJsonArray &data) {
    // Device info can also contain Wi-Fi credentials and a serial number.
    // Only release the validated firmware string, fixed labels and profile
    // names. No raw device-info object reaches any UI, file, CLI or preset.
    QJsonObject result;
    QStringList unavailable;
    QJsonArray profiles;
    static const QRegularExpression label("^[\\p{L}\\p{N} ._-]{1,40}$");
    const QMap<int, QString> names{
        {20, tr("Mount orientation")}, {561, tr("Face auto exposure")}, {562, tr("Focus mode")},
        {568, tr("HDR")}, {575, tr("In-camera gain")}, {576, tr("Reverb")}, {581, tr("HDR")},
        {583, tr("Audio source")}, {586, tr("Auto framing")}, {587, tr("Gestures")},
        {588, tr("Pan and tilt")}, {589, tr("Skin saturation")}
    };
    QStringList supported;
    for (const auto &entry : data) {
        const auto row = entry.toObject();
        const int cmd = row["cmd"].toInt(-1);
        if (cmd == 17 && row["enable"].toInt() == 1) {
            const auto text = row["swVer"].toString();
            if (FirmwareCheck::validVersion(text))
                result["firmware"] = text;
        } else if ((cmd == 584 || cmd == 590) && row["enable"].toInt() == 1) {
            for (const auto &profile : row["templateList"].toArray()) {
                const auto text = profile.toObject()["name"].toString().trimmed();
                if (profiles.size() < 12 && label.match(text).hasMatch() && !profiles.contains(text))
                    profiles.append(text);
            }
        } else if (names.contains(cmd)) {
            const auto name = names[cmd];
            const int enable = row["enable"].toInt(-1);
            const int cur = row["cur"].toInt(-1);
            const bool toggle = cmd == 561 || cmd == 568 || cmd == 576;
            if (enable == 0 || enable == 98 || (toggle && cur == 2)) {
                if (!unavailable.contains(name))
                    unavailable.append(name);
            } else if (enable == 1 || (toggle && (cur == 0 || cur == 1))) {
                supported.append(name);
            }
        }
    }
    // Some firmware has both an HDR switch and an HDR mode list.
    for (const auto &name : supported)
        unavailable.removeAll(name);
    result["unavailable"] = QJsonArray::fromStringList(unavailable);
    result["profiles"] = profiles;
    return result;
}

QJsonObject Camera::details(const Device &device) {
    Camera session;
    QJsonObject info;
    if (session.channel.open(device)) {
        QJsonArray request;
        for (int cmd : {17, 20, 561, 562, 568, 575, 576, 581, 583, 586, 587, 588, 589, 584, 590})
            request.append(QJsonObject{{"cmd", cmd}});
        info = describe(session.query(request));
    } else {
        session.error = session.channel.error;
    }
    if (!session.error.isEmpty())
        info["error"] = session.error;
    QFile speed("/sys/class/video4linux/" + QFileInfo(device.video).fileName() + "/device/../speed");
    if (speed.open(QIODevice::ReadOnly)) {
        const int mbps = speed.read(12).trimmed().toInt();
        if (mbps > 0 && mbps <= 100000)
            info["mbps"] = mbps;
    }
    return info;
}

QJsonObject Camera::demoDetails() {
    return {{"firmware", "3.2.8.05"}, {"mbps", 5000}, {"profiles", QJsonArray{"Cool"}},
            {"unavailable", QJsonArray{tr("HDR"), tr("Auto framing"), tr("Gestures"), tr("Pan and tilt")}}};
}

Result Camera::zoomInfo(const Device &device) {
    Camera session;
    if (!session.channel.open(device))
        return {{}, session.channel.error};
    auto zoom = session.read({"zoom"});
    return {zoom, session.error};
}

Result Camera::run(const Device &device, const QJsonObject &state, const QJsonObject &patch) {
    Camera session;
    if (!session.channel.open(device))
        return {{}, session.channel.error};
    if (patch.isEmpty()) {
        auto fresh = session.read(Controls::ids.keys());
        return {fresh, session.error};
    }
    return session.apply(state, patch);
}

Result Camera::apply(const QJsonObject &state, QJsonObject patch) {
    // The same shutter index means different speeds at 50 Hz, 60 Hz and Off.
    // The camera rebuilds this list and may reset shutter mode on a frequency change.
    const auto current = Controls::snapshot(state);
    if (patch.size() > 1 && patch.contains("flicker") && patch.value("flicker") != current.value("flicker")) {
        QJsonObject preflight = patch;
        if (preflight.contains("shutter")) {
            auto speed = preflight.take("shutter").toObject();
            if (speed.keys() != current["shutter"].toObject().keys() || speed["cur"].toInt(-1) < 0
                || speed["cur"].toInt() >= 512 || speed["isAuto"].toInt(-1) < 0 || speed["isAuto"].toInt() > 1)
                return {state, tr("Invalid preset file.")};
        }
        Controls::commands(state, preflight, error);
        if (!error.isEmpty())
            return {state, error};
        auto first = apply(state, {{"flicker", patch.take("flicker")}});
        if (!first.error.isEmpty())
            return first;
        return apply(first.state, patch);
    }
    // Exposure compensation becomes writable only after automatic ISO or
    // shutter is enabled. Tracking likewise has to stop before manual focus.
    for (const auto &dependent : {QString("ev"), QString("spot")}) {
        if (patch.size() > 1 && patch.contains(dependent) && patch.value(dependent) != current.value(dependent)) {
            Controls::commands(state, patch, error);
            if (!error.isEmpty())
                return {state, error};
            auto target = patch.take(dependent);
            auto first = apply(state, patch);
            if (!first.error.isEmpty())
                return first;
            return apply(first.state, {{dependent, target}});
        }
    }
    auto commands = Controls::commands(state, patch, error);
    if (!error.isEmpty())
        return {state, error};
    if (!commands.isEmpty() && !send(Protocol::Set, randomId(), commands))
        return {{}, error, true};

    // SET has no acknowledgement. Read the changed settings and linked controls
    // back from the camera. Retry the read once if the image processor is busy.
    const auto keys = Controls::affected(patch);
    auto updated = state;
    QStringList rejected;
    for (int attempt = 0; attempt < 2; ++attempt) {
        QThread::msleep(attempt ? 160 : 45);
        auto fresh = read(keys);
        if (!error.isEmpty())
            return {{}, error, true};
        for (const auto &key : keys)
            updated[key] = fresh.value(key);
        rejected = Controls::mismatches(updated, patch);
        if (rejected.isEmpty())
            return {updated, {}};
    }
    return {updated, tr("Camera did not confirm %1. Showing camera values.").arg(rejected.join(", "))};
}

Result Camera::demo(const QJsonObject &state, const QJsonObject &patch) {
    if (patch.isEmpty()) {
        if (!state.isEmpty())
            return {state, {}};
        QFile sample(":/example.json");
        if (!sample.open(QIODevice::ReadOnly))
            return {{}, sample.errorString()};
        return {Controls::unpack(QJsonDocument::fromJson(sample.readAll()).array()), {}};
    }
    QString error;
    auto commands = Controls::commands(state, patch, error);
    auto updated = state;
    for (const auto &value : commands) {
        auto cmd = value.toObject();
        QString key = Controls::ids.key(cmd["cmd"].toInt());
        auto raw = state[key].toObject();
        for (const auto &field : cmd.keys())
            raw[field] = cmd[field];
        updated[key] = raw;
        if (key == "zoom") {
            auto crop = state["crop"].toObject();
            crop["digitalZoom"] = raw["cur"];
            crop["cw"] = int(crop["baseWidth"].toInt() / raw["cur"].toDouble());
            crop["ch"] = int(crop["baseHeight"].toInt() / raw["cur"].toDouble());
            updated["crop"] = crop;
        } else if (key == "crop") {
            auto zoom = state["zoom"].toObject();
            zoom["cur"] = raw["digitalZoom"];
            updated["zoom"] = zoom;
        }
    }
    return {updated, error};
}
