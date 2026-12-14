#include "cli.h"
#include "bar.h"
#include "camera.h"
#include "firmware.h"
#include "microphone.h"
#include "presets.h"
#include "videomodes.h"

#include <QEventLoop>
#include <QJsonDocument>
#include <QSaveFile>
#include <QDir>
#include <QTextStream>

namespace {
const char usage[] = R"(Venus Control for Hollyland VenusLiv Air
  venus [panel] [--demo]       Floating camera controls
  venus open [--demo]          Resizable window
  venus status [--json] [--quick]
  venus device [--json]         Camera firmware, features and USB microphone
  venus firmware [--json]       Check Hollyland's public firmware listing
  venus modes [--json]          USB resolutions, frame rates and pixel formats
  venus set resolution <width>x<height>@<fps> [--json]
  venus set format MJPG|NV12|YUYV [--json]
  venus set mic <0-100> [--json]
  venus set mute on|off [--json]
  venus set <key> <value> [--json]
  venus save <1-3> "name" [--replace] [--json]
  venus load <1-3> [--json]
  venus bar install|remove [--json]
  venus skill install [--json]

Keys: zoom, aperture, shutter, iso, flicker, lock, face, wb, ev, contrast,
      saturation, sharpness
Use list labels (e.g. shutter 1/60, iso 200), on/off for face and lock,
and auto for controls reporting isAuto 0 or 1. Values apply on the camera.
)";
QString valueText(const QJsonObject &raw) {
    const auto list = raw["list"].toArray();
    int index = raw["cur"].toInt();
    QString value = list.isEmpty() ? QString::number(raw["cur"].toDouble())
                                   : list.at(index).toString();
    return raw["isAuto"].toInt(-1) == 0 ? "auto (" + value + ")" : value;
}
}

