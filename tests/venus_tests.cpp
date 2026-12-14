#include <QDir>
#include <QFile>
#include <QJsonDocument>
#include <QDeadlineTimer>
#include <QProcess>
#include <QJsonObject>
#include <QJSEngine>
#include <QLocalServer>
#include <QLocalSocket>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QRegularExpression>
#include <QTemporaryDir>
#include <QScopeGuard>
#include <QSemaphore>
#include <QtConcurrent/QtConcurrentRun>
#include <QtTest>
#include <linux/videodev2.h>
#include <sound/asound.h>
#include <QBuffer>

#include "backend.h"
#include "firmware.h"
#include "microphone.h"
#include "protocol.h"
#include "presets.h"
#include "preview.h"
#include "theme.h"
#include "translator.h"

namespace {

bool write(const QString &path, const QByteArray &contents) {
    QFile file(path);
    return file.open(QIODevice::WriteOnly) && file.write(contents) == contents.size();
}

int lines(const QString &path) {
    QFile file(path);
    return file.open(QIODevice::ReadOnly) ? file.readAll().count('\n') : 0;
}

// The window's item with this objectName. What a Repeater, ListView or Loader
// makes isn't a QObject child of the window, so findChild never finds it; walk
// the items instead. Popups aren't items: find those with findChild.
QQuickItem *item(QQuickItem *from, const QString &name) {
    for (auto *child : from->childItems()) {
        if (child->objectName() == name)
            return child;
        if (auto *found = item(child, name))
            return found;
    }
    return nullptr;
}

// A hyprctl that answers with response.json beside it and counts its calls.
QString fakeHyprctl(const QString &directory) {
    const QString command = directory + "/hyprctl";
    write(command, "#!/bin/bash\necho >> '" + directory.toUtf8() + "/calls'\ncat '" + directory.toUtf8()
                       + "/response.json'\n");
    QFile::setPermissions(command, QFile::ReadOwner | QFile::WriteOwner | QFile::ExeOwner);
    return command;
}

QJsonObject readCatalog(const QString &path) {
    QFile file(path);
    return file.open(QIODevice::ReadOnly) ? QJsonDocument::fromJson(file.readAll()).object() : QJsonObject();
}

// The placeholders in a text, sorted: %1 to %99, and the count (%n, %Ln).
QStringList placeholders(const QString &text) {
    static const QRegularExpression placeholder("%L?(?:[1-9][0-9]?|n)");
    QStringList found;
    for (auto it = placeholder.globalMatch(text); it.hasNext();)
        found << it.next().captured();
    found.sort();
    return found;
}

// Every text the sources hand to strings.t(), qsTr() or tr(), and whether a call passes it
// a count. It walks the code a token at a time, so a string never hides a
// comment or the other way round, C++'s adjacent literals join, and QML's
// single quotes count. A text that isn't a literal can't be in a catalog.
QMap<QString, bool> translatables(const QString &folder, QStringList *problems) {
    QMap<QString, bool> found;
    for (const QFileInfo &info : QDir(folder).entryInfoList({"*.qml", "*.js", "*.cpp", "*.h"}, QDir::Files)) {
        QFile file(info.filePath());
        if (!file.open(QIODevice::ReadOnly))
            continue;
        const QString code = QString::fromUtf8(file.readAll());
        qsizetype i = 0;
        auto literal = [&](QString *text) {
            const QChar quote = code[i++];
            for (; i < code.size() && code[i] != quote; ++i) {
                if (code[i] == '\\' && i + 1 < code.size()) {
                    const QChar escaped = code[++i];
                    const int digits = escaped == 'u' ? 4 : escaped == 'x' ? 2 : 0;
                    bool hex = false;
                    const ushort unit = code.mid(i + 1, digits).toUShort(&hex, 16);
                    if (digits && hex) {
                        *text += QChar(unit);
                        i += digits;
                    } else {
                        *text += escaped == 'n' ? QChar('\n') : escaped == 't' ? QChar('\t') : escaped;
                    }
                } else {
                    *text += code[i];
                }
            }
            ++i;
        };
        auto skipSpace = [&] {
            while (i < code.size() && code[i].isSpace())
                ++i;
        };
        while (i < code.size()) {
            const QChar c = code[i];
            if (code.mid(i, 2) == "//") {
                i = code.indexOf('\n', i);
                if (i < 0)
                    break;
            } else if (code.mid(i, 2) == "/*") {
                i = code.indexOf("*/", i + 2);
                if (i < 0)
                    break;
                i += 2;
            } else if (c == '"' || c == '\'') {
                QString skipped;
                literal(&skipped);
            } else if (c.isLetter() || c == '_') {
                const qsizetype start = i;
                while (i < code.size() && (code[i].isLetterOrNumber() || code[i] == '_'))
                    ++i;
                const QString word = code.mid(start, i - start);
                skipSpace();
                if ((word != "qsTr" && word != "tr" && !(word == "t" && start > 0 && code[start - 1] == '.')) || i >= code.size() || code[i] != '(')
                    continue;
                ++i;
                skipSpace();
                if (i >= code.size() || (code[i] != '"' && code[i] != '\'')) {
                    *problems << info.fileName() + ": not a literal: " + code.mid(start, 40);
                    continue;
                }
                QString text;
                do {
                    literal(&text);
                    skipSpace();
                } while (i < code.size() && code[i] == '"');
                // The arguments after the text, to the call's closing parenthesis.
                int depth = 0, commas = 0;
                while (i < code.size()) {
                    const QChar d = code[i];
                    if (d == '"' || d == '\'') {
                        QString skipped;
                        literal(&skipped);
                        continue;
                    }
                    if (d == '(' || d == '[' || d == '{')
                        ++depth;
                    else if ((d == ')' || d == ']' || d == '}') && depth-- == 0)
                        break;
                    else if (d == ',' && depth == 0)
                        ++commas;
                    ++i;
                }
                found[text] = found.value(text) || commas >= 2;
            } else {
                ++i;
            }
        }
    }
    return found;
}

} // namespace

class VenusControlTests : public QObject {
    Q_OBJECT

private slots:
    void initTestCase() { QQuickStyle::setStyle("Material"); }

    void videoModeNegotiation() {
        // Emulate a UVC driver that resets fps on S_FMT and can silently
        // substitute the requested frame rate. Never stream from a real device.
        VideoMode actual{1920, 1080, V4L2_PIX_FMT_MJPEG, 1, 30};
        QStringList writes;
        bool busy = false, force30 = false, failInterval = false;
        const auto ioctl = [&](unsigned long op, void *arg) -> int {
            switch (op) {
            case VIDIOC_ENUM_FMT: {
                auto &fmt = *static_cast<v4l2_fmtdesc *>(arg);
                if (fmt.index > 2) return -1;
                fmt.pixelformat = fmt.index == 0 ? V4L2_PIX_FMT_NV12 :
                                  fmt.index == 1 ? V4L2_PIX_FMT_YUYV : V4L2_PIX_FMT_MJPEG;
                break;
            }
            case VIDIOC_ENUM_FRAMESIZES: {
                auto &size = *static_cast<v4l2_frmsizeenum *>(arg);
                if (size.index > 1 || (size.index && size.pixel_format == V4L2_PIX_FMT_YUYV)) return -1;
                size.type = V4L2_FRMSIZE_TYPE_DISCRETE;
                size.discrete = size.index ? v4l2_frmsize_discrete{3840, 2160} : v4l2_frmsize_discrete{1920, 1080};
                break;
            }
            case VIDIOC_ENUM_FRAMEINTERVALS: {
                auto &interval = *static_cast<v4l2_frmivalenum *>(arg);
                if (interval.index > 1 || (interval.index &&
                    (interval.width == 3840 || interval.pixel_format == V4L2_PIX_FMT_MJPEG))) return -1;
                interval.type = V4L2_FRMIVAL_TYPE_DISCRETE;
                interval.discrete = {1, interval.index ? 60u : 30u};
                break;
            }
            case VIDIOC_G_FMT: {
                auto &pix = static_cast<v4l2_format *>(arg)->fmt.pix;
                pix.width = actual.width;
                pix.height = actual.height;
                pix.pixelformat = actual.format;
                break;
            }
            case VIDIOC_G_PARM:
                static_cast<v4l2_streamparm *>(arg)->parm.capture.timeperframe = {actual.numerator, actual.denominator};
                break;
            case VIDIOC_S_FMT: {
                writes << "format";
                if (busy) { errno = EBUSY; return -1; }
                const auto &pix = static_cast<v4l2_format *>(arg)->fmt.pix;
                actual = {pix.width, pix.height, pix.pixelformat, 1, 30};
                break;
            }
            case VIDIOC_S_PARM: {
                writes << "rate";
                if (failInterval) { errno = EINVAL; return -1; }
                const auto &interval = static_cast<v4l2_streamparm *>(arg)->parm.capture.timeperframe;
                actual.numerator = interval.numerator;
                actual.denominator = force30 ? 30 : interval.denominator;
                break;
            }
            default: return -1;
            }
            return 0;
        };
        auto initial = VideoModes::negotiate(ioctl, {});
        QCOMPARE(initial.choices.size(), 3);
        QCOMPARE(initial.choices[0].id(), "1920x1080@30");
        QCOMPARE(initial.choices[1].id(), "1920x1080@60");
        QCOMPARE(initial.choices[2].id(), "3840x2160@30");
        QCOMPARE(initial.choices[1].format, V4L2_PIX_FMT_NV12);
        QCOMPARE(initial.choices[2].format, V4L2_PIX_FMT_MJPEG);
        QCOMPARE(initial.variants.size(), 7);
        QCOMPARE(initial.formats("1920x1080@30"), QStringList({"MJPG", "NV12", "YUYV"}));
        QCOMPARE(initial.formats("1920x1080@60"), QStringList({"NV12", "YUYV"}));
        QCOMPARE(initial.formats("3840x2160@30"), QStringList({"MJPG", "NV12"}));
        QVERIFY(!VideoModes::negotiate(ioctl, "3840x2160@60").error.isEmpty());
        QVERIFY(VideoModes::negotiate(ioctl, "1920x1080@30").error.isEmpty());
        QVERIFY(writes.isEmpty());
        auto changed = VideoModes::negotiate(ioctl, "1920x1080@60");
        QVERIFY(changed.error.isEmpty());
        QCOMPARE(changed.current.id(), "1920x1080@60");
        QCOMPARE(writes, QStringList({"format", "rate"}));
        writes.clear();
        QVERIFY(!VideoModes::negotiate(ioctl, "MJPG").error.isEmpty());
        QVERIFY(writes.isEmpty());
        auto raw = VideoModes::negotiate(ioctl, "YUYV");
        QCOMPARE(raw.current.id(), "1920x1080@60");
        QCOMPARE(raw.current.fourcc(), "YUYV");
        QCOMPARE(writes, QStringList({"format", "rate"}));
        writes.clear();
        QCOMPARE(VideoModes::negotiate(ioctl, "1920x1080@60").current.fourcc(), "YUYV");
        QVERIFY(writes.isEmpty());
        QCOMPARE(VideoModes::negotiate(ioctl, "3840x2160@30").current.id(), "3840x2160@30");
        busy = true;
        writes.clear();
        auto rejected = VideoModes::negotiate(ioctl, "1920x1080@30");
        QVERIFY(rejected.busy && !rejected.error.isEmpty());
        QCOMPARE(rejected.current.id(), "3840x2160@30");
        QCOMPARE(writes, QStringList({"format"}));
        busy = false;
        force30 = true;
        auto substituted = VideoModes::negotiate(ioctl, "1920x1080@60");
        QVERIFY(!substituted.error.isEmpty());
        QCOMPARE(substituted.current.id(), "3840x2160@30");
        failInterval = true;
        auto partial = VideoModes::negotiate(ioctl, "1920x1080@60");
        QVERIFY(!partial.error.isEmpty());
        QCOMPARE(partial.current.id(), "3840x2160@30");
    }

