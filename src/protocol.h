#pragma once

#include <QJsonArray>
#include <QJsonObject>
#include <QList>

namespace Protocol {
constexpr int ReportSize = 1024;
constexpr int HeaderSize = 10;
constexpr int Payload = ReportSize - HeaderSize;
constexpr int MaxFragments = 32;
constexpr int Set = 0, Get = 1, Reply = 2;

QList<QByteArray> encode(int type, int id, const QJsonArray &data, quint32 token);

class Decoder {
public:
    explicit Decoder(int requestId) : id(requestId) {}
    QJsonArray feed(const QByteArray &report);
private:
    int id;
    quint32 token = 0;
    quint32 next = 0;
    QByteArray buffer;
};
}
