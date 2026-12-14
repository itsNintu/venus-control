#include "videomodes.h"

#include <QFile>
#include <QJsonArray>
#include <QScopeGuard>
#include <algorithm>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <unistd.h>

QString VideoMode::id() const {
    if (!width || !height || !numerator || !denominator)
        return {};
    return QString("%1x%2@%3").arg(width).arg(height).arg(QString::number(fps(), 'g', 6));
}

QString VideoMode::fourcc() const {
    QString fourcc;
    for (int i = 0; i < 4; ++i)
        fourcc += QChar((format >> (8 * i)) & 255);
    return fourcc;
}

QJsonObject VideoMode::json() const {
    return {{"id", id()}, {"width", int(width)}, {"height", int(height)}, {"fps", fps()}, {"format", fourcc()}};
}

QStringList VideoModes::formats(const QString &id) const {
    QStringList names;
    for (const auto &mode : variants)
        if (mode.id() == id)
            names.append(mode.fourcc());
    return names;
}

QJsonObject VideoModes::json() const {
    QJsonArray modes;
    for (const auto &mode : choices) {
        auto data = mode.json();
        data["formats"] = QJsonArray::fromStringList(formats(mode.id()));
        modes.append(data);
    }
    return {{"current", current.id().isEmpty() ? QJsonObject{} : current.json()}, {"modes", modes}, {"error", error}};
}

namespace {
constexpr auto capture = V4L2_BUF_TYPE_VIDEO_CAPTURE;

VideoMode readMode(const VideoModes::Ioctl &call) {
    v4l2_format fmt{};
    fmt.type = capture;
    v4l2_streamparm params{};
    params.type = capture;
    if (call(VIDIOC_G_FMT, &fmt) < 0 || call(VIDIOC_G_PARM, &params) < 0)
        return {};
    auto &pixels = fmt.fmt.pix;
    auto &period = params.parm.capture.timeperframe;
    return {pixels.width, pixels.height, pixels.pixelformat, period.numerator, period.denominator};
}

// Prefer MJPEG for USB bandwidth, then NV12 for 60 fps. Retain the actual
// format for the current choice, even if an external app selected YUYV.
int priority(unsigned pixelFormat) {
    if (pixelFormat == V4L2_PIX_FMT_MJPEG) return 3;
    if (pixelFormat == V4L2_PIX_FMT_NV12) return 2;
    if (pixelFormat == V4L2_PIX_FMT_YUYV) return 1;
    return 0;
}

QList<VideoMode> enumerate(const VideoModes::Ioctl &call) {
    QList<VideoMode> modes;
    for (unsigned i = 0; i < 32; ++i) {
        v4l2_fmtdesc format{};
        format.type = capture;
        format.index = i;
        if (call(VIDIOC_ENUM_FMT, &format) < 0)
            break;
        if (!priority(format.pixelformat))
            continue;
        for (unsigned j = 0; j < 64; ++j) {
            v4l2_frmsizeenum size{};
            size.index = j;
            size.pixel_format = format.pixelformat;
            if (call(VIDIOC_ENUM_FRAMESIZES, &size) < 0)
                break;
            if (size.type != V4L2_FRMSIZE_TYPE_DISCRETE)
                continue;
            const auto [width, height] = size.discrete;
            if (!width || !height || width > 4096 || height > 4096 || width % 2 || height % 2)
                continue;
            for (unsigned k = 0; k < 64; ++k) {
                v4l2_frmivalenum interval{};
                interval.index = k;
                interval.pixel_format = format.pixelformat;
                interval.width = width;
                interval.height = height;
                if (call(VIDIOC_ENUM_FRAMEINTERVALS, &interval) < 0)
                    break;
                if (interval.type != V4L2_FRMIVAL_TYPE_DISCRETE)
                    continue;
                VideoMode next{width, height, format.pixelformat,
                               interval.discrete.numerator, interval.discrete.denominator};
                if (next.fps() <= 0 || next.fps() > 240)
                    continue;
                if (std::none_of(modes.cbegin(), modes.cend(), [&](const auto &m) {
                    return next.format == m.format && next.id() == m.id();
                }))
                    modes.append(next);
            }
        }
    }
    std::sort(modes.begin(), modes.end(), [](const auto &a, const auto &b) {
        if (a.height != b.height) return a.height < b.height;
        if (a.width != b.width) return a.width < b.width;
        if (a.fps() != b.fps()) return a.fps() < b.fps();
        return priority(a.format) > priority(b.format);
    });
    return modes;
}

// A size/rate request uses the preferred format. A FourCC alone changes
// only the pixel format for the size and rate we just read from the driver.
VideoMode target(VideoModes &result, const QString &requested) {
    for (const auto &mode : std::as_const(result.variants)) {
        if (result.choices.isEmpty() || result.choices.last().id() != mode.id())
            result.choices.append(mode);
    }
    if (result.current.id().isEmpty() || result.choices.isEmpty()) {
        result.error = VideoModes::tr("Cannot read video modes. Check the USB connection.");
        return {};
    }
    if (requested.isEmpty() || result.current.id() == requested)
        return result.current;
    for (const auto &mode : std::as_const(result.variants)) {
        if (mode.id() == requested || (mode.id() == result.current.id() && mode.fourcc() == requested))
            return mode;
    }
    result.error = requested.size() == 4 ? VideoModes::tr("This format is unavailable at the current resolution and frame rate.")
                                         : VideoModes::tr("Unsupported resolution or frame rate.");
    return result.current;
}

enum class Change { Rejected, Partial, Applied };

Change selectMode(const VideoModes::Ioctl &call, const VideoMode &mode) {
    v4l2_format fmt{};
    fmt.type = capture;
    fmt.fmt.pix.width = mode.width;
    fmt.fmt.pix.height = mode.height;
    fmt.fmt.pix.pixelformat = mode.format;
    fmt.fmt.pix.field = V4L2_FIELD_ANY;
    if (call(VIDIOC_S_FMT, &fmt) < 0)
        return Change::Rejected;
    if (fmt.fmt.pix.width != mode.width || fmt.fmt.pix.height != mode.height
        || fmt.fmt.pix.pixelformat != mode.format) {
        errno = EINVAL;
        return Change::Partial;
    }
    // Setting the format can reset the frame rate, so always set it second.
    v4l2_streamparm params{};
    params.type = capture;
    params.parm.capture.timeperframe = {mode.numerator, mode.denominator};
    return call(VIDIOC_S_PARM, &params) == 0 ? Change::Applied : Change::Partial;
}
}