    void barModelValidatesCliInput() {
        const auto path = QFINDTESTDATA("../share/venus.control/Model.js");
        QVERIFY(!path.isEmpty());
        QFile script(path);
        QVERIFY(script.open(QIODevice::ReadOnly));
        QJSEngine js;
        const auto loaded = js.evaluate(QString::fromUtf8(script.readAll()), path);
        QVERIFY2(!loaded.isError(), qPrintable(loaded.toString()));
        auto parse = js.globalObject().property("parse");
        QVERIFY(parse.isCallable());
        auto fromCli = [&](const QJsonObject &data) {
            return parse.call({QString::fromUtf8(QJsonDocument(data).toJson())});
        };
        js.globalObject().setProperty("sample", fromCli(VideoModes::demo().json()));
        js.globalObject().setProperty("controls", fromCli(Camera::demo().state));
        QCOMPARE(js.evaluate("video(sample).choices.length").toInt(), 3);
        QCOMPARE(js.evaluate("video(sample).current.id").toString(), "1920x1080@30");
        QCOMPARE(js.evaluate("zoom(controls).value").toInt(), 1);
        QVERIFY(js.evaluate("parse('not json') === null && parse('[]') === null").toBool());
        QVERIFY(js.evaluate("parse(' '.repeat(131072) + '{}') === null").toBool());
        QVERIFY(js.evaluate("controls.zoom.cur = '<img src=x>'; zoom(controls) === null").toBool());
        QVERIFY(js.evaluate("sample.current.id = '<b>4K</b>'; video(sample) === null").toBool());
        QVERIFY(js.evaluate("sample.current = sample.modes[0]; sample.modes[1].id += ';bad'; video(sample).choices.length === 2").toBool());
        QVERIFY(js.evaluate("sample.modes.length = 99; video(sample) === null").toBool());
        QDir dir = QFileInfo(path).dir();
        const auto catalog = readCatalog(dir.filePath("i18n/en.json"));
        QVERIFY(!catalog.isEmpty());
        for (const auto &lang : {"da", "ar"}) {
            const auto other = readCatalog(dir.filePath(QString("i18n/%1.json").arg(lang)));
            QCOMPARE(other.keys(), catalog.keys());
            for (const auto &key : catalog.keys())
                QCOMPARE(placeholders(other[key].toString()), placeholders(catalog[key].toString()));
        }
    }

    void widgetSession() {
        QTemporaryDir home;
        QVERIFY(home.isValid());
        QProcess process;
        auto env = QProcessEnvironment::systemEnvironment();
        env.insert("HOME", home.path());
        env.insert("XDG_CONFIG_HOME", home.path());
        process.setProcessEnvironment(env);
        process.setProgram(QCoreApplication::applicationDirPath() + "/venus");
        process.setArguments({"widget", "--demo"});
        process.start();
        QVERIFY(process.waitForStarted());
        QFile script(QFINDTESTDATA("../share/venus.control/Model.js"));
        QVERIFY(script.open(QIODevice::ReadOnly));
        QJSEngine js;
        QVERIFY(!js.evaluate(QString::fromUtf8(script.readAll())).isError());
        auto parse = js.globalObject().property("snapshot");
        auto picture = js.globalObject().property("picture");
        int serial = 0;
        QImage frame;
        auto execute = [&](QJsonArray command) -> QJsonObject {
            if (!command.isEmpty()) {
                command.prepend(++serial);
                const auto line = QJsonDocument(command).toJson(QJsonDocument::Compact) + '\n';
                if (process.write(line) != line.size()) return {};
            }
            QDeadlineTimer timeout(3000);
            while (!timeout.hasExpired()) {
                if (!process.canReadLine() && !process.waitForReadyRead(int(timeout.remainingTime())))
                    break;
                if (!process.canReadLine()) continue;
                const auto line = process.readLine().trimmed();
                if (line.startsWith('@')) {
                    if (!picture.call({QString::fromLatin1(line)}).toString().startsWith("data:image/jpeg;base64,"))
                        return {};
                    frame = QImage::fromData(QByteArray::fromBase64(line.mid(1)), "JPEG");
                    process.write("[\"ready\"]\n");
                    continue;
                }
                auto parsed = parse.call({QString::fromUtf8(line)});
                if (!parsed.isObject() || parsed.isError()) return {};
                const auto state = QJsonObject::fromVariantMap(parsed.toVariant().toMap());
                if (state["serial"].toInt(-1) == serial && !state["busy"].toBool() && !state["readingDetails"].toBool())
                    return state;
            }
            return {};
        };
        const auto initial = execute({});
        QVERIFY2(initial["online"].toBool(), process.readAllStandardError().constData());
        QVERIFY(initial["demo"].toBool());
        QVERIFY(!initial["running"].toBool() && frame.isNull());
        QVERIFY(initial["details"].toObject().isEmpty());
        QVERIFY(initial["firmwareUpdate"].toObject().isEmpty());
        const auto details = execute({"details"})["details"].toObject();
        QCOMPARE(details["microphone"].toObject()["level"].toInt(), 75);
        const auto checked = execute({"checkFirmware"});
        QCOMPARE(checked["firmwareUpdate"].toObject()["status"].toString(), "unlisted");
        QCOMPARE(checked["details"].toObject(), details);
        QVERIFY(!checked["running"].toBool() && !checked["canUndo"].toBool());
        auto malicious = checked;
        malicious["firmwareUpdate"] = QJsonObject{{"status", "newer"}, {"latest", "<b>4.5.6.7</b>"}};
        const auto filtered = parse.call({QString::fromUtf8(QJsonDocument(malicious).toJson())});
        QVERIFY(filtered.property("firmwareUpdate").property("latest").isUndefined());
        const auto muted = execute({"mic", "mute", 1});
        QVERIFY(muted["details"].toObject()["microphone"].toObject()["mute"].toBool());
        const auto audio = execute({"mic", "level", 34});
        const auto mic = audio["details"].toObject()["microphone"].toObject();
        QCOMPARE(mic["level"].toInt(), 34);
        QVERIFY(mic["mute"].toBool());
        QVERIFY(!audio["canUndo"].toBool());
        const auto uhd = execute({"resolution", "3840x2160@30"})["videoModes"].toObject();
        QCOMPARE(uhd["current"].toObject()["id"].toString(), "3840x2160@30");
        const auto yuv = execute({"resolution", "NV12"})["videoModes"].toObject()["current"].toObject();
        QCOMPARE(yuv["id"].toString(), "3840x2160@30");
        QCOMPARE(yuv["format"].toString(), "NV12");
        const auto zoomed = execute({"set", "zoom", 2});
        QVERIFY(zoomed["canUndo"].toBool());
        const auto moved = execute({"place", "crop", .68, .65});
        QCOMPARE(moved["controls"].toObject()["crop"].toObject()["cx"].toInt(), 2611);
        QVERIFY(execute({"undo"})["canRedo"].toBool());
        const auto saved = execute({"save", 1, "<Desk>", false});
        QCOMPARE(saved["presets"].toArray().first().toString(), "<Desk>");
        QVERIFY(execute({"mic", "mute", 0})["matches"].toArray().first().toBool());
        const auto recalled = execute({"recall", 1});
        QCOMPARE(recalled["details"].toObject()["microphone"].toObject()["mute"], QJsonValue(false));
        QVERIFY(execute({"start"})["running"].toBool());
        QCOMPARE(frame.size(), QSize(768, 432));
        QCOMPARE(execute({"stop"})["running"], QJsonValue(false));
        process.write("[\"close\"]\n");
        QVERIFY(process.waitForFinished());
        QCOMPARE(process.exitCode(), 0);
        // Malformed or out-of-range writes and repeated request IDs fail
        // closed. A caller disappearing with an open preview exits cleanly.
        for (const auto &line : QList<QByteArray>{"[1,\"mic\",\"mute\",2]", "[1,\"refresh\"]\n[1,\"undo\"]",
                                                 "[1,\"raw\",17]", QByteArray(4097, 'x')}) {
            process.start();
            QVERIFY(process.waitForStarted());
            process.write(line + '\n');
            QVERIFY(process.waitForFinished(4000));
            QCOMPARE(process.exitCode(), 2);
        }
        process.start();
        QVERIFY(process.waitForStarted());
        process.write("[1,\"start\"]\n");
        process.closeWriteChannel();
        QVERIFY(process.waitForFinished(4000));
        QCOMPARE(process.exitCode(), 0);
    }

