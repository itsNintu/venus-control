#include "preview.h"
#include "backend.h"

#include <QElapsedTimer>
#include <QFile>
#include <QPainter>
#include <QScopeGuard>
#include <QVideoFrame>
#include <QtConcurrent/QtConcurrentRun>
#include <algorithm>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <utility>

// Preview reads the selected stream format and never touches audio.
QImage decodeFrame(const v4l2_pix_format &fmt, const uchar *bytes, size_t size) {
    if (!bytes || !size || size > 64 * 1024 * 1024 || fmt.width > 4096 || fmt.height > 4096
        || !fmt.width || !fmt.height || fmt.width % 2 || fmt.height % 2)
        return {};
    if (fmt.pixelformat == V4L2_PIX_FMT_MJPEG)
        return QImage::fromData(bytes, int(size), "JPEG");
    bool nv12 = fmt.pixelformat == V4L2_PIX_FMT_NV12;
    if (!nv12 && fmt.pixelformat != V4L2_PIX_FMT_YUYV)
        return {};
    int w = int(fmt.width), h = int(fmt.height);
    int row = nv12 ? w : w * 2;
    if (int(fmt.bytesperline) < row
        || size < size_t(fmt.bytesperline) * (nv12 ? h * 3 / 2 : h))
        return {};
    QVideoFrameFormat format(QSize(w, h), nv12 ? QVideoFrameFormat::Format_NV12 : QVideoFrameFormat::Format_YUYV);
    format.setColorSpace(fmt.colorspace == V4L2_COLORSPACE_REC709 ? QVideoFrameFormat::ColorSpace_BT709
                                                                  : QVideoFrameFormat::ColorSpace_BT601);
    format.setColorRange(fmt.quantization == V4L2_QUANTIZATION_FULL_RANGE ? QVideoFrameFormat::ColorRange_Full
                                                                         : QVideoFrameFormat::ColorRange_Video);
    QVideoFrame frame(format);
    if (!frame.map(QVideoFrame::WriteOnly))
        return {};
    for (int plane = 0; plane < frame.planeCount(); ++plane) {
        for (int y = 0; y < (plane ? h / 2 : h); ++y) {
            memcpy(frame.bits(plane) + y * frame.bytesPerLine(plane), bytes, row);
            bytes += fmt.bytesperline;
        }
    }
    frame.unmap();
    return frame.toImage();
}

void Capture::run() {
    auto fail = [this] {
        error = errno == EBUSY ? tr("Camera in use. Close the other preview or adjust controls without video.")
                               : tr("Preview unavailable (%1)").arg(QString::fromLocal8Bit(strerror(errno)));
    };
    int fd = open(QFile::encodeName(device.video), O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0)
        return fail();
    auto closeFd = qScopeGuard([&] { close(fd); });
    if (!Device::discover().contains(device)) {
        error = tr("Camera disconnected");
        return;
    }
    v4l2_format fmt{};
    fmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (ioctl(fd, VIDIOC_G_FMT, &fmt) < 0)
        return fail();
    v4l2_requestbuffers req{};
    req.count = 4;
    req.type = fmt.type;
    req.memory = V4L2_MEMORY_MMAP;
    if (ioctl(fd, VIDIOC_REQBUFS, &req) < 0)
        return fail();
    QList<std::pair<void *, size_t>> buffers;
    auto unmap = qScopeGuard([&] {
        for (auto [ptr, length] : buffers)
            munmap(ptr, length);
    });
    v4l2_buffer buffer{};
    buffer.type = fmt.type;
    buffer.memory = req.memory;
    for (unsigned i = 0; i < req.count; ++i) {
        buffer.index = i;
        if (ioctl(fd, VIDIOC_QUERYBUF, &buffer) < 0)
            return fail();
        void *ptr = mmap(nullptr, buffer.length, PROT_READ | PROT_WRITE, MAP_SHARED, fd, buffer.m.offset);
        if (ptr == MAP_FAILED)
            return fail();
        buffers.emplaceBack(ptr, buffer.length);
        if (ioctl(fd, VIDIOC_QBUF, &buffer) < 0)
            return fail();
    }
    if (ioctl(fd, VIDIOC_STREAMON, &fmt.type) < 0)
        return fail();
    auto off = qScopeGuard([&] { ioctl(fd, VIDIOC_STREAMOFF, &fmt.type); });
    QElapsedTimer lastFrame, throttle;
    lastFrame.start();
    while (!isInterruptionRequested()) {
        if (lastFrame.elapsed() > 4500) {
            error = tr("No video received. Check the USB connection.");
            return;
        }
        pollfd pfd{fd, POLLIN, 0};
        int n = poll(&pfd, 1, 100);
        if (n == 0 || (n < 0 && errno == EINTR))
            continue;
        if (n < 0 || ioctl(fd, VIDIOC_DQBUF, &buffer) < 0) {
            if (errno == EAGAIN || errno == EINTR)
                continue;
            return fail();
        }
        if (buffer.index < buffers.size() && buffer.bytesused <= buffers.at(buffer.index).second
            && !(buffer.flags & V4L2_BUF_FLAG_ERROR) && !pending && (!throttle.isValid() || throttle.elapsed() >= 29)) {
            throttle.start();
            QImage image = decodeFrame(fmt.fmt.pix, static_cast<uchar *>(buffers.at(buffer.index).first), buffer.bytesused);
            if (!image.isNull()) {
                lastFrame.start();
                pending = true;
                emit ready(image.width() > 1440 ? image.scaledToWidth(1440) : image);
            }
        }
        if (ioctl(fd, VIDIOC_QBUF, &buffer) < 0)
            return fail();
    }
}

