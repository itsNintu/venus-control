#include "device.h"

#include <QDir>
#include <QFile>

namespace {
QByteArray readFile(const QString &path) {
    QFile file(path);
    return file.open(QIODevice::ReadOnly) ? file.readAll() : QByteArray();
}
}

QList<Device> Device::discover(const QString &sys) {
    // Match siblings on one physical USB device. Minor numbers can change at any replug.
    QList<Device> devices;
    QDir cameras(sys + "/video4linux");
    QDir hidraw(sys + "/hidraw");
    for (const QString &node : cameras.entryList({"video*"}, QDir::Dirs)) {
        QString path = cameras.filePath(node);
        if (readFile(path + "/index").trimmed() != "0")
            continue;
        QString interface = QFileInfo(path + "/device").canonicalFilePath();
        if (interface.isEmpty())
            continue;
        QDir usb = QFileInfo(interface).dir();
        if (readFile(usb.filePath("idVendor")).trimmed() != "3547"
            || readFile(usb.filePath("idProduct")).trimmed() != "0501")
            continue;
        QString model = QString::fromUtf8(readFile(interface + "/interface")).trimmed();
        if (!model.startsWith("VenusLiv Air"))
            continue;
        Device device{{}, "/dev/" + node, QString::fromUtf8(readFile(usb.filePath("serial"))).trimmed(), model};
        for (const QString &hid : hidraw.entryList({"hidraw*"}, QDir::Dirs)) {
            QString parent = QFileInfo(hidraw.filePath(hid) + "/device").canonicalFilePath();
            if (!parent.startsWith(usb.absolutePath() + "/"))
                continue;
            QDir hidInterface = QFileInfo(parent).dir();
            if (QFileInfo(hidInterface.absolutePath()).dir().absolutePath() == usb.absolutePath()
                && readFile(hidInterface.filePath("bInterfaceNumber")).trimmed() == "04"
                && readFile(parent + "/report_descriptor").startsWith(QByteArray::fromHex("0602ff0901a1018505"))) {
                device.hid = "/dev/" + hid;
                break;
            }
        }
        devices.append(device);
    }
    return devices;
}