    void syntheticPreviewFormats() {
        QImage sample(128, 72, QImage::Format_RGB32);
        sample.fill(Qt::green);
        QBuffer jpeg;
        QVERIFY(jpeg.open(QIODevice::WriteOnly));
        QVERIFY(sample.save(&jpeg, "JPEG"));
        v4l2_pix_format fmt{};
        fmt.width = sample.width();
        fmt.height = sample.height();
        fmt.pixelformat = V4L2_PIX_FMT_MJPEG;
        auto decode = [&](const QByteArray &data) {
            return decodeFrame(fmt, reinterpret_cast<const uchar *>(data.constData()), data.size());
        };
        QImage frame = decode(jpeg.data());
        QCOMPARE(frame.size(), sample.size());
        QVERIFY(frame.pixelColor(0, 0).green() > 245);
        for (auto code : {V4L2_PIX_FMT_NV12, V4L2_PIX_FMT_YUYV}) {
            fmt.pixelformat = code;
            fmt.bytesperline = fmt.width * (code == V4L2_PIX_FMT_NV12 ? 1 : 2) + 8;
            QByteArray rows(fmt.bytesperline * (code == V4L2_PIX_FMT_NV12 ? 108 : 72), char(128));
            frame = decode(rows);
            QCOMPARE(frame.size(), sample.size());
            auto mid = frame.pixelColor(50, 50);
            QVERIFY(mid.green() >= 120 && mid.green() <= 140);
            QVERIFY(qAbs(mid.green() - mid.blue()) < 4);
            QVERIFY(decode(rows.chopped(1)).isNull());
        }
        fmt.pixelformat = V4L2_PIX_FMT_BGR24;
        QVERIFY(decode(jpeg.data()).isNull());
    }

    void rapidEdits() {
        QTemporaryDir dir;
        Backend backend(true, dir.path());
        QTRY_VERIFY(backend.online());
        for (int i = 1; i <= 4; ++i)
            backend.setValue("zoom", i);
        QTRY_VERIFY(!backend.busy());
        QCOMPARE(backend.controls()["zoom"].toMap()["cur"].toDouble(), 4.);
        backend.refresh();
        QTRY_VERIFY(!backend.busy());
        QCOMPARE(backend.controls()["zoom"].toMap()["cur"].toDouble(), 4.);
    }

    void packetRoundTrip() {
        QJsonArray data{QJsonObject{{"cmd", 582}, {"text", QString(2050, QChar(0x1234))}}};
        auto packets = Protocol::encode(Protocol::Reply, 7, data, 0x12345678);
        QVERIFY(packets.size() > 2);
        QCOMPARE(packets[0].size(), 1024);
        QCOMPARE(packets[0].first(10).toHex(), "05785634120000000000");
        QCOMPARE(packets[1].first(10).toHex(), "05785634120001000000");
        QCOMPARE(packets.last()[5], char(1));
        Protocol::Decoder good(7), stale(6), lost(7);
        for (int i = 0; i < packets.size(); ++i) {
            QCOMPARE(good.feed(packets[i]), i + 1 == packets.size() ? data : QJsonArray{});
            QVERIFY(stale.feed(packets[i]).isEmpty());
            if (i != 1)
                QVERIFY(lost.feed(packets[i]).isEmpty());
        }
        auto small = Protocol::encode(Protocol::Reply, 7, {1}, 99).first();
        QVERIFY(good.feed(small.chopped(2)).isEmpty());
        small[0] = 4;
        QVERIFY(good.feed(small).isEmpty());
        QVERIFY(good.feed(Protocol::encode(Protocol::Get, 7, {1}, 99).first()).isEmpty());
    }

    void checksCameraLimits() {
        auto state = Camera::demo().state;
        QCOMPARE(state.size(), 15);
        auto update = [&](const QString &key, double number, int mode = -1) {
            return Camera::demo(state, Controls::change(state, key, number, mode));
        };
        QVERIFY(!update("zoom", 4.1).error.isEmpty());
        QVERIFY(!update("iso", -1).error.isEmpty());
        QVERIFY(!update("shutter", 2.5).error.isEmpty());
        QVERIFY(!update("wb", 9000).error.isEmpty());
        QVERIFY(!update("zoom", 2.0, 0).error.isEmpty());
        QVERIFY(!update("unknown", 0).error.isEmpty());
        QCOMPARE(update("zoom", 2).state["crop"].toObject()["cw"].toInt(), 1920);
        QCOMPARE(update("wb", 5200, 0).state["wb"].toObject()["isAuto"].toInt(), 0);
        auto patch = Controls::tone(state, 2, "phase", 45);
        auto color = Camera::demo(state, patch);
        QCOMPARE(color.state["tone"].toObject()["list"].toArray()[2].toObject()["phase"].toInt(), 45);
        QVERIFY(!Camera::demo(state, Controls::tone(state, 2, "phase", -122)).error.isEmpty());
        auto pos = Controls::position(state, "spot", 0.0, 0.5);
        QVERIFY(!Camera::demo(state, pos).error.isEmpty());
        state = update("face", 0).state;
        QCOMPARE(Camera::demo(state, pos).state["spot"].toObject()["centerX"].toInt(), 269);
        state = update("zoom", 2).state;
        auto pan = Controls::position(state, "crop", 0.99, 0.0);
        QCOMPARE(Camera::demo(state, pan).state["crop"].toObject()["cx"].toInt(), 2880);
        QJsonObject forged{{"cmd", 1}, {"cur", 1}};
        QVERIFY(!Camera::demo(state, {{"zoom", forged}}).error.isEmpty());
        QVERIFY(Controls::unpack({forged}).isEmpty());
    }

    void backendEditsAndPresets() {
        QTemporaryDir dir;
        Backend backend(true, dir.path());
        QTRY_VERIFY(!backend.busy());
        QVERIFY(backend.online());
        QCOMPARE(backend.presets().size(), 3);
        auto current = [&] { return backend.controls()["zoom"].toMap()["cur"].toDouble(); };
        backend.save(1, "Wide", false);
        QCOMPARE(backend.presets().first(), "Wide");
        QCOMPARE(backend.matches(), QVariantList({true, false, false}));
        backend.save(1, "Never", false);
        QVERIFY(!backend.error().isEmpty());
        QCOMPARE(backend.presets().first(), "Wide");
        backend.setValue("zoom", 2);
        QTRY_VERIFY(!backend.busy());
        QCOMPARE(current(), 2.);
        QCOMPARE(backend.matches(), QVariantList({false, false, false}));
        QVERIFY(backend.canUndo());
        backend.undo();
        QTRY_VERIFY(!backend.busy());
        QCOMPARE(current(), 1.);
        QCOMPARE(backend.matches().first(), true);
        QVERIFY(backend.canRedo());
        backend.redo();
        QTRY_VERIFY(!backend.busy());
        QCOMPARE(current(), 2.);
        backend.recall(1);
        QTRY_VERIFY(!backend.busy());
        QCOMPARE(current(), 1.);
        backend.setValue("zoom", 8);
        QTRY_VERIFY(!backend.busy());
        QVERIFY(!backend.error().isEmpty());
        QCOMPARE(current(), 1.);
        auto path = Presets::path("example", 1, dir.path());
        QVERIFY(write(path, "{bad"));
        backend.recall(1);
        QVERIFY(!backend.error().isEmpty());
        QCOMPARE(current(), 1.);
    }

    void deviceDiscoveryMatchesSiblings() {
        QTemporaryDir dir;
        const auto root = dir.path();
        auto usb = root + "/usb/4-1";
        auto hid = usb + "/4-1:1.4/0003:3547:0501.0001";
        QVERIFY(QDir().mkpath(hid));
        QVERIFY(QDir().mkpath(usb + "/4-1:1.0"));
        QVERIFY(QDir().mkpath(root + "/video4linux/video17"));
        QVERIFY(QDir().mkpath(root + "/hidraw/hidraw6"));
        QVERIFY(write(usb + "/idVendor", "3547"));
        QVERIFY(write(usb + "/idProduct", "0501"));
        QVERIFY(write(usb + "/serial", "example"));
        QVERIFY(write(usb + "/4-1:1.0/interface", "VenusLiv Air-CAM_example"));
        QVERIFY(write(usb + "/4-1:1.4/bInterfaceNumber", "04"));
        QVERIFY(write(hid + "/report_descriptor", QByteArray::fromHex("0602ff0901a1018505")));
        QVERIFY(write(root + "/video4linux/video17/index", "0"));
        QVERIFY(QFile::link(usb + "/4-1:1.0", root + "/video4linux/video17/device"));
        QVERIFY(QFile::link(hid, root + "/hidraw/hidraw6/device"));
        auto devices = Device::discover(root);
        QCOMPARE(devices.size(), 1);
        QCOMPARE(devices.first().hid, "/dev/hidraw6");
        QCOMPARE(devices.first().video, "/dev/video17");
        QVERIFY(QDir().mkpath(root + "/sound/card0"));
        QVERIFY(QDir().mkpath(root + "/usb/4-10/4-10:1.2"));
        QVERIFY(QFile::link(root + "/usb/4-10/4-10:1.2", root + "/sound/card0/device"));
        QVERIFY(Microphone::node(devices.first(), root).isEmpty());
        QVERIFY(QDir().mkpath(root + "/sound/card14"));
        QVERIFY(QDir().mkpath(usb + "/4-1:1.2"));
        QVERIFY(QFile::link(usb + "/4-1:1.2", root + "/sound/card14/device"));
        QCOMPARE(Microphone::node(devices.first(), root), "/dev/snd/controlC14");
        QVERIFY(QDir().mkpath(root + "/sound/card2"));
        QVERIFY(QFile::link(usb + "/4-1:1.2", root + "/sound/card2/device"));
        QVERIFY(Microphone::node(devices.first(), root).isEmpty());
        QVERIFY(write(usb + "/4-1:1.4/bInterfaceNumber", "00"));
        QVERIFY(Device::discover(root).first().hid.isEmpty());
        QVERIFY(write(usb + "/idProduct", "0007"));
        QVERIFY(Device::discover(root).isEmpty());
    }

