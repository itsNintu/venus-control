#include "widget.h"
#include "backend.h"
#include "microphone.h"
#include "preview.h"

#include <QBuffer>
#include <QJsonDocument>
#include <QSocketNotifier>
#include <csignal>
#include <sys/stat.h>
#include <unistd.h>

namespace {
// Only typed camera operations cross the pipe. Neither file names, shell
// commands nor raw camera messages are accepted from the UI.
bool dispatch(const QJsonArray &args, Backend &backend, Preview &preview) {
    const auto op = args.at(1).toString();
    const auto key = args.at(2).toString();
    const auto value = args.at(3);
    const int slot = args.at(2).toInt(-1);
    const bool validSlot = slot >= 1 && slot <= 3;
    const auto field = backend.controls().value(key).toMap();
    if (args.size() == 2) {
        if (op == "refresh") backend.refresh();
        else if (op == "details") backend.readDetails();
        else if (op == "checkFirmware") backend.checkFirmware();
        else if (op == "modes") preview.refreshModes();
        else if (op == "start" && !preview.configuring()) preview.start();
        else if (op == "stop") preview.stop();
        else if (op == "undo") backend.undo();
        else if (op == "redo") backend.redo();
        else if (op == "access") backend.requestAccess();
        else return false;
    } else if (args.size() == 3 && op == "recall" && validSlot) {
        backend.recall(slot);
    } else if (args.size() == 3 && op == "resolution" && !key.isEmpty() && key.size() <= 32) {
        preview.setResolution(key);
    } else if (args.size() == 4 && op == "mic" && Microphone::accepts(key, value.toInt(-1))) {
        backend.setMicrophone(key, value.toInt());
    } else if (args.size() == 4 && op == "set" && value.isDouble() && field.contains("cur")
               && key != "spot" && key != "tone" && key != "crop") {
        backend.setValue(key, value.toDouble());
    } else if (args.size() == 4 && op == "auto" && value.isBool()
               && field.contains("isAuto") && field["isAuto"].toInt() < 2) {
        backend.setAuto(key, value.toBool());
    } else if (args.size() == 5 && op == "place" && (key == "crop" || key == "spot")
               && value.isDouble() && args[4].isDouble()) {
        backend.place(key, value.toDouble(), args[4].toDouble());
    } else if (args.size() == 5 && op == "tone" && slot >= 0 && slot < 24) {
        const auto channel = value.toString();
        const auto number = args[4].toInt(-101);
        if (channel == "open" ? (number != 0 && number != 1)
            : (channel != "phase" && channel != "saturation" && channel != "value")
              || number < -100 || number > 100)
            return false;
        backend.setTone(slot, channel, number);
    } else if (args.size() == 5 && op == "save" && validSlot && value.isString() && args[4].isBool()) {
        backend.save(slot, value.toString(), args[4].toBool());
    } else {
        return false;
    }
    return true;
}

bool sendLine(QByteArray line) {
    line.append('\n');
    qsizetype pos = 0;
    while (pos < line.size()) {
        auto sent = ::write(STDOUT_FILENO, line.constData() + pos, line.size() - pos);
        if (sent < 0 && errno == EINTR) continue;
        if (sent <= 0) return false;
        pos += sent;
    }
    return true;
}
}