Preview::Preview(Backend &backend) : device(backend.camera()), demo(backend.isDemo()) {
    connect(&backend, &Backend::cameraChanged, this, [this, &backend] {
        pendingMode.clear();
        stop();
        device = backend.camera();
        modes = {};
        emit modesChanged();
        refreshModes();
    });
    connect(&modeTask, &QFutureWatcher<VideoModes>::finished, this, [this] {
        loading = false;
        if (!(queried == device)) {
            refreshModes();
            return;
        }
        modes = modeTask.result();
        const bool restart = resume;
        resume = false;
        emit modesChanged();
        if (restart)
            start();
    });
    refreshModes();
}

void Preview::refreshModes() {
    if (!configuring())
        query({});
}

void Preview::query(const QString &id) {
    if (demo) {
        modes = VideoModes::demo(id, modes.current);
        emit modesChanged();
    } else if (!device.video.isEmpty()) {
        queried = device;
        loading = true;
        emit modesChanged();
        modeTask.setFuture(QtConcurrent::run([camera = device, id] { return VideoModes::run(camera, id); }));
    }
}

void Preview::setResolution(const QString &id) {
    if (configuring() || id.isEmpty() || id == modes.current.id() || id == modes.current.fourcc())
        return;
    if (!modes.formats(modes.current.id()).contains(id)
        && std::none_of(modes.choices.cbegin(), modes.choices.cend(), [&](const auto &item) { return item.id() == id; }))
        return;
    if (!message.isEmpty()) {
        message.clear();
        emit changed();
    }
    if (capture) {
        // Release only our own stream before changing the format. Keep its last
        // frame visible during the switch. Stop or unplug cancels the restart.
        resume = running();
        pendingMode = id;
        capture->requestInterruption();
        emit modesChanged();
    } else {
        query(id);
    }
}

Preview::~Preview() {
    modeTask.waitForFinished();
    if (capture) {
        capture->requestInterruption();
        capture->wait();
        delete capture;
    }
}

void Preview::start() {
    if (capture || (!demo && device.video.isEmpty()))
        return;
    message.clear();
    if (demo) {
        simulated = true;
        frame = QImage(1280, 720, QImage::Format_RGB32);
        QPainter painter(&frame);
        const QList<QColor> bars{"#dbdbdb", "#d0cf4f", "#48c6d0", "#46bf69", "#c557bf", "#de3548", "#4545ba", "#27272a"};
        for (int i = 0; i < bars.size(); ++i) {
            painter.fillRect(160 * i, 0, 160, 570, bars[i]);
            painter.fillRect(160 * i, 570, 160, 150, QColor::fromHsl(0, 0, i * 34));
        }
        painter.end();
        update();
        emit changed();
        emit frameReady(frame);
        return;
    }
    capture = new Capture(device);
    connect(capture, &Capture::ready, this, [this](const QImage &image) {
        if (!running() || capture->isInterruptionRequested())
            return;
        bool first = !live();
        frame = image;
        capture->pending = false;
        update();
        if (first)
            emit changed();
        emit frameReady(frame);
    });
    connect(capture, &Capture::finished, this, [this] {
        if (!capture->isInterruptionRequested())
            message = capture->error;
        capture->deleteLater();
        capture = nullptr;
        if (!pendingMode.isEmpty()) {
            query(std::exchange(pendingMode, {}));
            return;
        }
        frame = {};
        update();
        emit changed();
    });
    capture->start();
    emit changed();
}

void Preview::stop() {
    resume = false;
    simulated = false;
    if (capture)
        capture->requestInterruption();
    message.clear();
    frame = {};
    update();
    emit changed();
}

void Preview::paint(QPainter *painter) {
    if (frame.isNull())
        return;
    QRectF dest(QPointF(), QSizeF(frame.size()).scaled(size(), Qt::KeepAspectRatio));
    dest.moveCenter(boundingRect().center());
    painter->setRenderHint(QPainter::SmoothPixmapTransform);
    painter->drawImage(dest, frame);
}
