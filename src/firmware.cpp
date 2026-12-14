#include "firmware.h"

#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QRegularExpression>
#include <QTimer>
#include <QVersionNumber>

namespace {
constexpr auto Catalogue = "https://www.hollyland.com/download/venusliv-air";
constexpr int MaxBytes = 1024 * 1024;
constexpr int TimeoutMs = 10000;

int compareVersions(const QString &left, const QString &right) {
    return QVersionNumber::compare(QVersionNumber::fromString(left).normalized(),
                                   QVersionNumber::fromString(right).normalized());
}
}

bool FirmwareCheck::validVersion(const QString &text) {
    static const QRegularExpression version(R"(\A[0-9]{1,6}(?:[.][0-9]{1,6}){1,5}\z)");
    return version.match(text).hasMatch();
}

QJsonObject FirmwareCheck::Listing::compare(const QString &installed) const {
    switch (state) {
    case Idle: return {};
    case Checking: return {{"status", "checking"}};
    case Offline: return {{"status", "offline"}};
    case Invalid: return {{"status", "invalid"}};
    case Unlisted: return {{"status", "unlisted"}};
    case Listed: break;
    }
    QString status = "listed";
    if (validVersion(installed)) {
        const int order = compareVersions(installed, latest);
        status = order < 0 ? "newer" : order > 0 ? "ahead" : "matches";
    }
    return {{"status", status}, {"latest", latest}};
}

FirmwareCheck::Listing FirmwareCheck::parse(const QByteArray &html) {
    if (html.isEmpty() || html.size() > MaxBytes)
        return {Invalid};

    // Public downloads mix manuals, apps and firmware. Only accept version
    // headings in Air firmware cards. Never interpret HTML, links or scripts.
    using Re = QRegularExpression;
    constexpr auto insensitive = Re::CaseInsensitiveOption;
    static const Re ignored(R"(<!--.*?-->|<(script|style)\b[^>]*>.*?</\1\s*>)",
                            insensitive | Re::DotMatchesEverythingOption);
    static const Re product(R"(<h2\b[^>]*>\s*VenusLiv\s+Air\s+Download\s*</h2\s*>)", insensitive);
    static const Re section(R"(<div\s+class\s*=\s*["']download-resource-item["'][^>]*>)", insensitive);
    static const Re firmware(R"(<h4\b[^>]*>\s*VenusLiv\s+Air\s+Firmware\s*</h4\s*>)", insensitive);
    static const Re entry(R"(<div\s+class\s*=\s*["']resource-firmware-item-version["'][^>]*>)", insensitive);
    static const Re version(R"(^\s*<h5\b[^>]*>\s*(?:VenusLiv[\s_-]+Air[\s_-]+)?(?:Firmware[\s_-]+)?V?\s*([0-9.]{5,41})\s*</h5\s*>)", insensitive);
    QString page = QString::fromUtf8(html);
    page.remove(ignored);
    if (!page.contains(product) || !page.contains("</html>", Qt::CaseInsensitive))
        return {Invalid};
    const auto sections = page.split(section);
    if (sections.size() < 2)
        return {Invalid};

    QString newest;
    for (const auto &block : sections) {
        if (!block.contains(firmware)) {
            if (block.contains(entry))
                return {Invalid};
            continue;
        }
        const auto entries = block.split(entry);
        if (entries.size() < 2)
            return {Invalid};
        for (qsizetype i = 1; i < entries.size(); ++i) {
            const QString candidate = version.match(entries[i]).captured(1);
            if (!validVersion(candidate) || candidate.count('.') < 2)
                return {Invalid};
            if (newest.isEmpty() || compareVersions(candidate, newest) > 0)
                newest = candidate;
        }
    }
    return newest.isEmpty() ? Listing{Unlisted} : Listing{Listed, newest};
}

void FirmwareCheck::start(bool demo) {
    if (reply)
        return;
    if (demo) {
        result = {Unlisted};
        emit changed();
        return;
    }

    if (!manager)
        manager = new QNetworkAccessManager(this);
    QNetworkRequest request{QUrl(Catalogue)};
    request.setAttribute(QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::ManualRedirectPolicy);
    request.setAttribute(QNetworkRequest::CookieLoadControlAttribute, QNetworkRequest::Manual);
    request.setAttribute(QNetworkRequest::CookieSaveControlAttribute, QNetworkRequest::Manual);
    request.setRawHeader("Accept", "text/html");
    request.setRawHeader("Accept-Language", "en");
    request.setTransferTimeout(TimeoutMs);
    reply = manager->get(request);
    reply->setReadBufferSize(MaxBytes + 1);
    QTimer::singleShot(TimeoutMs, reply, &QNetworkReply::abort);
    connect(reply, &QNetworkReply::readyRead, this, [this] {
        if (reply->bytesAvailable() > MaxBytes)
            reply->abort();
    });
    connect(reply, &QNetworkReply::finished, this, [this] {
        auto *response = reply;
        reply = nullptr;
        response->deleteLater();
        const bool html = response->header(QNetworkRequest::ContentTypeHeader).toString()
                              .section(';', 0, 0).trimmed().compare("text/html", Qt::CaseInsensitive) == 0;
        if (response->error() != QNetworkReply::NoError)
            result = {Offline};
        else if (!html || response->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt() != 200)
            result = {Invalid};
        else
            result = parse(response->readAll());
        emit changed();
    });
    result = {Checking};
    emit changed();
}

void FirmwareCheck::reset() {
    if (reply) {
        reply->disconnect(this);
        reply->abort();
        reply->deleteLater();
        reply = nullptr;
    }
    result = {};
}
