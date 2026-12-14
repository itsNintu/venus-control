#include "hid.h"

#include <QCoreApplication>
#include <QFile>
#include <QDeadlineTimer>
#include <QThread>
#include <fcntl.h>
#include <linux/hidraw.h>
#include <poll.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <unistd.h>


Hid::~Hid() {
    if (fd >= 0)
        ::close(fd);
}

bool Hid::open(const Device &device) {
    if (device.hid.isEmpty()) {
        error = tr("Camera control interface missing. Check the USB cable.");
        return false;
    }
    fd = ::open(QFile::encodeName(device.hid), O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) {
        error = errno == EACCES ? tr("USB controls need permission. Authorize this camera for the current connection or install the Venus udev rule.")
                               : tr("Cannot open camera controls (%1)").arg(QString::fromLocal8Bit(strerror(errno)));
        return false;
    }
    hidraw_devinfo info{};
    char serial[256]{};
    if (::ioctl(fd, HIDIOCGRAWINFO, &info) < 0 || info.vendor != 0x3547 || info.product != 0x0501
        || ::ioctl(fd, HIDIOCGRAWUNIQ(sizeof(serial)), serial) < 0 || QString::fromUtf8(serial) != device.serial
        || !Device::discover().contains(device)) {
        error = tr("Camera changed. Reconnect and try again.");
        return false;
    }
    // Each operation holds a lock just through its readback. A terminal
    // command and a window starting together can share the camera in turn.
    QDeadlineTimer deadline(2400);
    int delay = 15;
    while (flock(fd, LOCK_EX | LOCK_NB) < 0) {
        if ((errno != EWOULDBLOCK && errno != EINTR) || deadline.hasExpired()) {
            error = tr("Camera controls busy. Close the other instance and retry.");
            return false;
        }
        QThread::msleep(delay);
        delay = qMin(100, delay * 2);
    }
    return true;
}

bool Hid::send(const QByteArray &data) {
    if (data.size() != 1024 || data[0] != 5 || ::write(fd, data.constData(), data.size()) != data.size()) {
        error = tr("USB write failed. Check the camera connection.");
        return false;
    }
    return true;
}

QByteArray Hid::receive(int timeoutMs) {
    pollfd pfd{fd, POLLIN, 0};
    int n = ::poll(&pfd, 1, timeoutMs);
    if (!n || (n < 0 && errno == EINTR))
        return {};
    QByteArray bytes(1024, Qt::Uninitialized);
    auto count = n > 0 ? ::read(fd, bytes.data(), bytes.size()) : -1;
    if (count <= 0) {
        if (n > 0 && count < 0 && (errno == EAGAIN || errno == EINTR))
            return {};
        error = tr("Camera disconnected");
        return {};
    }
    bytes.truncate(count);
    return bytes;
}