int runCli(QStringList args) {
    bool json = args.removeAll("--json");
    auto fail = [json](const QString &message, const QString &code = {}) {
        QJsonObject error{{"error", message}};
        if (!code.isEmpty())
            error["code"] = code;
        QTextStream(stderr) << (json ? QString::fromUtf8(QJsonDocument(error).toJson(QJsonDocument::Compact))
                                     : message) << Qt::endl;
        return 1;
    };
    QTextStream out(stdout);
    if (args == QStringList{"--help"} || args == QStringList{"-h"}) {
        out << usage;
        return 0;
    }
    if (args == QStringList{"--version"}) {
        out << QCoreApplication::applicationVersion() << Qt::endl;
        return 0;
    }
    if (args.size() == 2 && args[0] == "bar"
        && (args[1] == "install" || args[1] == "remove" || args[1] == "setup")) {
        const QString error = Bar::configure(args[1]);
        if (!error.isEmpty())
            return fail(error);
        if (args[1] != "setup") {
            const bool add = args[1] == "install";
            if (json)
                out << QJsonDocument(QJsonObject{{"installed", add}}).toJson(QJsonDocument::Compact) << Qt::endl;
            else
                out << (add ? "Venus Control added to the bar." : "Venus Control removed from the bar.") << Qt::endl;
        }
        return 0;
    }
    if (args == QStringList{"skill", "install"}) {
        auto dir = QDir::homePath() + "/.agents/skills/venus";
        if (!QDir().mkpath(dir))
            return fail("Cannot create skill directory");
        QSaveFile file(dir + "/SKILL.md");
        if (QFile::exists(file.fileName()))
            return fail("A Venus skill already exists.");
        file.setDirectWriteFallback(false);
        const QByteArray data = QByteArray("---\nname: venus\ndescription: Control a Hollyland VenusLiv Air camera on Linux.\n---\n"
            "Read `venus status --json` first. Use only requested controls. Preserve user presets.\n\n```\n")
            + usage + "```\n";
        if (!file.open(QIODevice::WriteOnly) || file.write(data) != data.size() || !file.commit())
            return fail(file.errorString());
        out << (json ? "{\"installed\":true}" : file.fileName()) << Qt::endl;
        return 0;
    }
    bool demo = args.removeAll("--demo");
    bool replace = args.removeAll("--replace");
    bool quick = args.removeAll("--quick");
    QString verb = args.value(0);
    if (quick && verb != "status" && !(verb == "set" && args.value(1) == "zoom"))
        return fail("Use --quick with status or set zoom.");
    if (!(((verb == "status" || verb == "modes" || verb == "device" || verb == "firmware") && args.size() == 1)
          || (verb == "set" && args.size() == 3)
          || (verb == "save" && args.size() == 3) || (verb == "load" && args.size() == 2)))
        return fail(usage);
    QList<Device> devices;
    if (demo)
        devices.append(Device{{}, {}, "example", "Demo"});
    else
        devices = Device::discover();
    if (devices.size() != 1)
        return fail(devices.isEmpty() ? "No VenusLiv Air connected." : "Connect one VenusLiv Air at a time.");
    Device device = devices.first();
    if (verb == "firmware") {
        const auto installed = (demo ? Camera::demoDetails() : Camera::details(device))["firmware"].toString();
        FirmwareCheck check;
        QEventLoop wait;
        QObject::connect(&check, &FirmwareCheck::changed, &wait, &QEventLoop::quit);
        check.start(demo);
        if (check.listing().state == FirmwareCheck::Checking)
            wait.exec();
        auto info = check.listing().compare(installed);
        if (!installed.isEmpty())
            info["installed"] = installed;
        info["guide"] = FirmwareCheck::Guide;
        if (json) {
            out << QJsonDocument(info).toJson(QJsonDocument::Indented);
        } else {
            out << "Installed     " << (installed.isEmpty() ? "Unknown" : installed) << Qt::endl;
            if (info.contains("latest"))
                out << "Latest listed " << info["latest"].toString() << Qt::endl;
            out << "Status        " << info["status"].toString() << Qt::endl
                << "On the camera, open Settings > Version > Check for Updates." << Qt::endl
                << FirmwareCheck::Guide << Qt::endl;
        }
        return check.listing().state == FirmwareCheck::Offline || check.listing().state == FirmwareCheck::Invalid ? 1 : 0;
    }
    if (verb == "device" || (verb == "set" && (args[1] == "mic" || args[1] == "mute"))) {
        QString key;
        int number = -1;
        if (verb == "set") {
            key = args[1] == "mic" ? "level" : "mute";
            if (key == "level") {
                bool ok = false;
                number = args[2].toInt(&ok);
                if (!ok || !Microphone::accepts(key, number))
                    return fail("Choose a microphone level from 0 to 100.");
            } else {
                const auto value = args[2].toLower();
                if (value != "on" && value != "off")
                    return fail("Use on or off.");
                number = value == "on";
            }
        }
        const auto mic = demo ? Microphone::demo({}, key, number) : Microphone::run(device, key, number);
        if (verb == "set" && mic.contains("error"))
            return fail(mic["error"].toString());
        auto info = verb == "device" ? (demo ? Camera::demoDetails() : Camera::details(device)) : QJsonObject{};
        info["microphone"] = mic;
        if (json) {
            out << QJsonDocument(info).toJson(QJsonDocument::Indented);
        } else {
            if (info.contains("firmware")) out << "Firmware      " << info["firmware"].toString() << Qt::endl;
            if (info.contains("mbps")) out << "USB link      " << info["mbps"].toInt() << " Mb/s" << Qt::endl;
            if (info.contains("error")) out << info["error"].toString() << Qt::endl;
            if (mic.contains("error"))
                out << mic["error"].toString() << Qt::endl;
            else
                out << "Microphone    " << mic["level"].toInt() << "%  " << (mic["mute"].toBool() ? "muted" : "unmuted") << Qt::endl;
            for (auto field : {QString("profiles"), QString("unavailable")}) {
                const auto list = info[field].toArray();
                if (!list.isEmpty())
                    out << field.leftJustified(14) << info[field].toVariant().toStringList().join(", ") << Qt::endl;
            }
        }
        return 0;
    }
    if (verb == "modes" || (verb == "set" && (args[1] == "resolution" || args[1] == "format"))) {
        const bool format = args.value(1) == "format";
        const QString requested = format ? args.value(2).toUpper() : args.value(2);
        if (format && requested != "MJPG" && requested != "NV12" && requested != "YUYV")
            return fail("Choose a pixel format from venus modes.");
        if (verb == "set" && !format && !requested.contains('@'))
            return fail("Choose a mode from venus modes.");
        const auto modes = demo ? VideoModes::demo(requested) : VideoModes::run(device, requested);
        if (!modes.error.isEmpty())
            return fail(modes.error, modes.busy ? "busy" : "mode");
        if (json) {
            out << QJsonDocument(modes.json()).toJson(QJsonDocument::Indented);
        } else {
            for (const auto &mode : modes.choices) {
                const bool current = mode.id() == modes.current.id();
                auto formats = modes.formats(mode.id());
                if (current)
                    formats.replaceInStrings(modes.current.fourcc(), "[" + modes.current.fourcc() + "]");
                out << (current ? "* " : "  ") << mode.id() << "  " << formats.join("  ") << Qt::endl;
            }
        }
        return 0;
    }
    auto result = demo ? Camera::demo() : quick ? Camera::zoomInfo(device) : Camera::run(device);
    // V4L2 modes can still be changed without HID access. In the bar's
    // snapshot, leave zoom out if the camera hasn't been authorized.
    if (!result.error.isEmpty() && !(quick && json && verb == "status"))
        return fail(result.error);
    QJsonObject patch;
    if (verb == "load" || verb == "save") {
        int slot = args[1].toInt();
        if (slot < 1 || slot > 3)
            return fail("Select slot 1, 2 or 3.");
        const auto file = Presets::path(device.serial, slot);
        if (verb == "save") {
            auto err = Presets::save(file, args[2], result.state, replace);
            if (!err.isEmpty())
                return fail(err);
        } else {
            QString err;
            patch = Presets::read(file, err)["settings"].toObject();
            if (!err.isEmpty())
                return fail(err);
        }
    }
    if (verb == "set") {
        auto key = args[1], text = args[2].toLower();
        auto raw = result.state[key].toObject();
        if (!raw.contains("cur") || key == "spot")
            return fail("Unknown control. Use venus status.");
        auto mode = raw["isAuto"].toInt(2);
        int automatic = -1;
        double value = raw["cur"].toDouble();
        if (text == "auto") {
            if (mode == 2)
                return fail("No auto mode on this control.");
            automatic = 0;
        } else {
            if (mode < 2)
                automatic = 1;
            if (key == "lock" || key == "face") {
                if (text != "on" && text != "off")
                    return fail("Use on or off.");
                value = text == "on";
            } else if (raw["list"].isArray()) {
                int i = 0;
                auto list = raw["list"].toArray();
                while (i < list.size() && list[i].toString().toLower() != text)
                    ++i;
                if (i == list.size())
                    return fail("Unknown option. Use a value listed in venus status --json.");
                value = i;
            } else {
                bool ok = false;
                value = text.toDouble(&ok);
                if (!ok || !qIsFinite(value))
                    return fail("Use a numeric value.");
            }
        }
        patch = Controls::change(result.state, key, value, automatic);
    }
    if (!patch.isEmpty()) {
        result = demo ? Camera::demo(result.state, patch) : Camera::run(device, result.state, patch);
        if (!result.error.isEmpty())
            return fail(result.error);
    }
    if (quick)
        result.state = Controls::subset(result.state, {"zoom"});
    if (json) {
        QJsonObject data{{"model", device.model}, {"video", device.video}, {"hid", device.hid},
                         {"controls", result.state}};
        if (!result.error.isEmpty())
            data["warning"] = result.error;
        if (verb == "status")
            data["videoModes"] = (demo ? VideoModes::demo() : VideoModes::run(device)).json();
        out << QJsonDocument(data).toJson(QJsonDocument::Indented);
    } else {
        out << device.model << "  " << device.video << "  " << device.hid << Qt::endl;
        for (const auto &key : result.state.keys()) {
            const auto raw = result.state[key].toObject();
            if (!raw.contains("cur") || key == "spot")
                continue;
            out << key.leftJustified(14) << ((key == "face" || key == "lock") ? (raw["cur"].toInt() ? "on" : "off")
                                                                                 : valueText(raw));
            if (raw["enable"].toInt() != 1)
                out << " (disabled)";
            out << Qt::endl;
        }
        if (verb == "save")
            out << "Saved preset " << args[1] << Qt::endl;
    }
    return 0;
}
