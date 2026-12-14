#pragma once

#include <QJsonObject>
#include <QObject>

class QNetworkAccessManager;
class QNetworkReply;

// Only the public, model-specific catalogue is fetched. The installed
// version stays local and is compared again after a device refresh.
class FirmwareCheck : public QObject {
    Q_OBJECT
public:
    enum State { Idle, Checking, Offline, Invalid, Unlisted, Listed };
    struct Listing {
        State state = Idle;
        QString latest = {};
        QJsonObject compare(const QString &installed) const;
    };
    static Listing parse(const QByteArray &html);
    static bool validVersion(const QString &text);
    static constexpr auto Guide = "https://faq.hollyland.com/firmware-updates/cameras/venusliv-air";

    void start(bool demo);
    void reset();
    Listing listing() const { return result; }

signals:
    void changed();

private:
    Listing result;
    QNetworkAccessManager *manager = nullptr;
    QNetworkReply *reply = nullptr;
};