    void firmwareListing() {
        const QByteArray header = R"(<html><h2> VenusLiv Air Download </h2>
             <div class="download-resource-item"><h4>HollyStudio</h4>
             <div class="resource-app-item-version"><h5>V9.9.9.9</h5></div></div>)";
        const QByteArray section = R"(<div class="download-resource-item"><h4>VenusLiv Air Firmware</h4>)";
        auto card = [](const QByteArray &version) {
            return R"(<div class="resource-firmware-item-version"><h5>)" + version + "</h5></div>";
        };
        const QByteArray body = section + card("V3.2.9.14") + card("VenusLiv Air V3.2.10.05")
                                + card("3.2.8.19") + "</div>";
        const QByteArray page = header + body + "</html>";
        auto release = FirmwareCheck::parse(page);
        QCOMPARE(release.state, FirmwareCheck::Listed);
        QCOMPARE(release.latest, "3.2.10.05");
        QCOMPARE(release.compare("3.2.9.19")["status"].toString(), "newer");
        QCOMPARE(release.compare("3.2.10.5")["status"].toString(), "matches");
        QCOMPARE(release.compare("3.2.10.05.0")["status"].toString(), "matches");
        QCOMPARE(release.compare("3.2.10.11")["status"].toString(), "ahead");
        QCOMPARE(release.compare("")["status"].toString(), "listed");
        QCOMPARE(release.compare("3.2.10.05-beta")["status"].toString(), "listed");
        const auto noFirmware = FirmwareCheck::parse(header + "<!--" + body + "--><script>" + body + "</script></html>");
        QCOMPARE(noFirmware.state, FirmwareCheck::Unlisted);
        QVERIFY(!noFirmware.compare("3.2.8.05").contains("latest"));
        QCOMPARE(FirmwareCheck::parse(QByteArray(page).replace("Air Download", "Air 2 Download")).state, FirmwareCheck::Invalid);
        QCOMPARE(FirmwareCheck::parse(QByteArray(page).replace("Air Firmware", "V2 Firmware")).state, FirmwareCheck::Invalid);
        QCOMPARE(FirmwareCheck::parse(QByteArray(page).replace("V3.2.9.14", "V3.2.9.14-beta")).state, FirmwareCheck::Invalid);
        QCOMPARE(FirmwareCheck::parse(header + section + "</div></html>").state, FirmwareCheck::Invalid);
        QCOMPARE(FirmwareCheck::parse(header + body).state, FirmwareCheck::Invalid);
        QCOMPARE(FirmwareCheck::parse(QByteArray(1024 * 1024, ' ') + page).state, FirmwareCheck::Invalid);
        QCOMPARE(FirmwareCheck::parse("<html>Try later</html>").state, FirmwareCheck::Invalid);
        FirmwareCheck check;
        QVERIFY(check.listing().compare("3.2.8.05").isEmpty());
        check.start(true);
        QCOMPARE(check.listing().state, FirmwareCheck::Unlisted);
        check.reset();
        QCOMPARE(check.listing().state, FirmwareCheck::Idle);
    }

    void deviceInfoIsFiltered() {
        const auto summary = Camera::describe({
            QJsonObject{{"cmd", 17}, {"enable", 1}, {"swVer", "3.2.8.05"}, {"apPwd", "private"},
                        {"sn", "private"}, {"apSsid", "private"}},
            QJsonObject{{"cmd", 561}, {"cur", 2}},
            QJsonObject{{"cmd", 568}, {"cur", 2}},
            QJsonObject{{"cmd", 581}, {"enable", 1}},
            QJsonObject{{"cmd", 590}, {"enable", 1}, {"templateList", QJsonArray{
                QJsonObject{{"name", "Cool"}, {"extra", "private"}}, QJsonObject{{"name", "<img src=private>"}}}}}
        });
        QCOMPARE(summary["firmware"].toString(), "3.2.8.05");
        QCOMPARE(summary["unavailable"].toArray(), QJsonArray{"Face auto exposure"});
        QCOMPARE(summary["profiles"].toArray(), QJsonArray{"Cool"});
        QVERIFY(!QJsonDocument(summary).toJson().contains("private"));
        QVERIFY(!Camera::describe({QJsonObject{{"cmd", 17}, {"enable", 1}, {"swVer", "private"}}}).contains("firmware"));
    }

    void cameraMixer() {
        long actual[] = {7200, 1};
        QList<int> writes;
        bool readOnly = false, wrongShape = false, ignoreWrite = false;
        const auto mixer = [&](unsigned long op, void *arg) -> int {
            if (op == SNDRV_CTL_IOCTL_ELEM_INFO) {
                auto &info = *static_cast<snd_ctl_elem_info *>(arg);
                auto name = QByteArray(reinterpret_cast<char *>(info.id.name));
                if (info.id.iface != SNDRV_CTL_ELEM_IFACE_MIXER) return -1;
                const int i = name == "Mic Volume control & mute Capture Switch";
                if (!i && name != "Mic Volume control & mute Capture Volume") return -1;
                info.id.numid = 13 + i;
                info.count = wrongShape && i ? 2 : 1;
                info.access = SNDRV_CTL_ELEM_ACCESS_READ | (readOnly ? 0 : SNDRV_CTL_ELEM_ACCESS_WRITE);
                info.type = i ? SNDRV_CTL_ELEM_TYPE_BOOLEAN : SNDRV_CTL_ELEM_TYPE_INTEGER;
                info.value.integer.max = i ? 1 : 7248;
                return 0;
            }
            auto &value = *static_cast<snd_ctl_elem_value *>(arg);
            const auto i = value.id.numid - 13;
            if (i > 1) return -1;
            if (op == SNDRV_CTL_IOCTL_ELEM_READ) value.value.integer.value[0] = actual[i];
            else if (op == SNDRV_CTL_IOCTL_ELEM_WRITE) {
                writes.append(int(i));
                if (!ignoreWrite) actual[i] = value.value.integer.value[0];
            } else return -1;
            return 0;
        };
        const auto initial = Microphone::transact(mixer);
        QCOMPARE(initial["level"].toInt(), 99);
        QVERIFY(!initial["mute"].toBool());
        QVERIFY(Microphone::transact(mixer, "level", 101).contains("error"));
        QVERIFY(Microphone::transact(mixer, "mute", 2).contains("error"));
        QVERIFY(Microphone::transact(mixer, "unknown", 0).contains("error"));
        QVERIFY(!Microphone::transact(mixer, "level", 99).contains("error"));
        wrongShape = true;
        QVERIFY(Microphone::transact(mixer, "level", 50).contains("error"));
        wrongShape = false;
        readOnly = true;
        QVERIFY(!Microphone::transact(mixer)["muteWritable"].toBool());
        QVERIFY(Microphone::transact(mixer, "mute", 1).contains("error"));
        readOnly = false;
        QVERIFY(writes.isEmpty());
        QVERIFY(Microphone::transact(mixer, "mute", 1)["mute"].toBool());
        QCOMPARE(actual[0], 7200L);
        QCOMPARE(actual[1], 0L);
        auto result = Microphone::transact(mixer, "level", 50);
        QCOMPARE(result["level"].toInt(), 50);
        QVERIFY(result["mute"].toBool());
        QCOMPARE(actual[0], 3624L);
        QCOMPARE(writes, QList<int>({1, 0}));
        ignoreWrite = true;
        QVERIFY(Microphone::transact(mixer, "mute", 0).contains("error"));
        QCOMPARE(actual[1], 0L);
    }

    void themeFallsBack() {
        QTemporaryDir dir;
        Theme theme(dir.path());
        QCOMPARE(theme.accent(), QColor("#FFD60A"));
        QCOMPARE(theme.accentForeground(), QColor("black"));
        QVERIFY(!theme.light());
        QCOMPARE(theme.radius(), 0);
    }

    void themeReadsThePalette() {
        QTemporaryDir dir;
        QVERIFY(QDir(dir.path()).mkpath("theme"));
        QVERIFY(write(dir.path() + "/theme/colors.toml", "mode = \"light\"\n"
                                                         "theme_type = \"dark\"\n"
                                                         "accent = \"#112233\"\n"
                                                         "bg = #fafafa # paper\n"
                                                         "foreground = '#202020'\n"
                                                         "color1 = \"#aa0000\"\n"));

        Theme theme(dir.path());
        QCOMPARE(theme.accent(), QColor("#112233"));
        QCOMPARE(theme.accentForeground(), QColor("white"));
        QCOMPARE(theme.background(), QColor("#fafafa"));
        QCOMPARE(theme.foreground(), QColor("#202020"));
        QCOMPARE(theme.colors().value("red").value<QColor>(), QColor("#aa0000"));
        QVERIFY(theme.light());
    }

    void panelFollowsShellSizing() {
        QTemporaryDir dir;
        QVERIFY(QDir(dir.path()).mkpath("theme"));
        QVERIFY(write(dir.filePath("theme/shell.toml"), "[font]\nbase-size = 13\n[spacing]\nscale = 1.25\n"));
        Theme theme(dir.path());
        QCOMPARE(theme.font()["body"].toInt(), 13);
        QCOMPARE(theme.scale(), 1.25 * 13 / 12.);
        const auto config = dir.filePath("shell.toml");
        QVERIFY(write(config, "[font]\nbase-size = 14 # personal\ntitle = 18\n[bar]\nbase-size = 32\n"));
        QTRY_COMPARE(theme.font()["body"].toInt(), 14);
        QCOMPARE(theme.font()["title"].toInt(), 18);
        QCOMPARE(theme.font()["large"].toInt(), 33);
        QVERIFY(write(config, "[spacing]\nscale-with-font = false\nscale = 0.85\n"));
        QTRY_COMPARE(theme.scale(), .85);
        QCOMPARE(theme.font()["body"].toInt(), 13);
        QVERIFY(QFile::remove(config));
        QTRY_VERIFY(qFuzzyCompare(theme.scale(), 1.25 * 13 / 12.));
    }

    void themeAsksHyprlandAgainOnlyWhenItReloads() {
        // The fake Hyprland lives outside the theme directory, whose changes
        // the Theme also follows.
        QTemporaryDir dir, hypr;
        const QString command = fakeHyprctl(hypr.path());
        QVERIFY(write(hypr.filePath("response.json"), "{\"int\":4}"));
        QLocalServer events;
        QVERIFY(events.listen(hypr.filePath("events.sock")));

        // Once on start, and once more when the event socket connects.
        Theme theme(dir.path(), nullptr, command, events.fullServerName());
        QTRY_VERIFY(events.hasPendingConnections());
        QLocalSocket *hyprland = events.nextPendingConnection();
        QTRY_COMPARE(lines(hypr.filePath("calls")), 2);
        QTRY_COMPARE(theme.radius(), 4);

        QVERIFY(write(hypr.filePath("response.json"), "{\"int\":10}"));
        QTest::qWait(300);
        QCOMPARE(lines(hypr.filePath("calls")), 2);
        // Events arrive in pieces; only a whole configreloaded line counts.
        hyprland->write("activewindow>>kitty,~\nconfigrel");
        hyprland->flush();
        QTest::qWait(100);
        QCOMPARE(lines(hypr.filePath("calls")), 2);
        hyprland->write("oaded>>\n");
        QTRY_COMPARE(theme.radius(), 10);
        QCOMPARE(lines(hypr.filePath("calls")), 3);
    }

    void themeReachesHyprlandOnceItListens() {
        QTemporaryDir dir, hypr;
        const QString command = fakeHyprctl(hypr.path());
        QVERIFY(write(hypr.filePath("response.json"), "{\"int\":4}"));
        Theme theme(dir.path(), nullptr, command, hypr.filePath("events.sock"));
        QTRY_COMPARE(theme.radius(), 4);

        QVERIFY(write(hypr.filePath("response.json"), "{\"int\":8}"));
        QLocalServer events;
        QVERIFY(events.listen(hypr.filePath("events.sock")));
        QTRY_VERIFY_WITH_TIMEOUT(events.hasPendingConnections(), 5000);
        QTRY_COMPARE(theme.radius(), 8);
    }

    void translatorFallsBackToEnglish() {
        QTemporaryDir dir;
        Translator translator(dir.path() + "/language", dir.path());
        QCOMPARE(translator.language(), QString("en"));
        QVERIFY(translator.translate("Main", "Save").isNull());
    }

    void translatorFollowsTheLanguageFile() {
        QTemporaryDir dir;
        QVERIFY(write(dir.path() + "/language", "pt-BR\n"));
        QVERIFY(write(dir.path() + "/pt.json", R"({"Save": "Guardar", "Open": "Abrir"})"));
        QVERIFY(write(dir.path() + "/pt-BR.json", R"({"Save": "Salvar"})"));

        Translator translator(dir.path() + "/language", dir.path());
        QCOMPARE(translator.language(), QString("pt-BR"));
        QCOMPARE(translator.translate("Main", "Save"), QString("Salvar"));
        QCOMPARE(translator.translate("Main", "Open"), QString("Abrir"));
        QVERIFY(translator.translate("Main", "Quit").isNull());
    }

    void translatorSeesAFirstPick() {
        // Before the first pick there is no ~/.config/omarchy to watch.
        QTemporaryDir dir;
        QVERIFY(write(dir.path() + "/da.json", R"({"Save": "Gem"})"));
        Translator translator(dir.path() + "/omarchy/language", dir.path());
        QVERIFY(QDir(dir.path()).mkpath("omarchy"));
        QVERIFY(write(dir.path() + "/omarchy/language", "da\n"));
        QTRY_COMPARE(translator.translate("Main", "Save"), QString("Gem"));
    }

    void translatorPicksPluralForms() {
        QTemporaryDir dir;
        QVERIFY(write(dir.path() + "/language", "ru\n"));
        QVERIFY(write(dir.path() + "/en.json", R"({"%n clips": {"one": "%n clip", "other": "%n clips"},
                                                   "%n files": {"one": "%n file", "other": "%n files"}})"));
        QVERIFY(write(dir.path() + "/ru.json", R"({"%n clips": {"one": "%n клип", "few": "%n клипа", "many": "%n клипов", "other": "%n клипа"}})"));

        Translator translator(dir.path() + "/language", dir.path());
        QCOMPARE(translator.translate("Main", "%n clips", nullptr, 21), QString("%n клип"));
        QCOMPARE(translator.translate("Main", "%n clips", nullptr, 22), QString("%n клипа"));
        QCOMPARE(translator.translate("Main", "%n clips", nullptr, 25), QString("%n клипов"));
        // An untranslated counted string falls back to English, with English rules.
        QCOMPARE(translator.translate("Main", "%n files", nullptr, 21), QString("%n files"));
    }

    void englishCatalogListsEveryString() {
        // en.json is what translators work from: every text the sources
        // translate is in it, as itself or, when counted, as its English
        // plural forms, and nothing else is.
        const QString sources = QFileInfo(QFINDTESTDATA("../src/Main.qml")).absolutePath();
        QStringList problems;
        const QMap<QString, bool> used = translatables(sources, &problems);
        const QJsonObject english = readCatalog(sources + "/i18n/en.json");
        for (auto it = used.begin(); it != used.end(); ++it) {
            const QJsonValue value = english.value(it.key());
            if (value.isUndefined())
                problems << "missing from en.json: " + it.key();
            else if (it.value() && (value.toObject().keys() != QStringList{"one", "other"}
                                    || value.toObject().value("other").toString() != it.key()))
                problems << "counted, so needs its one and other forms: " + it.key();
            else if (!it.value() && value.toString() != it.key())
                problems << "should be itself: " + it.key();
        }
        for (const QString &key : english.keys())
            if (!used.contains(key))
                problems << "in en.json but no source translates it: " + key;
        QVERIFY2(problems.isEmpty(), qPrintable(problems.join('\n')));
    }

    void catalogsMatchTheEnglishOne() {
        // A catalog may lack a string (it shows in English meanwhile), but what
        // it has translates something in en.json, with the same placeholders,
        // and a counted string has every form its language uses.
        const QString folder = QFileInfo(QFINDTESTDATA("../src/i18n/en.json")).absolutePath();
        const QJsonObject english = readCatalog(folder + "/en.json");
        QStringList problems;
        for (const QFileInfo &file : QDir(folder).entryInfoList({"*.json"}, QDir::Files)) {
            const QString code = file.completeBaseName();
            const QJsonObject catalog = readCatalog(file.filePath());
            if (catalog.isEmpty())
                problems << code + ": not a JSON object, or empty";
            // Some languages reach a form only at a million ("many" in French).
            QSet<QString> categories{"other", Translator::pluralCategory(code, 1000000)};
            for (long long n = 0; n <= 1000; ++n)
                categories << Translator::pluralCategory(code, n);
            for (auto it = catalog.begin(); it != catalog.end(); ++it) {
                const QString where = code + ": " + it.key() + ": ";
                const QJsonValue source = english.value(it.key());
                if (source.isUndefined()) {
                    problems << where + "not in en.json";
                } else if (source.isString()) {
                    if (!it.value().isString() || it.value().toString().isEmpty())
                        problems << where + "needs a translation";
                    else if (placeholders(it.value().toString()) != placeholders(it.key()))
                        problems << where + "has other placeholders than the English";
                } else {
                    const QJsonObject forms = it.value().toObject();
                    const QStringList wanted = placeholders(source.toObject().value("other").toString());
                    for (const QString &category : categories)
                        if (forms.value(category).toString().isEmpty())
                            problems << where + "needs its " + category + " form";
                    // A form other than "other" may say its number in words.
                    for (auto form = forms.begin(); form != forms.end(); ++form) {
                        const QStringList has = placeholders(form.value().toString());
                        QStringList needed = wanted;
                        if (form.key() != "other")
                            needed.removeIf([&](const QString &p) { return p.endsWith('n') && !has.contains(p); });
                        if (has != needed)
                            problems << where + form.key() + " has other placeholders than the English";
                    }
                }
            }
        }
        QVERIFY2(problems.isEmpty(), qPrintable(problems.join('\n')));
    }

