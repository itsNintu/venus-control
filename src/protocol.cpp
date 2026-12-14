#include "protocol.h"

#include <QJsonDocument>
#include <QtEndian>

namespace Protocol {

QList<QByteArray> encode(int type, int id, const QJsonArray &data, quint32 token) {
    QJsonObject request{{"id", id}, {"type", type}, {"data", data}};
    QByteArray bytes = QJsonDocument(request).toJson(QJsonDocument::Compact);
    if (bytes.size() > MaxFragments * Payload || data.isEmpty())
        return {};
    QList<QByteArray> packets;
    for (int pos = 0; pos < bytes.size(); pos += Payload) {
        QByteArray packet(ReportSize, 0);
        packet[0] = 5;
        qToLittleEndian<quint32>(token, packet.data() + 1);
        packet[5] = pos + Payload >= bytes.size();
        qToLittleEndian<quint32>(pos / Payload, packet.data() + 6);
        memcpy(packet.data() + HeaderSize, bytes.constData() + pos,
               qMin<qsizetype>(Payload, bytes.size() - pos));
        packets.append(packet);
    }
    return packets;
}

QJsonArray Decoder::feed(const QByteArray &report) {
    if (report.size() != ReportSize || report[0] != 5 || quint8(report[5]) > 1)
        return {};
    const quint32 incoming = qFromLittleEndian<quint32>(report.constData() + 1);
    const quint32 sequence = qFromLittleEndian<quint32>(report.constData() + 6);
    if (!sequence) {
        token = incoming;
        buffer.clear();
        next = 0;
    }
    if (token != incoming || next != sequence || sequence >= MaxFragments)
        return {};
    ++next;
    buffer.append(report.constData() + HeaderSize, Payload);
    if (!report[5])
        return {};
    next = 0;
    int end = buffer.indexOf('\0');
    if (end >= 0)
        buffer.truncate(end);
    const QJsonObject result = QJsonDocument::fromJson(buffer).object();
    buffer.clear();
    // Notifications can share the same endpoint. The camera chooses its own
    // fragment token on replies, but echoes the request ID in the JSON.
    if (result.value("id").toInt(-1) != id || result.value("type").toInt(-1) != Reply)
        return {};
    return result.value("data").toArray();
}
}
