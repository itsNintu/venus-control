#include "microphone.h"

#include <QDir>
#include <QScopeGuard>
#include <cstring>
#include <fcntl.h>
#include <sound/asound.h>
#include <sys/ioctl.h>
#include <unistd.h>

QString Microphone::node(const Device &camera, const QString &sys) {
    if (camera.video.isEmpty())
        return {};
    const auto path = sys + "/video4linux/" + QFileInfo(camera.video).fileName() + "/device";
    const auto interface = QFileInfo(path).canonicalFilePath();
    if (interface.isEmpty())
        return {};
    const auto usb = QFileInfo(interface).absolutePath();
    QDir cards(sys + "/sound");
    QString match;
    for (const auto &name : cards.entryList({"card[0-9]*"}, QDir::Dirs)) {
        bool ok;
        const int index = name.mid(4).toInt(&ok);
        const auto audio = QFileInfo(cards.filePath(name) + "/device").canonicalFilePath();
        if (!ok || index < 0 || audio.isEmpty() || QFileInfo(audio).absolutePath() != usb)
            continue;
        if (!match.isEmpty())
            return {};
        match = "/dev/snd/controlC" + QString::number(index);
    }
    return match;
}

bool Microphone::accepts(const QString &key, int value) {
    return (key == "level" && value >= 0 && value <= 100)
        || (key == "mute" && (value == 0 || value == 1));
}

QJsonObject Microphone::transact(const Ioctl &call, const QString &key, int value) {
    const QJsonObject failure{{"error", tr("Cannot access the camera microphone controls.")}};
    if (!key.isEmpty() && !accepts(key, value))
        return failure;
    // This USB mixer has two separate mono controls. Require both selectors
    // and their exact types before writing anything. Never unmute on a drag.
    snd_ctl_elem_info info[2]{};
    snd_ctl_elem_value raw[2]{};
    const char *names[] = {"Mic Volume control & mute Capture Volume", "Mic Volume control & mute Capture Switch"};
    for (int i = 0; i < 2; ++i) {
        info[i].id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
        std::strncpy(reinterpret_cast<char *>(info[i].id.name), names[i], sizeof(info[i].id.name) - 1);
        if (call(SNDRV_CTL_IOCTL_ELEM_INFO, &info[i]) < 0 || info[i].count != 1
            || info[i].type != (i ? SNDRV_CTL_ELEM_TYPE_BOOLEAN : SNDRV_CTL_ELEM_TYPE_INTEGER)
            || !(info[i].access & SNDRV_CTL_ELEM_ACCESS_READ) || (info[i].access & SNDRV_CTL_ELEM_ACCESS_INACTIVE))
            return failure;
        raw[i].id = info[i].id;
        if (call(SNDRV_CTL_IOCTL_ELEM_READ, &raw[i]) < 0)
            return failure;
    }
    const long low = info[0].value.integer.min, high = info[0].value.integer.max;
    auto &level = raw[0].value.integer.value[0];
    auto &on = raw[1].value.integer.value[0];
    if (low < -1000000 || high > 1000000 || high <= low || level < low || level > high || (on != 0 && on != 1))
        return failure;
    auto percent = [&] { return qRound(100. * (level - low) / (high - low)); };
    if (!key.isEmpty()) {
        const int i = key == "mute";
        if (!(info[i].access & SNDRV_CTL_ELEM_ACCESS_WRITE))
            return failure;
        if ((i ? !on : percent()) != value) {
            const auto target = i ? long(!value) : low + qRound((high - low) * value / 100.);
            raw[i].value.integer.value[0] = target;
            if (call(SNDRV_CTL_IOCTL_ELEM_WRITE, &raw[i]) < 0 || call(SNDRV_CTL_IOCTL_ELEM_READ, &raw[i]) < 0
                || raw[i].value.integer.value[0] != target)
                return {{"error", tr("Microphone change unconfirmed. Refresh to check.")}};
        }
    }
    return {{"level", percent()}, {"mute", !on},
            {"levelWritable", bool(info[0].access & SNDRV_CTL_ELEM_ACCESS_WRITE)},
            {"muteWritable", bool(info[1].access & SNDRV_CTL_ELEM_ACCESS_WRITE)}};
}

QJsonObject Microphone::run(const Device &camera, const QString &key, int value) {
    const auto file = node(camera);
    if (file.isEmpty())
        return {{"error", tr("Camera microphone unavailable.")}};
    const auto flags = key.isEmpty() ? O_RDONLY : O_RDWR;
    const int fd = open(QFile::encodeName(file), flags | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0)
        return {{"error", tr("Cannot access the camera microphone controls.")}};
    auto release = qScopeGuard([&] { close(fd); });
    if (!Device::discover().contains(camera) || node(camera) != file)
        return {{"error", tr("Camera changed. Reconnect and try again.")}};
    return transact([fd](unsigned long command, void *arg) {
        int status;
        do {
            status = ioctl(fd, command, arg);
        } while (status < 0 && errno == EINTR);
        return status;
    }, key, value);
}

QJsonObject Microphone::demo(QJsonObject previous, const QString &key, int value) {
    if (previous.isEmpty())
        previous = {{"level", 75}, {"mute", false}, {"levelWritable", true}, {"muteWritable", true}};
    if (accepts(key, value))
        previous[key] = key == "mute" ? QJsonValue(bool(value)) : QJsonValue(value);
    return previous;
}