private:
    enum class Host { Window, Panel, Dropdown };

    static void moveZoomSlider(QQuickWindow *window, Backend &backend, double zoom) {
        auto *slider = item(window->contentItem(), "zoomSlider");
        QVERIFY(slider && slider->isVisible() && slider->isEnabled());
        auto *handle = slider->property("handle").value<QQuickItem *>();
        QVERIFY(handle);
        const double minimum = slider->property("from").toDouble();
        const double fraction = (zoom - minimum) / (slider->property("to").toDouble() - minimum);
        const double x = handle->width() / 2 + fraction * (slider->width() - handle->width());
        const auto point = slider->mapToScene(QPointF(x, slider->height() / 2)).toPoint();
        QTest::mouseClick(window, Qt::LeftButton, Qt::NoModifier, point);
        QTRY_VERIFY(!backend.busy());
        QTRY_COMPARE(backend.controls()["zoom"].toMap()["cur"].toDouble(), zoom);
    }

    template<class Exercise>
    void withWindow(Exercise exercise, Host host = Host::Window) {
        // A temp language and theme, so the test never depends on the desktop's.
        QTemporaryDir dir;
        if (host != Host::Window)
            QVERIFY(write(dir.filePath("shell.toml"), "[font]\nbase-size = 14\n"));
        Translator translator(dir.path() + "/language");
        QCoreApplication::installTranslator(&translator);
        Theme theme(dir.path());
        Backend backend(true, dir.path());
        Preview preview(backend);
        QTRY_VERIFY(backend.online());

        QStringList warnings;
        QQmlApplicationEngine engine;
        connect(&engine, &QQmlEngine::warnings, this, [&](const QList<QQmlError> &errors) {
            for (const auto &error : errors)
                warnings << error.toString();
        });
        engine.rootContext()->setContextProperty("translator", &translator);
        engine.rootContext()->setContextProperty("theme", &theme);
        engine.rootContext()->setContextProperty("backend", &backend);
        engine.rootContext()->setContextProperty("preview", &preview);
        engine.setInitialProperties({{"panelMode", host == Host::Panel}});
        engine.load(QUrl("qrc:/Main.qml"));
        QVERIFY(!engine.rootObjects().isEmpty());
        auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
        QVERIFY(window);
        QVERIFY(QTest::qWaitForWindowExposed(window));
        window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(window));

        if (host == Host::Dropdown) {
            // The bar supplies 406 logical pixels inside the shell padding
            // at a 14 px base font. Keep the host resizable for shorter screens.
            auto *controls = item(window->contentItem(), "venusControls");
            QVERIFY(controls);
            QVERIFY(controls->setProperty("dropdown", true));
            QVERIFY(controls->setProperty("panelMode", true));
            window->resize(406, 900);
            QTRY_VERIFY(item(controls, "mode2") && item(controls, "mode2")->width() > 1);
        }
        auto click = [&](const QString &name) {
            auto *control = item(window->contentItem(), name);
            QVERIFY2(control, qPrintable(name));
            QVERIFY2(control->isVisible(), qPrintable(name));
            QVERIFY2(control->isEnabled(), qPrintable(name));
            QVERIFY2(window->contentItem()->boundingRect().contains(
                         control->mapToScene(control->boundingRect().center())), qPrintable(name));
            QTest::mouseClick(window, Qt::LeftButton, Qt::NoModifier,
                              control->mapToScene(control->boundingRect().center()).toPoint());
            QTRY_VERIFY(!backend.busy());
        };
        exercise(window, backend, preview, theme, click);
        QVERIFY2(warnings.isEmpty(), qPrintable(warnings.join('\n')));
        QCoreApplication::removeTranslator(&translator);
    }

