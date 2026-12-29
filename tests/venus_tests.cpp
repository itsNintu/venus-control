#include <QDir>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QDeadlineTimer>
#include <QProcess>
#include <QJsonObject>
#include <QJSEngine>
#include <QLocalServer>
#include <QLocalSocket>
#include <QQmlApplicationEngine>
#include <QQmlComponent>
#include <QQmlContext>
#include <QQmlExpression>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QRegularExpression>
#include <QTemporaryDir>
#include <QScopeGuard>
#include <QtTest>
#include <csignal>

#include "helper.h"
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

// Every text the camera core hands to tr(). Its own tests keep each one a
// literal that en.json lists.
QStringList coreTranslatables(const QString &folder) {
    static const QRegularExpression call(R"rs(\btr\(\s*"((?:[^"\\]|\\.)*)")rs");
    QStringList found;
    for (const QFileInfo &info : QDir(folder).entryInfoList({"*.rs"}, QDir::Files)) {
        QFile file(info.filePath());
        if (!file.open(QIODevice::ReadOnly))
            continue;
        // Each file ends with its tests, which translate strings of their own.
        const QString code = QString::fromUtf8(file.readAll()).section("#[cfg(test)]", 0, 0);
        for (auto it = call.globalMatch(code); it.hasNext();)
            found << it.next().captured(1).replace("\\\"", "\"").replace("\\\\", "\\");
    }
    return found;
}

// A JavaScript object or array held by a QML property.
QVariant plain(const QVariant &value) {
    return value.userType() == qMetaTypeId<QJSValue>() ? value.value<QJSValue>().toVariant() : value;
}

// Counts the states in which the core reports the camera at work.
class Work : public QObject {
    Q_OBJECT
public:
    explicit Work(QObject *client) : client(client) {
        connect(client, SIGNAL(valuesChanged()), this, SLOT(count()));
    }
    int states = 0;
public slots:
    void count() { states += plain(client->property("values")).toMap().value("busy").toBool(); }
private:
    QObject *client;
};

// What the window's client says, read the way the tests always have. A
// request on its way to the camera core counts as busy, as it did while the
// camera was driven from inside the app.
class Backend {
public:
    Backend(QObject *client, QProcess *core) : client(client), core(core), work(client) {}
    QVariantMap values() const { return plain(client->property("values")).toMap(); }
    bool waiting() const { return values().value("seq", -1).toInt() != client->property("sequence").toInt(); }
    bool busy() const { return waiting() || client->property("busy").toBool(); }
    bool online() const { return client->property("online").toBool(); }
    bool readingDetails() const { return waiting() || client->property("readingDetails").toBool(); }
    bool canUndo() const { return client->property("canUndo").toBool(); }
    bool canRedo() const { return client->property("canRedo").toBool(); }
    QString error() const { return client->property("error").toString(); }
    QVariantMap controls() const { return plain(client->property("controls")).toMap(); }
    QVariantMap details() const { return plain(client->property("details")).toMap(); }
    QVariantMap firmwareUpdate() const { return plain(client->property("firmwareUpdate")).toMap(); }
    QStringList presets() const { return plain(client->property("presets")).toStringList(); }
    QVariantList matches() const { return plain(client->property("matches")).toList(); }
    void undo() { QMetaObject::invokeMethod(client, "undo"); }
    void redo() { QMetaObject::invokeMethod(client, "redo"); }
    int worked() const { return work.states; }
    QObject *const client;
    QProcess *const core;

private:
    Work work;
};

class Preview {
public:
    explicit Preview(QObject *picture) : picture(picture) {}
    bool running() const { return picture->property("running").toBool(); }
    bool live() const { return picture->property("live").toBool(); }
    QVariantMap videoModes() const { return plain(picture->property("videoModes")).toMap(); }
    void setResolution(const QString &id) {
        QMetaObject::invokeMethod(picture, "setResolution", Q_ARG(QVariant, id));
    }
    QObject *const picture;
};

// A private `venusctl demo` whose presets and language live in `home`.
void isolate(QProcess &core, const QString &home) {
    auto env = QProcessEnvironment::systemEnvironment();
    env.insert("HOME", home);
    env.insert("XDG_CONFIG_HOME", home + "/config");
    core.setProcessEnvironment(env);
}

// The firmware guide the command line names, which the panel must link to as well.
QUrl firmwareGuide() {
    QProcess core;
    core.start(QCoreApplication::applicationDirPath() + "/venusctl", {"firmware", "--demo", "--json"});
    core.waitForFinished(5000);
    return QUrl(QJsonDocument::fromJson(core.readAllStandardOutput()).object()["guide"].toString());
}

// The first state of a demo session with its camera read, as the core writes it.
QByteArray firstState(QProcess &core) {
    QDeadlineTimer timeout(5000);
    while (!timeout.hasExpired()) {
        if (!core.canReadLine() && !core.waitForReadyRead(int(timeout.remainingTime())))
            break;
        while (core.canReadLine()) {
            const auto line = core.readLine().trimmed();
            if (QJsonDocument::fromJson(line).object()["online"].toBool())
                return line;
        }
    }
    return {};
}

// The session client by itself, with a host that starts nothing: it does as
// the client asks at once and keeps count, and a test says what the program
// answers and when it has gone.
class Hosted {
public:
    Hosted() : component(&engine) {
        component.setData(R"qml(
import QtQuick
import "ui"
Item {
    id: host
    property var written: []
    property var pictures: []
    property int launches: 0
    property int halts: 0
    QtObject { id: strings; function t(text) { return text } }
    Client {
        id: client
        objectName: "client"
        onLaunch: { ++host.launches; running = true }
        onWrite: line => host.written.push(line)
        onHalt: ++host.halts
        onFrame: url => host.pictures.push(url)
    }
    function gone() { client.running = false; client.exited() }
}
)qml", QUrl("qrc:/Hosted.qml"));
        root.reset(component.create());
        if (root)
            client = root->findChild<QObject *>("client");
    }
    QVariant run(const QString &code) {
        QQmlExpression expression(qmlContext(root.get()), root.get(), code);
        const QVariant result = plain(expression.evaluate());
        if (expression.hasError())
            problems << expression.error().toString();
        return result;
    }
    bool is(const char *property) const { return client->property(property).toBool(); }
    int launches() const { return root->property("launches").toInt(); }
    int halts() const { return root->property("halts").toInt(); }
    QStringList written() const { return plain(root->property("written")).toStringList(); }
    QStringList pictures() const { return plain(root->property("pictures")).toStringList(); }
    // What the program writes, as its host hands it on.
    void says(const QByteArray &line) {
        QMetaObject::invokeMethod(client, "receive", Q_ARG(QVariant, QString::fromUtf8(line)));
    }
    // The state the program sends once it has answered request number `seq`.
    void answers(QByteArray state, int seq) { says(state.replace("\"seq\":0", "\"seq\":" + QByteArray::number(seq))); }
    void gone() { run("host.gone()"); }
    // How long the client waits for a first state, or for a program to close.
    void patience(int usual, int now) {
        for (auto *timer : client->findChildren<QObject *>()) {
            if (timer->property("interval").toInt() == usual)
                timer->setProperty("interval", now);
        }
    }
    QQmlEngine engine;
    QQmlComponent component;
    std::unique_ptr<QObject> root;
    QObject *client = nullptr;
    QStringList problems;
};

} // namespace

class VenusControlTests : public QObject {
    Q_OBJECT

private slots:
    void initTestCase() { QQuickStyle::setStyle("Material"); }

    void modelValidatesCoreOutput() {
        const auto path = QFINDTESTDATA("../src/ui/Model.js");
        QVERIFY(!path.isEmpty());
        QFile script(path);
        QVERIFY(script.open(QIODevice::ReadOnly));
        QJSEngine js;
        const auto loaded = js.evaluate(QString::fromUtf8(script.readAll()), path);
        QVERIFY2(!loaded.isError(), qPrintable(loaded.toString()));
        QTemporaryDir home;
        QProcess core;
        isolate(core, home.path());
        core.start(QCoreApplication::applicationDirPath() + "/venusctl", {"demo"});
        const auto state = firstState(core);
        QVERIFY(!state.isEmpty());
        core.write("close\n");
        QVERIFY(core.waitForFinished());
        js.globalObject().setProperty("state", QString::fromUtf8(state));
        QVERIFY(js.evaluate("snapshot(state) !== null && snapshot(state).seq === 0").toBool());
        QVERIFY(js.evaluate("snapshot(state.replace('\"seq\":0', '\"seq\":-1')) === null").toBool());
        QVERIFY(js.evaluate("snapshot(state.replace('\"seq\":0', '\"serial\":0')) === null").toBool());
        QVERIFY(js.evaluate("unplugged('{\"event\":\"unplugged\"}') && !unplugged(state) && !unplugged('unplugged')").toBool());
        js.evaluate("var sample = parse(state).videoModes, controls = parse(state).controls");
        QCOMPARE(js.evaluate("video(sample).choices.length").toInt(), 3);
        QCOMPARE(js.evaluate("video(sample).current.id").toString(), "1920x1080@30");
        QCOMPARE(js.evaluate("zoom(controls).value").toInt(), 1);
        QVERIFY(js.evaluate("parse('not json') === null && parse('[]') === null").toBool());
        QVERIFY(js.evaluate("parse(' '.repeat(131072) + '{}') === null").toBool());
        QVERIFY(js.evaluate("controls.zoom.cur = '<img src=x>'; zoom(controls) === null").toBool());
        QVERIFY(js.evaluate("sample.current.id = '<b>4K</b>'; video(sample) === null").toBool());
        QVERIFY(js.evaluate("sample.current = sample.modes[0]; sample.modes[1].id += ';bad'; video(sample).choices.length === 2").toBool());
        QVERIFY(js.evaluate("sample.modes.length = 99; video(sample) === null").toBool());
    }

    void clientSession() {
        QTemporaryDir home;
        QVERIFY(home.isValid());
        QProcess process;
        isolate(process, home.path());
        process.setProcessChannelMode(QProcess::ForwardedErrorChannel);
        process.setProgram(QCoreApplication::applicationDirPath() + "/venusctl");
        process.setArguments({"demo"});
        process.start();
        QVERIFY(process.waitForStarted());
        QFile script(QFINDTESTDATA("../src/ui/Model.js"));
        QVERIFY(script.open(QIODevice::ReadOnly));
        QJSEngine js;
        QVERIFY(!js.evaluate(QString::fromUtf8(script.readAll())).isError());
        auto parse = js.globalObject().property("snapshot");
        auto picture = js.globalObject().property("picture");
        int seq = 0;
        QImage frame;
        auto execute = [&](const QString &op, QJsonObject request = {}) -> QJsonObject {
            if (!op.isEmpty()) {
                request["seq"] = ++seq;
                request["op"] = op;
                const auto line = QJsonDocument(request).toJson(QJsonDocument::Compact) + '\n';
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
                    process.write("ready\n");
                    continue;
                }
                auto parsed = parse.call({QString::fromUtf8(line)});
                if (!parsed.isObject() || parsed.isError()) return {};
                const auto state = QJsonObject::fromVariantMap(parsed.toVariant().toMap());
                if (state["seq"].toInt(-1) == seq && !state["busy"].toBool() && !state["readingDetails"].toBool())
                    return state;
            }
            return {};
        };
        const auto initial = execute({});
        QVERIFY(initial["online"].toBool());
        QVERIFY(initial["demo"].toBool());
        QVERIFY(!initial["running"].toBool() && frame.isNull());
        QVERIFY(initial["details"].toObject().isEmpty());
        QVERIFY(initial["firmwareUpdate"].toObject().isEmpty());
        const auto details = execute("details")["details"].toObject();
        QCOMPARE(details["microphone"].toObject()["level"].toInt(), 75);
        const auto checked = execute("checkFirmware");
        QCOMPARE(checked["firmwareUpdate"].toObject()["status"].toString(), "unlisted");
        QCOMPARE(checked["details"].toObject(), details);
        QVERIFY(!checked["running"].toBool() && !checked["canUndo"].toBool());
        auto malicious = checked;
        malicious["firmwareUpdate"] = QJsonObject{{"status", "newer"}, {"latest", "<b>4.5.6.7</b>"}};
        const auto filtered = parse.call({QString::fromUtf8(QJsonDocument(malicious).toJson())});
        QVERIFY(filtered.property("firmwareUpdate").property("latest").isUndefined());
        const auto muted = execute("mic", {{"key", "mute"}, {"value", 1}});
        QVERIFY(muted["details"].toObject()["microphone"].toObject()["mute"].toBool());
        const auto audio = execute("mic", {{"key", "level"}, {"value", 34}});
        const auto mic = audio["details"].toObject()["microphone"].toObject();
        QCOMPARE(mic["level"].toInt(), 34);
        QVERIFY(mic["mute"].toBool());
        QVERIFY(!audio["canUndo"].toBool());
        const auto uhd = execute("resolution", {{"id", "3840x2160@30"}})["videoModes"].toObject();
        QCOMPARE(uhd["current"].toObject()["id"].toString(), "3840x2160@30");
        const auto yuv = execute("resolution", {{"id", "NV12"}})["videoModes"].toObject()["current"].toObject();
        QCOMPARE(yuv["id"].toString(), "3840x2160@30");
        QCOMPARE(yuv["format"].toString(), "NV12");
        const auto zoomed = execute("set", {{"key", "zoom"}, {"value", 2}});
        QVERIFY(zoomed["canUndo"].toBool());
        const auto moved = execute("place", {{"key", "crop"}, {"x", .68}, {"y", .65}});
        QCOMPARE(moved["controls"].toObject()["crop"].toObject()["cx"].toInt(), 2611);
        QVERIFY(execute("undo")["canRedo"].toBool());
        const auto saved = execute("save", {{"slot", 1}, {"name", "<Desk>"}, {"replace", false}});
        QCOMPARE(saved["presets"].toArray().first().toString(), "<Desk>");
        QVERIFY(execute("mic", {{"key", "mute"}, {"value", 0}})["matches"].toArray().first().toBool());
        const auto recalled = execute("recall", {{"slot", 1}});
        QCOMPARE(recalled["details"].toObject()["microphone"].toObject()["mute"], QJsonValue(false));
        // A control the camera does not offer is passed over, not fatal.
        QVERIFY(execute("set", {{"key", "gamma"}, {"value", 1}})["online"].toBool());
        // The picture comes at the size the interface draws and no larger.
        QVERIFY(execute("start")["running"].toBool());
        QCOMPARE(frame.size(), QSize(768, 432));
        QVERIFY(execute("size", {{"width", 352}, {"height", 198}})["running"].toBool());
        QTRY_COMPARE(frame.size(), QSize(352, 198));
        QCOMPARE(execute("stop")["running"], QJsonValue(false));
        process.write("close\n");
        QVERIFY(process.waitForFinished());
        QCOMPARE(process.exitCode(), 0);
        // Malformed or out-of-range writes and repeated request numbers fail
        // closed. A caller disappearing with an open preview exits cleanly.
        for (const auto &line : QList<QByteArray>{
                 R"({"seq":1,"op":"mic","key":"mute","value":2})",
                 "{\"seq\":1,\"op\":\"refresh\"}\n{\"seq\":1,\"op\":\"undo\"}",
                 R"({"seq":1,"op":"raw","data":17})", R"({"seq":1,"op":"refresh","also":true})",
                 R"({"seq":1,"op":"size","width":-4,"height":9})", R"({"seq":1,"op":"recall","slot":4})",
                 R"([1,"refresh"])", R"({"op":"refresh"})", QByteArray(4097, 'x')}) {
            process.start();
            QVERIFY(process.waitForStarted());
            process.write(line + '\n');
            QVERIFY2(process.waitForFinished(4000), line.left(60).constData());
            QCOMPARE(process.exitCode(), 2);
        }
        process.start();
        QVERIFY(process.waitForStarted());
        process.write("{\"seq\":1,\"op\":\"start\"}\n");
        process.closeWriteChannel();
        QVERIFY(process.waitForFinished(4000));
        QCOMPARE(process.exitCode(), 0);
    }

    // One state of the simulated camera, for a client whose host starts nothing.
    QByteArray sampleState() {
        QTemporaryDir home;
        QProcess core;
        isolate(core, home.path());
        core.start(QCoreApplication::applicationDirPath() + "/venusctl", {"demo"});
        const auto state = firstState(core);
        core.write("close\n");
        core.waitForFinished();
        return state.contains("\"seq\":0") ? state : QByteArray();
    }

    void clientClosesWhatItOpenedThatInstant() {
        Hosted host;
        QVERIFY2(host.client, qPrintable(host.component.errorString()));
        // Opened and closed before the program has said anything: it is
        // stopped all the same, and the next opening starts another.
        host.run("client.begin(); client.end()");
        QCOMPARE(host.launches(), 1);
        QCOMPARE(host.halts(), 1);
        QVERIFY(host.is("closing") && !host.is("requested"));
        host.gone();
        QVERIFY(!host.is("closing") && !host.is("running") && !host.is("failed"));
        host.run("client.begin()");
        QCOMPARE(host.launches(), 2);
        const auto state = sampleState();
        QVERIFY(!state.isEmpty());
        host.answers(state, 0);
        QVERIFY(host.is("connected") && host.is("online") && !host.is("busy"));
        // One that is reading is asked to finish instead.
        host.run("client.end()");
        QCOMPARE(host.written(), QStringList{"close"});
        QCOMPARE(host.halts(), 1);
        host.gone();
        QCOMPARE(host.launches(), 2);
        QVERIFY2(host.problems.isEmpty(), qPrintable(host.problems.join('\n')));
    }

    void clientKeepsRequestsForASessionOnItsWay() {
        const auto state = sampleState();
        QVERIFY(!state.isEmpty());
        Hosted host;
        QVERIFY2(host.client, qPrintable(host.component.errorString()));
        host.run("client.begin()");
        // Nothing is written to a program that has yet to answer, and nothing
        // is lost: the same request twice is one request.
        QCOMPARE(host.run("client.send('modes')").toBool(), false);
        host.run("client.readDetails(); client.readDetails(); client.send('size', {width: 320, height: 180})");
        QVERIFY(host.written().isEmpty());
        host.answers(state, 0);
        const QStringList held{R"({"seq":1,"op":"modes"})", R"({"seq":2,"op":"details"})",
                               R"({"seq":3,"op":"size","width":320,"height":180})"};
        QCOMPARE(host.written(), held);
        QCOMPARE(host.run("client.send('refresh')").toBool(), true);
        QCOMPARE(host.written().last(), QString(R"({"seq":4,"op":"refresh"})"));
        // The state from before those requests does not undo them.
        host.answers(state, 2);
        QCOMPARE(host.run("client.values.seq").toInt(), 0);
        host.answers(state, 4);
        QCOMPARE(host.run("client.values.seq").toInt(), 4);

        // The program dies, and R on the device page starts another and asks
        // for what the page shows.
        host.gone();
        QVERIFY(host.is("failed") && !host.is("connected"));
        QCOMPARE(host.run("client.send('start')").toBool(), false);
        host.run("client.refresh(); client.send('modes'); client.readDetails()");
        QCOMPARE(host.launches(), 2);
        QCOMPARE(host.written().size(), 4);
        host.answers(state, 0);
        QCOMPARE(host.written().mid(4), held.mid(0, 2));

        // Reopened while the last session is still closing, the next one
        // takes them. Until then what is on show is not to be changed.
        host.run("client.end(); client.begin()");
        QCOMPARE(host.written().last(), QString("close"));
        QVERIFY(host.is("closing") && host.is("requested") && host.is("busy"));
        host.run("client.send('start'); client.setValue('zoom', 2)");
        QCOMPARE(host.written().size(), 7);
        QVERIFY(host.run("client.pending === null").toBool());
        host.gone();
        QTRY_COMPARE(host.launches(), 3);
        QVERIFY(host.is("busy") && !host.is("connected"));
        host.answers(state, 0);
        QCOMPARE(host.written().mid(7), (QStringList{R"({"seq":1,"op":"start"})", R"({"seq":2,"op":"set","key":"zoom","value":2})"}));

        // Closing forgets them, and so does a session that fails.
        host.run("client.end()");
        host.gone();
        const auto before = host.written().size();
        host.run("client.begin(); client.send('start'); client.end()");
        host.gone();
        host.run("client.begin(); client.send('stop')");
        host.gone();
        QVERIFY(host.is("failed"));
        host.run("client.refresh()");
        host.answers(state, 0);
        QCOMPARE(host.written().size(), before);
        // More than anyone asks for by hand is not kept either.
        host.run("client.end()");
        host.gone();
        host.run("client.begin(); for (let i = 0; i < 40; ++i) client.send('size', {width: 200 + i, height: 120})");
        host.answers(state, 0);
        QCOMPARE(host.written().size(), before + 1 + 16);
        QVERIFY2(host.problems.isEmpty(), qPrintable(host.problems.join('\n')));
    }

    void clientStartsAgainAfterASilentProgram() {
        const auto state = sampleState();
        QVERIFY(!state.isEmpty());
        Hosted host;
        QVERIFY2(host.client, qPrintable(host.component.errorString()));
        host.patience(4500, 30);
        host.run("client.begin(); client.readDetails()");
        QTRY_VERIFY(host.is("failed"));
        QCOMPARE(host.halts(), 1);
        QCOMPARE(host.client->property("error").toString(), QString("Camera controls unavailable. Press R to retry."));
        // R while it is still on its way out: the next one starts as soon as
        // it has gone, and what was asked of the silent one is forgotten.
        host.run("client.refresh(); client.send('modes')");
        QCOMPARE(host.launches(), 1);
        QVERIFY(host.is("busy") && !host.is("failed"));
        host.patience(30, 4500);
        // Its last words are not this session's.
        host.answers(state, 0);
        QVERIFY(!host.is("connected"));
        host.gone();
        QTRY_COMPARE(host.launches(), 2);
        host.answers(state, 0);
        QCOMPARE(host.written(), QStringList{R"({"seq":1,"op":"modes"})"});
        QVERIFY(host.is("online") && !host.is("failed"));
        QVERIFY2(host.problems.isEmpty(), qPrintable(host.problems.join('\n')));
    }

    void clientGivesUpOnAProgramThatStopsAnswering() {
        const auto state = sampleState();
        QVERIFY(!state.isEmpty());
        Hosted host;
        QVERIFY2(host.client, qPrintable(host.component.errorString()));
        host.patience(6000, 150);
        host.run("client.begin()");
        host.answers(state, 0);
        // Nothing has been asked of it: it may say nothing for as long as it likes.
        QTest::qWait(300);
        QVERIFY(host.is("online") && !host.is("failed"));
        // One that works through its requests is given time for each.
        host.run("client.setValue('zoom', 2); client.setValue('zoom', 3); client.setValue('zoom', 4); client.send('modes')");
        for (int seq = 1; seq < 4; ++seq) {
            QTest::qWait(90);
            host.answers(state, seq);
        }
        QVERIFY(!host.is("failed") && host.run("client.controls.zoom.cur").toInt() == 4);
        host.answers(state, 4);
        QTest::qWait(300);
        QVERIFY(host.is("online") && !host.is("failed"));
        QCOMPARE(host.run("client.controls.zoom.cur").toInt(), 1);
        // One that repeats itself is not. The value it never took goes too.
        host.run("client.setValue('zoom', 3)");
        QCOMPARE(host.run("client.controls.zoom.cur").toInt(), 3);
        for (int i = 0; i < 40 && !host.is("failed"); ++i) {
            host.answers(state, 4);
            QTest::qWait(25);
        }
        QVERIFY(host.is("failed") && !host.is("online"));
        QCOMPARE(host.halts(), 1);
        QVERIFY(host.run("client.controls.zoom === undefined").toBool());
        QCOMPARE(host.client->property("error").toString(), QString("Camera controls unavailable. Press R to retry."));
        // Closing in the middle of a request leaves the time a last write needs.
        host.gone();
        host.run("client.refresh()");
        host.answers(state, 0);
        host.run("client.setValue('zoom', 2); client.end()");
        QTest::qWait(300);
        QCOMPARE(host.halts(), 1);
        QVERIFY2(host.problems.isEmpty(), qPrintable(host.problems.join('\n')));
    }

    void clientSendsOnlyNumbers() {
        const auto state = sampleState();
        QVERIFY(!state.isEmpty());
        Hosted host;
        QVERIFY2(host.client, qPrintable(host.component.errorString()));
        host.run("client.begin()");
        host.answers(state, 0);
        // The core ends a session over a number that is not one.
        host.run("client.place('crop', NaN, 0.5); client.place('crop', 0.5, Infinity); client.place('spot', undefined, 0.5)");
        host.run("client.setValue('zoom', NaN); client.setValue('zoom', '2'); client.setTone(0, 'saturation', NaN)");
        host.run("client.setMicrophone('level', -Infinity); client.send('size', {width: Infinity, height: 90})");
        QVERIFY(host.written().isEmpty());
        QVERIFY(host.run("client.pending === null").toBool());
        host.run("client.place('crop', 0.5, 0.25)");
        QCOMPARE(host.written(), QStringList{R"({"seq":1,"op":"place","key":"crop","x":0.5,"y":0.25})"});
        QVERIFY2(host.problems.isEmpty(), qPrintable(host.problems.join('\n')));
    }

    void clientShowsOnlyWholePictures() {
        const auto state = sampleState();
        QVERIFY(!state.isEmpty());
        Hosted host;
        QVERIFY2(host.client, qPrintable(host.component.errorString()));
        host.run("client.begin()");
        host.answers(state, 0);
        // The three ways a JPEG's last marker can end a base64 text.
        QStringList whole;
        for (int length = 3; length < 6; ++length) {
            const auto jpeg = QByteArray::fromHex("ffd8ff") + QByteArray(length, 'x') + QByteArray::fromHex("ffd9");
            host.says('@' + jpeg.toBase64());
            whole << "data:image/jpeg;base64," + jpeg.toBase64();
        }
        QCOMPARE(host.pictures(), whole);
        QVERIFY(host.written().isEmpty());
        // One cut short, or anything else, is never handed to an Image: the
        // program is told to send the next.
        const auto jpeg = QByteArray::fromHex("ffd8ff") + QByteArray(40, 'x') + QByteArray::fromHex("ffd9");
        const QList<QByteArray> broken{'@' + jpeg.left(30).toBase64(), '@' + (jpeg + 'x').toBase64(),
                                       '@' + jpeg.toBase64().chopped(1), '@' + jpeg.toBase64() + "\"onerror=",
                                       "@file:///etc/hostname", '@' + jpeg.mid(1).toBase64()};
        for (const auto &line : broken)
            host.says(line);
        QCOMPARE(host.pictures(), whole);
        QCOMPARE(host.written(), QStringList(broken.size(), "ready"));
        // A state it cannot read is said once, without what it was.
        QTest::ignoreMessage(QtWarningMsg, "Venus Control: the camera core sent a state this interface cannot read.");
        QTest::failOnWarning(QRegularExpression("camera core"));
        host.says(QByteArray(state).replace("\"online\":true", "\"online\":\"<b>yes</b>\""));
        host.says("{\"serial\":1}");
        QVERIFY(host.is("online"));
        QVERIFY2(host.problems.isEmpty(), qPrintable(host.problems.join('\n')));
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
        QMap<QString, bool> used = translatables(sources, &problems);
        used.insert(translatables(sources + "/ui", &problems));
        // The camera core's messages come translated over the pipe. None is counted.
        const QStringList core = coreTranslatables(sources + "/../core");
        QVERIFY(core.contains("Camera disconnected"));
        for (const QString &text : core)
            used.insert(text, used.value(text));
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
        // A temp language, theme and config, so the test never depends on the
        // desktop's. The camera is the core's simulated one.
        QTemporaryDir dir;
        if (host != Host::Window)
            QVERIFY(write(dir.filePath("shell.toml"), "[font]\nbase-size = 14\n"));
        Translator translator(dir.path() + "/language");
        QCoreApplication::installTranslator(&translator);
        Theme theme(dir.path());
        Helper helper(true);
        auto *core = helper.findChild<QProcess *>();
        QVERIFY(core);
        isolate(*core, dir.path());
        helper.start();

        QStringList warnings;
        QQmlApplicationEngine engine;
        connect(&engine, &QQmlEngine::warnings, this, [&](const QList<QQmlError> &errors) {
            for (const auto &error : errors)
                warnings << error.toString();
        });
        engine.rootContext()->setContextProperty("translator", &translator);
        engine.rootContext()->setContextProperty("theme", &theme);
        engine.rootContext()->setContextProperty("helper", &helper);
        engine.setInitialProperties({{"panelMode", host == Host::Panel}});
        engine.load(QUrl("qrc:/Main.qml"));
        QVERIFY(!engine.rootObjects().isEmpty());
        auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
        QVERIFY(window);
        auto *client = item(window->contentItem(), "venusSession");
        auto *picture = item(window->contentItem(), "venusPreview");
        QVERIFY(client && picture);
        Backend backend(client, core);
        Preview preview(picture);
        QTRY_VERIFY(backend.online() && !backend.busy());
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

    void previewAsksForThePixelsItDraws() {
        withWindow([](QQuickWindow *window, Backend &, Preview &preview, Theme &, auto) {
            const double scale = window->effectiveDevicePixelRatio();
            QCOMPARE(preview.picture->property("density").toDouble(), scale);
#if QT_VERSION >= QT_VERSION_CHECK(6, 11, 0)
            // Only the window knows a fractional scale, so it is read there.
            QQmlExpression own(qmlContext(preview.picture), preview.picture, "Window.window.devicePixelRatio");
            QCOMPARE(own.evaluate().toDouble(), scale);
#endif
            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(preview.live());
            // The simulated camera draws exactly the picture asked of it:
            // the pixels this monitor shows, at whatever scale, once the
            // panel has made room for it.
            auto *picture = qobject_cast<QQuickItem *>(preview.picture);
            QVERIFY(picture);
            const auto shown = [&] {
                return QSize(qBound(160, qCeil(picture->width() * scale), 1440),
                             qBound(90, qCeil(picture->height() * scale), 1080));
            };
            QTRY_COMPARE(picture->property("sourceSize").toSize(), shown());
            QVERIFY(picture->width() > 200 && shown().width() < 1440);
            window->resize(window->width() - 160, window->height());
            QTRY_VERIFY(shown() != QSize());
            QTRY_COMPARE(picture->property("sourceSize").toSize(), shown());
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
            QCOMPARE(find("devicePane")->property("guide").toUrl(), firmwareGuide());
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
            QTRY_COMPARE(mode(), "1920x1080@60");
            QVERIFY(!preview.running());
            QTest::keyClick(window, Qt::Key_Space);
            QTRY_VERIFY(preview.live());
            QTest::keyClick(window, Qt::Key_V);
            QTRY_VERIFY(picker->property("opened").toBool());
            QTest::keyClick(window, Qt::Key_Down);
            QTest::keyClick(window, Qt::Key_Return);
            QTRY_VERIFY(!picker->property("visible").toBool());
            QTRY_COMPARE(mode(), "3840x2160@30");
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
            // The map is laid out a frame after the zoom first shows it.
            QTRY_VERIFY(map->width() > 1 && qAbs(box->width() - map->width() / 2) < .1);
            auto center = [&] { return box->mapToItem(map, box->boundingRect().center()); };
            auto start = center();

            // Hold the camera core until after both drops. Qt keeps delivering
            // pointer events and rendering while the reply is late.
            const auto core = pid_t(backend.core->processId());
            QVERIFY(core > 0 && kill(core, SIGSTOP) == 0);
            const auto resume = qScopeGuard([&] { kill(core, SIGCONT); });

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
            QVERIFY(kill(core, SIGCONT) == 0);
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
            QTRY_VERIFY(pad->isVisible() && pad->property("enabled").toBool() && map->width() > 1);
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
            // A nudge against the edge asks nothing of the camera.
            const int worked = backend.worked();
            QTest::keyClick(window, Qt::Key_Left);
            QTRY_VERIFY(!backend.busy());
            QCOMPARE(backend.worked(), worked);
            QCOMPARE(x(), 960);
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
            QTRY_VERIFY(backend.matches().first().toBool());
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