int runWidget(bool demo) {
    struct stat info{};
    if (fstat(STDIN_FILENO, &info) || !(S_ISFIFO(info.st_mode) || S_ISSOCK(info.st_mode)))
        return 2;
    std::signal(SIGPIPE, SIG_IGN);
    Backend backend(demo);
    Preview preview(backend);
    QSocketNotifier input(STDIN_FILENO, QSocketNotifier::Read);
    QTimer publish;
    publish.setSingleShot(true);
    int serial = 0, camera = 0, code = 0;
    bool closing = false, awaitingFrame = false;
    auto changed = [&] { publish.start(0); };
    auto finish = [&] {
        closing = true;
        input.setEnabled(false);
        preview.stop();
        changed();
    };
    QObject::connect(&backend, &Backend::changed, &publish, changed);
    QObject::connect(&backend, &Backend::cameraChanged, &publish, [&] { ++camera; changed(); });
    QObject::connect(&preview, &Preview::changed, &publish, [&] {
        if (!preview.running()) awaitingFrame = false;
        changed();
    });
    QObject::connect(&preview, &Preview::modesChanged, &publish, changed);
    QObject::connect(&publish, &QTimer::timeout, [&] {
        if (closing) {
            // Complete a final gesture, including any coalesced crop edit,
            // without blocking the shell's event loop during dismissal.
            if ((!backend.busy() || backend.authorizing()) && !preview.configuring() && !backend.readingDetails())
                QCoreApplication::exit(code);
            return;
        }
        QJsonObject state{
            {"serial", serial}, {"camera", camera}, {"demo", demo},
            {"controls", QJsonObject::fromVariantMap(backend.controls())},
            {"details", QJsonObject::fromVariantMap(backend.details())}, {"readingDetails", backend.readingDetails()},
            {"firmwareUpdate", QJsonObject::fromVariantMap(backend.firmwareUpdate())},
            {"online", backend.online()}, {"busy", backend.busy()}, {"cropPending", backend.cropPending()},
            {"canUndo", backend.canUndo()}, {"canRedo", backend.canRedo()},
            {"needsAccess", backend.needsAccess()}, {"authorizing", backend.authorizing()},
            {"error", backend.error()}, {"presets", QJsonArray::fromStringList(backend.presets())},
            {"matches", QJsonArray::fromVariantList(backend.matches())},
            {"video", backend.video()}, {"hid", backend.hid()},
            {"running", preview.running()}, {"configuring", preview.configuring()},
            {"previewError", preview.error()}, {"videoModes", QJsonObject::fromVariantMap(preview.videoModes())}
        };
        if (!sendLine(QJsonDocument(state).toJson(QJsonDocument::Compact)))
            finish();
    });
    // No file, local web server or camera in the shell. A preview is opt-in.
    // Allow only one compressed frame in flight, dropping frames while the
    // panel is busy drawing the previous one.
    QObject::connect(&preview, &Preview::frameReady, &publish, [&](const QImage &frame) {
        if (closing || awaitingFrame || !preview.running()) return;
        QBuffer jpeg;
        jpeg.open(QIODevice::WriteOnly);
        const auto small = frame.scaled(768, 432, Qt::KeepAspectRatio, Qt::SmoothTransformation);
        if (!small.save(&jpeg, "JPEG", 78) || jpeg.size() > 512 * 1024) return;
        awaitingFrame = true;
        if (!sendLine("@" + jpeg.data().toBase64())) finish();
    });
    QByteArray buffer;
    QObject::connect(&input, &QSocketNotifier::activated, [&] {
        char block[4096];
        auto n = ::read(STDIN_FILENO, block, sizeof block);
        if (n < 0 && (errno == EINTR || errno == EAGAIN)) return;
        if (n <= 0) return finish();
        buffer.append(block, n);
        while (!buffer.isEmpty()) {
            auto end = buffer.indexOf('\n');
            if (end < 0 && buffer.size() <= 4096) return;
            if (end < 0 || end > 4096) {
                code = 2;
                return finish();
            }
            const auto args = QJsonDocument::fromJson(buffer.left(end)).array();
            buffer.remove(0, end + 1);
            if (args == QJsonArray{"close"}) return finish();
            if (args == QJsonArray{"ready"}) {
                awaitingFrame = false;
                continue;
            }
            const auto next = args.at(0).toInt(-1);
            if (next <= serial || !dispatch(args, backend, preview)) {
                code = 2;
                return finish();
            }
            serial = next;
            changed();
        }
    });
    changed();
    return QCoreApplication::exec();
}