private slots:
    void windowLoadsAndAnswersTheKeyboard() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &preview, Theme &theme, auto click) {
            auto *button = item(window->contentItem(), "previewToggle");
            QVERIFY(button);
            QVERIFY(button->isVisible());
            QCOMPARE(window->color(), theme.background());
            QVERIFY(!window->property("devicePage").toBool());
            QVERIFY(item(window->contentItem(), "imageDials")->isVisible());
            QVERIFY(item(window->contentItem(), "isoSlider")->isVisible());
            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(preview.live());
            QTest::keyClick(window, Qt::Key_G);
            QCOMPARE(window->property("grid").toBool(), true);
            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(!preview.live());
            click("zoomPlus");
            QTRY_VERIFY(backend.canUndo());
            QCOMPARE(backend.controls()["zoom"].toMap()["cur"].toDouble(), 1.1);
            QTest::keyClick(window, Qt::Key_Z, Qt::ControlModifier);
            QTRY_VERIFY(backend.canRedo());
            QTest::keyClick(window, Qt::Key_Z, Qt::ControlModifier | Qt::ShiftModifier);
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(backend.controls()["zoom"].toMap()["cur"].toDouble(), 1.1);
            QTest::keyClick(window, Qt::Key_Z, Qt::ControlModifier);
            QTRY_VERIFY(backend.canRedo());
            QTest::keyClick(window, Qt::Key_C);
            QTRY_VERIFY(item(window->contentItem(), "wbSlider")->hasActiveFocus());
            QTest::qWait(50);
            click("contrastSlider");
            // An odd-width track has no integer coordinate at its exact midpoint.
            const auto contrast = [&] { return backend.controls()["contrast"].toMap()["cur"].toInt(); };
            QVERIFY(qAbs(contrast()) <= 1);
            if (contrast() != 0) {
                QTest::keyClick(window, contrast() > 0 ? Qt::Key_Left : Qt::Key_Right);
                QTRY_VERIFY(!backend.busy());
            }
            QCOMPARE(contrast(), 0);
            click("wbAuto");
            QCOMPARE(backend.controls()["wb"].toMap()["isAuto"].toInt(), 0);
            click("mixerToggle");
            QTRY_VERIFY(backend.controls()["tone"].toMap()["open"].toBool());
            QTest::keyClick(window, Qt::Key_F);
            QTRY_VERIFY(item(window->contentItem(), "zoomSlider")->hasActiveFocus());
            QTest::keyClick(window, Qt::Key_1, Qt::ControlModifier);
            auto *dialog = window->findChild<QObject *>("saveDialog");
            QVERIFY(dialog);
            QTRY_VERIFY(dialog->property("opened").toBool());
            QTest::keyClick(window, Qt::Key_Q);
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_COMPARE(backend.presets().first(), QString("q"));
            QTRY_VERIFY(!dialog->property("visible").toBool());
            QVERIFY(window->isVisible());

            auto *help = window->findChild<QObject *>("help");
            QTest::keyClick(window, '?');
            QTRY_VERIFY(help->property("opened").toBool());
            // A Material popup animates out: `opened` drops at once, `visible` after.
            QTest::keyClick(window, Qt::Key_Escape);
            QTRY_VERIFY(!help->property("visible").toBool());
        });
    }

    void dividerSpacing() {
        withWindow([](QQuickWindow *window, Backend &, Preview &, Theme &, auto click) {
            const auto find = [&](const QString &name) { return item(window->contentItem(), name); };
            // Check the rendered distances, including gaps supplied by a
            // different layout above a section's first divider.
            const auto check = [&](const char *name, const char *previous = nullptr) {
                auto *line = find(name);
                QVERIFY2(line && line->isVisible(), name);
                const auto siblings = line->parentItem()->childItems();
                const auto index = siblings.indexOf(line);
                auto *above = previous ? find(previous) : siblings.value(index - 1);
                auto *below = siblings.value(index + 1);
                QVERIFY2(above && below && above->isVisible() && below->isVisible(), name);
                QTRY_COMPARE(above->mapToItem(line, QPointF(0, above->height())).y(), -36.);
                QCOMPARE(below->mapToItem(line, QPointF()).y() - line->height(), 36.);
            };
            auto *header = find("cameraHeader");
            auto *track = find("zoomSlider");
            QVERIFY(header && track && !find("cameraDivider"));
            QTRY_COMPARE(track->mapToItem(header, QPointF(0, track->height())).y(), -36.);
            QVERIFY(!find("zoomTo1") && !find("zoomTo2"));
            check("imageDivider", "deviceButton");
            check("presetsDivider", "mixerToggle");
            QVERIFY(!find("refreshButton") && !find("helpButton"));
            click("deviceButton");
            QTRY_VERIFY(find("formatMJPG") && find("formatMJPG")->isVisible());
            // The microphone arrives in the asynchronous device inventory.
            QTRY_VERIFY(find("muteToggle") && find("muteToggle")->isVisible());
            check("microphoneDivider", "formatMJPG");
            check("deviceDivider", "muteToggle");
            QTest::keyClick(window, '?');
            QTRY_VERIFY(find("shortcutsDivider") && find("shortcutsDivider")->isVisible());
            check("shortcutsDivider");
        }, Host::Dropdown);
    }

    void dropdownButtonEdges() {
        withWindow([](QQuickWindow *window, Backend &, Preview &, Theme &, auto) {
            auto *controls = item(window->contentItem(), "venusControls");
            auto *scroll = item(window->contentItem(), "settingsScroll");
            QVERIFY(controls && scroll);
            // At fractional scales the clip and a one-pixel outline can
            // round in opposite directions. Leave space on both sides,
            // including when a short display needs vertical scrolling.
            for (int height : {900, 720, 420}) {
                window->resize(406, height);
                QTRY_COMPARE(scroll->property("contentHeight").toReal() > scroll->height(), height < 900);
                QCOMPARE(scroll->property("contentWidth").toReal(), scroll->width());
                for (const auto *name : {"mode0", "mode2", "apertureSlider", "wbSlider", "evSlider",
                                         "sharpnessSlider", "preset0", "preset2"}) {
                    auto *button = item(controls, name);
                    QVERIFY2(button && button->isVisible(), name);
                    const auto rect = button->mapRectToItem(scroll, button->boundingRect());
                    QVERIFY2(rect.left() >= 1 && rect.right() <= scroll->width() - 1, name);
                }
            }
        }, Host::Dropdown);
    }

    void dropdownAdjustsInPlace() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &preview, Theme &, auto click) {
            const auto find = [&](const QString &name) { return item(window->contentItem(), name); };
            const auto visible = [&](const QString &name) { return find(name) && find(name)->isVisible(); };
            const auto value = [&](const QString &key) { return backend.controls()[key].toMap()["cur"].toDouble(); };
            auto *scroll = find("settingsScroll");
            QVERIFY(scroll);
            QTRY_VERIFY(scroll->property("contentHeight").toReal() <= scroll->height());
            for (const auto *name : {"mode0", "zoomSlider", "apertureSlider", "shutterSlider", "isoSlider",
                                     "evSlider", "wbSlider", "contrastSlider", "saturationSlider",
                                     "sharpnessSlider", "lockToggle", "mixerToggle", "faceToggle", "preset2"}) {
                QVERIFY2(visible(name), name);
                auto *control = find(name);
                QVERIFY2(scroll->boundingRect().contains(control->mapRectToItem(scroll, control->boundingRect())), name);
            }
            QVERIFY(!visible("cropPad") && !visible("backButton"));
            QVERIFY(!preview.running() && backend.details().isEmpty());
            click("isoSlider");
            QVERIFY(value("iso") != 5.);
            QCOMPARE(backend.controls()["iso"].toMap()["isAuto"].toInt(), 1);
            click("contrastSlider");
            QVERIFY(qAbs(value("contrast")) <= 1);
            click("isoAuto");
            QCOMPARE(backend.controls()["iso"].toMap()["isAuto"].toInt(), 0);
            moveZoomSlider(window, backend, 2.);
            QTRY_VERIFY(visible("cropPad") && find("cropMap")->width() > 1);
            QVERIFY(visible("isoSlider") && visible("preset2") && !visible("backButton"));
            QVERIFY(!preview.running());
            QTest::keyClick(window, Qt::Key_F);
            QTRY_VERIFY(find("cropMap")->hasActiveFocus());
            QTest::keyClick(window, Qt::Key_Right);
            QTRY_VERIFY(!backend.busy());
            QVERIFY(backend.controls()["crop"].toMap()["cx"].toInt() > 1920);
            // An 1800 px display at 160% leaves about 1055 logical pixels
            // for the panel after the bar, border and padding.
            window->resize(406, 1055);
            click("previewToggle");
            QTRY_VERIFY(preview.live());
            QTRY_VERIFY(find("cropMap")->width() <= 220);
            click("faceToggle");
            QTRY_VERIFY(visible("centerFocus") && visible("monitor") && visible("cropPad"));
            // Showing both preview and crop needs vertical scrolling. The
            // preview must stay in place as focus moves to the last preset.
            QTRY_VERIFY(scroll->property("contentHeight").toReal() > scroll->height());
            auto *monitor = find("monitor");
            const auto position = monitor->mapToScene(QPointF());
            auto *preset = find("preset2");
            preset->forceActiveFocus(Qt::TabFocusReason);
            QTRY_VERIFY(preset->hasActiveFocus() && preset->property("visualFocus").toBool());
            QTRY_VERIFY(scroll->property("contentY").toReal() > 0);
            QTRY_VERIFY(scroll->boundingRect().contains(preset->mapRectToItem(scroll, preset->boundingRect())));
            QCOMPARE(monitor->mapToScene(QPointF()), position);
            find("zoomReadout")->forceActiveFocus(Qt::TabFocusReason);
            QTRY_COMPARE(scroll->property("contentY").toReal(), 0.);
            click("centerFocus");
            click("previewToggle");
            QTRY_VERIFY(!preview.live());
            moveZoomSlider(window, backend, 1.);
            QTRY_VERIFY(!visible("cropPad"));
            QTRY_VERIFY(scroll->property("contentHeight").toReal() <= scroll->height());
            QTest::keyClick(window, Qt::Key_D);
            QTRY_VERIFY(visible("devicePane"));
            QTest::keyClick(window, Qt::Key_E);
            QTRY_VERIFY(visible("apertureSlider") && find("apertureSlider")->hasActiveFocus());
            QVERIFY(!visible("devicePane"));
            QTest::keyClick(window, Qt::Key_Right);
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(value("aperture"), 6.);
        }, Host::Dropdown);
    }

    void floatingPanel() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &preview, Theme &theme, auto click) {
            const auto find = [&](const QString &name) { return item(window->contentItem(), name); };
            const auto visible = [&](const QString &name) { return find(name) && find(name)->isVisible(); };
            QCOMPARE(theme.font()["body"].toInt(), 14);
            QCOMPARE(window->width(), 436);
            QCOMPARE(window->minimumWidth(), window->maximumWidth());
            QVERIFY(visible("imageDials"));
            QVERIFY(visible("cameraIcon"));
            QVERIFY(visible("preset2"));
            QVERIFY(!visible("monitor"));
            auto *scroll = find("settingsScroll");
            QVERIFY(scroll);
            QTRY_COMPARE(window->height(), qMin(window->property("availableHeight").toInt(),
                                                window->property("naturalHeight").toInt()));
            auto *picker = window->findChild<QObject *>("valuePicker");
            QVERIFY(picker);
            for (const auto key : {"aperture", "iso", "shutter", "wb", "contrast", "saturation", "sharpness", "ev"}) {
                QVERIFY(visible(QString(key) + "Slider"));
                click(QString(key) + "Readout");
                QTRY_VERIFY(picker->property("opened").toBool());
                QTest::keyClick(window, Qt::Key_Escape);
                QTRY_VERIFY(!picker->property("visible").toBool());
            }
            QVERIFY(!backend.canUndo());
            click("lockToggle");
            QCOMPARE(backend.controls()["lock"].toMap()["cur"].toInt(), 1);
            click("faceToggle");
            QCOMPARE(backend.controls()["face"].toMap()["cur"].toInt(), 0);
            QTRY_VERIFY(visible("centerFocus"));
            QVERIFY(visible("preset2") && visible("previewToggle"));
            click("previewToggle");
            QTRY_VERIFY(preview.live() && visible("monitor"));
            QTRY_VERIFY(visible("focusPad") && find("focusPad")->property("enabled").toBool());
            QTest::qWait(40);
            click("focusPad");
            click("faceToggle");
            QTRY_VERIFY(!find("focusPad")->property("enabled").toBool() && !visible("centerFocus"));
            click("previewToggle");
            QTRY_VERIFY(!preview.live());
        }, Host::Panel);
    }

    void editExactValues() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &, Theme &, auto click) {
            auto *picker = window->findChild<QObject *>("valuePicker");
            QVERIFY(picker);
            auto open = [&] { return picker->property("opened").toBool(); };
            auto closed = [&] { return !picker->property("visible").toBool(); };
            auto current = [&](const QString &key) { return backend.controls()[key].toMap()["cur"].toDouble(); };
            click("zoomReadout");
            QTRY_VERIFY(open());
            auto *input = item(window->contentItem(), "valueInput");
            QVERIFY(input);
            QTRY_VERIFY(input->hasActiveFocus());
            input->setProperty("text", "4.2");
            window->resize(436, 514);
            QTest::qWait(50);
            QVERIFY(open() && input->hasActiveFocus());
            QCOMPARE(input->property("text").toString(), QString("4.2"));
            auto *apply = item(window->contentItem(), "valueApply");
            QVERIFY(apply && !apply->isEnabled());
            QTest::keyClick(window, Qt::Key_Escape);
            QTRY_VERIFY(closed());
            QCOMPARE(current("zoom"), 1.0);
            QVERIFY(!backend.canUndo());

            QTest::keyClick(window, Qt::Key_Z);
            QTRY_VERIFY(open() && input->hasActiveFocus());
            QTest::keyClick(window, Qt::Key_2);
            QTest::keyClick(window, Qt::Key_Period);
            QTest::keyClick(window, Qt::Key_4);
            QCOMPARE(input->property("text").toString(), QString("2.4"));
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_VERIFY(closed() && !backend.busy());
            QCOMPARE(current("zoom"), 2.4);

            click("zoomReadout");
            QTRY_VERIFY(open());
            click("valueDefault");
            QTRY_VERIFY(closed() && !backend.busy());
            QCOMPARE(current("zoom"), 1.);
            backend.undo();
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(current("zoom"), 2.4);
            window->resize(436, 700);
            QTest::qWait(50);

            click("shutterReadout");
            QTRY_VERIFY(open());
            click("choice4");
            QTRY_VERIFY(closed());
            QCOMPARE(current("shutter"), 4.);
            QCOMPARE(backend.controls()["shutter"].toMap()["isAuto"].toInt(), 1);
            click("shutterReadout");
            QTRY_VERIFY(open());
            click("valueDefault");
            QTRY_VERIFY(closed() && !backend.busy());
            QCOMPARE(current("shutter"), 0.);
            backend.undo();
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(current("shutter"), 4.);
            QTest::keyClick(window, Qt::Key_I);
            QTRY_VERIFY(open());
            QTest::keyClick(window, Qt::Key_Down);
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_VERIFY(closed() && !backend.busy());
            QCOMPARE(current("iso"), 6.);
            QCOMPARE(backend.controls()["iso"].toMap()["isAuto"].toInt(), 1);
            QTest::keyClick(window, Qt::Key_Z, Qt::ControlModifier);
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(current("iso"), 5.);
            QCOMPARE(backend.controls()["iso"].toMap()["isAuto"].toInt(), 0);
        });
    }

    void devicePage() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &preview, Theme &, auto click) {
            const auto find = [&](const QString &name) { return item(window->contentItem(), name); };
            const auto mic = [&] { return backend.details()["microphone"].toMap(); };
            const auto mode = [&] { return preview.videoModes()["current"].toMap(); };
            QVERIFY(backend.details().isEmpty());
            click("deviceButton");
            QTRY_VERIFY(window->property("devicePage").toBool());
            QTRY_COMPARE(mic()["level"].toInt(), 75);
            QTRY_VERIFY(find("formatYUYV") && find("formatYUYV")->isVisible());
            QTest::qWait(50);
            QVERIFY(backend.firmwareUpdate().isEmpty());
            QCOMPARE(find("firmwareInstalled")->property("value").toString(), "3.2.8.05");
            QVERIFY(!find("firmwareStatus")->isVisible() && !find("firmwareSteps")->isVisible());
            click("firmwareCheck");
            QTRY_VERIFY(find("firmwareStatus")->isVisible() && find("firmwareSteps")->isVisible());
            QCOMPARE(backend.firmwareUpdate()["status"].toString(), "unlisted");
            QCOMPARE(find("devicePane")->property("guide").toUrl(), QUrl(FirmwareCheck::Guide));
            QVERIFY(find("firmwareGuide")->isEnabled() && !preview.running());
            QCOMPARE(mic()["level"].toInt(), 75);
            click("muteToggle");
            QTRY_VERIFY(!backend.readingDetails());
            QVERIFY(mic()["mute"].toBool());
            click("micMinus");
            QTRY_VERIFY(!backend.readingDetails());
            QCOMPARE(mic()["level"].toInt(), 74);
            QVERIFY(mic()["mute"].toBool());
            QVERIFY(!backend.canUndo());
            click("formatYUYV");
            QCOMPARE(mode()["format"].toString(), "YUYV");
            QTest::keyClick(window, Qt::Key_R);
            QTRY_VERIFY(!backend.busy() && !backend.readingDetails());
            QCOMPARE(mode()["format"].toString(), "YUYV");
            QVERIFY(mic()["mute"].toBool());
            QTest::keyClick(window, Qt::Key_Escape);
            QTRY_VERIFY(!window->property("devicePage").toBool());
            preview.setResolution("3840x2160@30");
            QTest::keyClick(window, Qt::Key_D);
            QTRY_VERIFY(!backend.readingDetails());
            QVERIFY(window->property("devicePage").toBool());
            QTRY_VERIFY(!find("formatYUYV") || !find("formatYUYV")->isVisible());
            QTest::qWait(60);
            click("formatNV12");
            QCOMPARE(mode()["format"].toString(), "NV12");
            QCOMPARE(mode()["id"].toString(), "3840x2160@30");
            click("backButton");
            QVERIFY(!window->property("devicePage").toBool());
        }, Host::Panel);
    }

    void resolutionPicker() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &preview, Theme &, auto click) {
            auto mode = [&] { return preview.videoModes()["current"].toMap()["id"].toString(); };
            auto *picker = window->findChild<QObject *>("valuePicker");
            QVERIFY(picker);
            QCOMPARE(mode(), "1920x1080@30");
            click("resolutionSummary");
            QTRY_VERIFY(picker->property("opened").toBool());
            QTest::keyClick(window, Qt::Key_Down);
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_VERIFY(!picker->property("visible").toBool());
            QCOMPARE(mode(), "1920x1080@60");
            QVERIFY(!preview.running());
            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(preview.live());
            QTest::keyClick(window, Qt::Key_V);
            QTRY_VERIFY(picker->property("opened").toBool());
            QTest::keyClick(window, Qt::Key_Down);
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_VERIFY(!picker->property("visible").toBool());
            QCOMPARE(mode(), "3840x2160@30");
            QVERIFY(preview.running() && preview.live());
            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(!preview.live());
            QTest::keyClick(window, Qt::Key_R);
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(mode(), "3840x2160@30");
            QVERIFY(!backend.canUndo());
        }, Host::Panel);
    }

    void framingWhileCameraIsBusy() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &, Theme &, auto) {
            QTest::keyClick(window, Qt::Key_F);
            QTest::qWait(50);
            moveZoomSlider(window, backend, 2.);
            auto *box = item(window->contentItem(), "cropRegion");
            auto *map = item(window->contentItem(), "cropMap");
            QVERIFY(box && map);
            QTRY_VERIFY(qAbs(box->width() - map->width() / 2) < .1);
            auto center = [&] { return box->mapToItem(map, box->boundingRect().center()); };
            auto start = center();

            // Hold the demo camera's worker until after both drops. Qt keeps
            // delivering pointer events and rendering while the reply is late.
            auto *pool = QThreadPool::globalInstance();
            const int limit = pool->maxThreadCount();
            pool->setMaxThreadCount(1);
            QSemaphore started, gate;
            auto worker = QtConcurrent::run([&] {
                started.release();
                gate.acquire();
            });
            const auto resume = qScopeGuard([&] {
                gate.release();
                worker.waitForFinished();
                pool->setMaxThreadCount(limit);
            });
            QVERIFY(started.tryAcquire(1, 2000));

            QList<QPointF> positions;
            QObject observer;
            connect(box, &QQuickItem::xChanged, &observer, [&] { positions << center(); });
            connect(box, &QQuickItem::yChanged, &observer, [&] { positions << center(); });
            const auto grab = box->mapToScene(box->boundingRect().center() + QPointF(-25, 6)).toPoint();
            QTest::mousePress(window, Qt::LeftButton, Qt::NoModifier, grab);
            for (int step = 1; step <= 8; ++step) {
                const QPoint delta(3 * step, step);
                QTest::mouseMove(window, grab + delta);
                QVERIFY(QLineF(center(), start + delta).length() < .2);
                QVERIFY(!backend.busy());
            }
            const auto dropped = center();
            QTest::mouseRelease(window, Qt::LeftButton, Qt::NoModifier, grab + QPoint(24, 8));
            QVERIFY(backend.busy());
            QTest::qWait(90);
            const double recoil = QLineF(dropped, center()).length();
            QVERIFY2(recoil < .2, qPrintable(QString("Box moved %1 px on release").arg(recoil)));
            const auto again = box->mapToScene(box->boundingRect().center() + QPointF(31, -8)).toPoint();
            QTest::mousePress(window, Qt::LeftButton, Qt::NoModifier, again);
            QTest::mouseMove(window, again + QPoint(16, 6));
            QTest::mouseRelease(window, Qt::LeftButton, Qt::NoModifier, again + QPoint(16, 6));
            const auto secondDrop = start + QPoint(40, 14);
            QVERIFY(QLineF(center(), secondDrop).length() < .2);
            // Nudges must build on the last drop even while readback is blocked.
            QTest::keyClick(window, Qt::Key_Right);
            QTest::keyClick(window, Qt::Key_Right);
            QTest::keyClick(window, Qt::Key_Down);
            const auto target = secondDrop + QPointF(map->width() * .05, map->height() * .025);
            QVERIFY(QLineF(center(), target).length() < .2);
            gate.release();
            QTRY_VERIFY(!backend.busy());
            QVERIFY(backend.error().isEmpty());
            QVERIFY(QLineF(center(), target).length() < .2);
            // Neither a grab, a drop nor an intermediate reply should move
            // either axis back, even transiently inside a mouse event.
            for (int i = 1; i < positions.size(); ++i) {
                QVERIFY(positions[i].x() >= positions[i - 1].x() - .2);
                QVERIFY(positions[i].y() >= positions[i - 1].y() - .2);
            }
            // Only the initial move and the most recent target went to the camera.
            backend.undo();
            QTRY_VERIFY(!backend.busy());
            QVERIFY(QLineF(center(), dropped).length() < .2);
            backend.redo();
            QTRY_VERIFY(!backend.busy());
            QVERIFY(QLineF(center(), target).length() < .2);
        }, Host::Panel);
    }

    void compactFramingAndPresets() {
        withWindow([](QQuickWindow *window, Backend &backend, Preview &preview, Theme &, auto click) {
            window->resize(614, 1240);
            QTRY_VERIFY(window->property("compact").toBool());
            QTest::keyClick(window, Qt::Key_F);
            QTest::qWait(60);
            auto *map = item(window->contentItem(), "cropMap");
            auto *pad = item(window->contentItem(), "cropPad");
            auto *region = item(window->contentItem(), "cropRegion");
            auto *scroller = item(window->contentItem(), "settingsScroll");
            QVERIFY(map && pad && region && scroller);
            auto fits = [&] {
                return scroller->property("contentHeight").toReal() <= scroller->height() + 1;
            };
            QTRY_VERIFY(fits());
            auto x = [&] { return backend.controls()["crop"].toMap()["cx"].toInt(); };
            QVERIFY(!pad->isVisible());
            moveZoomSlider(window, backend, 2.);
            QTRY_VERIFY(pad->isVisible() && pad->property("enabled").toBool());
            click("cropRight");
            QVERIFY(x() > 1920);
            click("cropCenter");
            QCOMPARE(x(), 1920);
            auto grab = region->boundingRect().center() + QPointF(-30, 5);
            auto point = region->mapToScene(grab).toPoint();
            QTest::mousePress(window, Qt::LeftButton, Qt::NoModifier, point);
            QTest::mouseMove(window, point + QPoint(20, 0));
            QTest::mouseRelease(window, Qt::LeftButton, Qt::NoModifier, point + QPoint(20, 0));
            QTRY_VERIFY(!backend.busy());
            QVERIFY(x() > 1920);
            QVERIFY(qAbs((x() - 1920) * map->width() / 3840. - 20.) < 1.);
            // A gesture beyond the map stays pinned to the edge on release.
            point = region->mapToScene(grab).toPoint();
            auto corner = map->mapToScene(QPointF(-8, -8)).toPoint();
            QTest::mousePress(window, Qt::LeftButton, Qt::NoModifier, point);
            QTest::mouseMove(window, corner);
            QCOMPARE(region->position(), QPointF());
            QTest::mouseRelease(window, Qt::LeftButton, Qt::NoModifier, corner);
            QCOMPARE(region->position(), QPointF());
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(region->position(), QPointF());
            QCOMPARE(x(), 960);
            QTest::keyClick(window, Qt::Key_Left);
            QVERIFY(!backend.busy());
            QTest::keyClick(window, Qt::Key_Home);
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(x(), 1920);

            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(preview.live());
            QTest::qWait(60);
            QTRY_VERIFY(fits());
            click("zoomPlus");
            QCOMPARE(backend.controls()["zoom"].toMap()["cur"].toDouble(), 2.1);
            QTest::qWait(50);
            click("preset0");
            auto *dialog = window->findChild<QObject *>("saveDialog");
            QVERIFY(dialog);
            QTRY_VERIFY(dialog->property("opened").toBool());
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_VERIFY(!dialog->property("visible").toBool());
            QCOMPARE(backend.matches().first(), true);
            click("zoomMinus");
            QCOMPARE(backend.matches().first(), false);
            click("preset0");
            QCOMPARE(backend.matches().first(), true);
            click("update0");
            QTRY_VERIFY(dialog->property("opened").toBool());
            QTest::keyClick(window, Qt::Key_Escape);
            QTRY_VERIFY(!dialog->property("visible").toBool());
            click("previewToggle");
            QTRY_VERIFY(!preview.live());
        });
    }
};

QTEST_MAIN(VenusControlTests)
#include "venus_tests.moc"
