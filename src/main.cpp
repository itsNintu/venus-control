// Venus Control — native USB camera controls for the Hollyland VenusLiv Air.

#include <QGuiApplication>
#include <QIcon>
#include <QKeySequence>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTimer>
#include <QUrl>

#include "backend.h"
#include "bar.h"
#include "preview.h"
#include "cli.h"
#include "theme.h"
#include "translator.h"
#include "widget.h"

int main(int argc, char *argv[]) {
    const QByteArray command = argc > 1 ? QByteArray(argv[1]) : QByteArray("panel");
    if (command == "widget") {
        // No Wayland surface. Quickshell owns every pixel of the dropdown.
        if (argc > 3 || (argc == 3 && QByteArray(argv[2]) != "--demo"))
            return 2;
        qputenv("QT_QPA_PLATFORM", "offscreen");
        QGuiApplication app(argc, argv);
        app.setApplicationName("venus");
        Translator translator;
        app.installTranslator(&translator);
        return runWidget(argc == 3);
    }
    if (command != "open" && command != "panel" && command != "--demo") {
        QCoreApplication app(argc, argv);
        app.setApplicationName("venus");
        app.setApplicationVersion(VENUS_VERSION);
        return runCli(app.arguments().mid(1));
    }
    QGuiApplication app(argc, argv);
    app.setApplicationName("venus");
    app.setApplicationVersion(VENUS_VERSION);

    // Matches the window to venus.desktop, so the compositor (Wayland app_id)
    // and the launcher pick up the installed icon. The compiled-in copy covers
    // a run from build/, and needs qt6-svg's icon engine.
    app.setDesktopFileName("venus");
    app.setWindowIcon(QIcon::fromTheme("venus", QIcon(":/venus.svg")));

    QQuickStyle::setStyle("Material");

    // Installed before anything is translated, and every qsTr() binding is
    // re-evaluated when the Omarchy language changes.
    Translator translator;
    app.installTranslator(&translator);

    Theme theme;
    Backend backend(app.arguments().contains("--demo"));
    QObject::connect(&backend, &Backend::unplugged, &app, &QCoreApplication::quit);
    Preview preview(backend);

    QQmlApplicationEngine engine;
    QObject::connect(&translator, &Translator::changed, &engine, &QQmlEngine::retranslate);
    engine.rootContext()->setContextProperty("translator", &translator);
    engine.rootContext()->setContextProperty("theme", &theme);
    engine.rootContext()->setContextProperty("backend", &backend);
    engine.rootContext()->setContextProperty("preview", &preview);
    engine.setInitialProperties({{"panelMode", command != "open"}});
    engine.load(QUrl("qrc:/Main.qml"));
    if (engine.rootObjects().isEmpty())
        return 1;

    if (!backend.isDemo() && app.platformName().startsWith("wayland")
        && qEnvironmentVariableIsEmpty("OMARCHY_LOOK_SCREENSHOT"))
        Bar::onFirstLaunch();

    // `omarchy agent look app` runs the app offscreen with these set, to see
    // the window without a display: size it to OMARCHY_LOOK_SIZE when given,
    // press the keys in OMARCHY_LOOK_KEYS through the window's Shortcuts,
    // save it once it has settled, and quit.
    if (const QString shot = qEnvironmentVariable("OMARCHY_LOOK_SCREENSHOT"); !shot.isEmpty()) {
        const QStringList size = qEnvironmentVariable("OMARCHY_LOOK_SIZE").split('x');
        if (auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst()); window && size.size() == 2)
            window->resize(size[0].toInt(), size[1].toInt());
        const QStringList keys = qEnvironmentVariable("OMARCHY_LOOK_KEYS").split(' ', Qt::SkipEmptyParts);
        for (int i = 0; i < keys.size(); ++i) {
            QTimer::singleShot(800 + i * 300, &app, [&engine, key = QKeySequence(keys[i])] {
                for (QObject *shortcut : engine.rootObjects().constFirst()->findChildren<QObject *>()) {
                    if (qstrcmp(shortcut->metaObject()->className(), "QQuickShortcut") == 0
                        && shortcut->property("enabled").toBool()
                        && QKeySequence(shortcut->property("sequence").toString()) == key) {
                        QMetaObject::invokeMethod(shortcut, "activated");
                        break;
                    }
                }
            });
        }
        const int delay = qEnvironmentVariableIsSet("OMARCHY_LOOK_DELAY_MS") ? qEnvironmentVariableIntValue("OMARCHY_LOOK_DELAY_MS") : 1500;
        QTimer::singleShot(800 + keys.size() * 300 + delay, &app, [&engine, shot] {
            if (auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst()))
                window->grabWindow().save(shot);
            QCoreApplication::quit();
        });
    }

    return app.exec();
}
