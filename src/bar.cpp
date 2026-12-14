#include "bar.h"
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLockFile>
#include <QProcess>
#include <QSaveFile>
#include <QStandardPaths>
#include <unistd.h>

namespace {
const QString id = "venus.control";

QString source() {
    return QDir::cleanPath(QCoreApplication::applicationDirPath() + "/../share/venus/" + id);
}

QString marker() {
    return QStandardPaths::writableLocation(QStandardPaths::StateLocation) + "/omarchy-bar";
}

QString pluginLink() {
    return QDir::homePath() + "/.config/omarchy/plugins/" + id;
}

bool managedLink() {
    const QFileInfo link(pluginLink());
    return link.isSymLink() && link.symLinkTarget() == source();
}

QByteArray installedStamp() {
    QFile manifest(source() + "/manifest.json");
    if (!manifest.open(QIODevice::ReadOnly))
        return {};
    const auto data = QJsonDocument::fromJson(manifest.read(65536)).object();
    const auto entry = data["entryPoints"].toObject()["barWidget"].toString().toUtf8();
    return entry.isEmpty() ? QByteArray{} : "installed\n" + entry + '\n';
}

bool needsUpdate() {
    QFile file(marker());
    if (!managedLink() || !file.open(QIODevice::ReadOnly))
        return false;
    const auto recorded = file.read(4096);
    // Older releases recorded just "installed". A removed or user-managed
    // widget stays untouched, including on a later application upgrade.
    return recorded.startsWith("installed\n") && recorded != installedStamp();
}

bool supported() {
    return getuid() != 0 && geteuid() == getuid() && qEnvironmentVariableIsEmpty("DESTDIR")
        && QFileInfo::exists(source() + "/manifest.json")
        && !QStandardPaths::findExecutable("omarchy").isEmpty()
        && !QStandardPaths::findExecutable("omarchy-shell").isEmpty();
}

bool run(const QString &program, const QStringList &args, QByteArray *out = nullptr) {
    QProcess p;
    p.start(program, args);
    if (!p.waitForFinished(12000) || p.exitStatus() != QProcess::NormalExit || p.exitCode() != 0)
        return false;
    if (out)
        *out = p.readAllStandardOutput();
    return true;
}

// The shell owns the user's layout. In particular, "bar put" can return
// success during session startup without actually placing a widget.
enum State { Unavailable, Missing, Disabled, Enabled };
State state() {
    QByteArray data;
    if (!run("omarchy", {"plugin", "list", "--json"}, &data))
        return Unavailable;
    const auto doc = QJsonDocument::fromJson(data);
    if (!doc.isArray())
        return Unavailable;
    for (const auto entry : doc.array()) {
        auto item = entry.toObject();
        if (item["id"] == id)
            return item["enabled"].toBool() ? Enabled : Disabled;
    }
    return Missing;
}
}

// A package build never writes to anyone's home. System installs register
// when each user first opens the app in Omarchy. No login service is needed.
void Bar::onFirstLaunch() {
    if (supported() && (!QFileInfo::exists(marker()) || needsUpdate()))
        QProcess::startDetached(QCoreApplication::applicationFilePath(), {"bar", "setup"});
}

QString Bar::configure(const QString &action) {
    const bool automatic = action == "setup";
    const bool remove = action == "remove";
    if (!supported())
        return automatic ? QString() : "Run the installed Venus Control as your regular user in Omarchy.";
    if (!QDir().mkpath(QFileInfo(marker()).absolutePath()))
        return "Cannot create the Venus state directory.";
    QLockFile lock(marker() + ".lock");
    if (!lock.tryLock(2000))
        return "Another Venus bar setup is in progress.";
    // Refresh a new widget URL once. Only a first or explicit install may
    // change placement or enable the widget.
    const bool updating = automatic && QFileInfo::exists(marker());
    if (updating && !needsUpdate())
        return {};

    const QString link = pluginLink();
    const QFileInfo existing(link);
    const bool managed = managedLink();
    if (updating && !managed)
        return {};
    if (!managed && (existing.exists() || existing.isSymLink()))
        return "An unrelated plugin already occupies " + link;

    const State before = state();
    if (before == Unavailable)
        return "Omarchy shell is unavailable. Run venus bar install in your desktop session.";
    if (!managed && before != Missing)
        return "A plugin with the same id is already registered in another folder.";

    if (remove) {
        if (managed && before == Enabled && !run("omarchy", {"plugin", "disable", id}))
            return "Could not remove Venus Control from the bar.";
        if (managed && !QFile::remove(link))
            return "Could not unlink " + link;
        run("omarchy-shell", {"shell", "rescanPlugins"});
    } else {
        if (!run("omarchy", {"plugin", "validate", source()}))
            return "Omarchy could not validate the Venus Control widget.";
        if (!managed && (!QDir().mkpath(existing.absolutePath()) || !QFile::link(source(), link)))
            return "Could not link the Venus Control widget into " + existing.absolutePath();
        if (!run("omarchy-shell", {"shell", "rescanPlugins"}))
            return "Omarchy could not rescan the Venus Control widget. Run venus bar setup to retry.";
        if (!updating && (!run("omarchy", {"bar", "put", id, "--section", "right", "--before", "omarchy.audio"})
            || state() != Enabled))
            return "The widget was installed but could not be placed. Run venus bar install to retry.";
    }
    QSaveFile file(marker());
    const QByteArray value = remove ? QByteArray("removed\n") : installedStamp();
    if (value.isEmpty())
        return "Could not read the widget entry point.";
    if (!file.open(QIODevice::WriteOnly) || file.write(value) != value.size() || !file.commit())
        return file.errorString();
    return {};
}