VideoModes VideoModes::negotiate(const Ioctl &call, const QString &requested) {
    VideoModes result;
    result.current = readMode(call);
    result.variants = enumerate(call);
    const auto next = target(result, requested);
    const auto before = result.current;
    if (!result.error.isEmpty() || (before.id() == next.id() && before.format == next.format))
        return result;
    const auto change = selectMode(call, next);
    const int failure = errno;
    result.current = readMode(call);
    if (change != Change::Applied || result.current.id() != next.id() || result.current.format != next.format) {
        // A driver can silently substitute a mode, or accept the size but
        // reject the interval. Undo a partial switch and show actual readback.
        // Never overwrite a different stream when the initial write failed.
        if (change != Change::Rejected && (result.current.id() != before.id() || result.current.format != before.format)) {
            selectMode(call, before);
            result.current = readMode(call);
        }
        result.busy = change != Change::Applied && failure == EBUSY;
        result.error = result.busy ? tr("Camera in use. Stop video in the other app before changing resolution.")
                                   : tr("The camera did not confirm this video mode. Refresh to check.");
    }
    return result;
}

VideoModes VideoModes::run(const Device &camera, const QString &requested) {
    const int flags = requested.isEmpty() ? O_RDONLY : O_RDWR;
    const int fd = open(QFile::encodeName(camera.video), flags | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0)
        return {{}, {}, tr("Cannot open video device (%1)").arg(QString::fromLocal8Bit(strerror(errno)))};
    auto release = qScopeGuard([&] { close(fd); });
    if (!Device::discover().contains(camera))
        return {{}, {}, tr("Camera changed. Reconnect and try again.")};
    if (!requested.isEmpty() && flock(fd, LOCK_EX | LOCK_NB) < 0)
        return {{}, {}, tr("Camera in use. Stop video in the other app before changing resolution."), true};
    return negotiate([fd](unsigned long command, void *arg) {
        int status;
        do {
            status = ioctl(fd, command, arg);
        } while (status < 0 && errno == EINTR);
        return status;
    }, requested);
}

VideoModes VideoModes::demo(const QString &requested, const VideoMode &current) {
    VideoModes result;
    result.variants = {{1920, 1080, V4L2_PIX_FMT_MJPEG, 1, 30}, {1920, 1080, V4L2_PIX_FMT_NV12, 1, 30},
                       {1920, 1080, V4L2_PIX_FMT_YUYV, 1, 30}, {1920, 1080, V4L2_PIX_FMT_NV12, 1, 60},
                       {1920, 1080, V4L2_PIX_FMT_YUYV, 1, 60}, {3840, 2160, V4L2_PIX_FMT_MJPEG, 1, 30},
                       {3840, 2160, V4L2_PIX_FMT_NV12, 1, 30}};
    result.current = current.id().isEmpty() ? result.variants.first() : current;
    result.current = target(result, requested);
    return result;
}
