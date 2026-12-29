#include "helper.h"
#include <QCoreApplication>

// A preview picture is at most 512 KiB of JPEG, written as base64.
static constexpr qint64 longestLine = 1024 * 1024;

Helper::Helper(bool demo, QObject *parent) : QObject(parent), m_process(this), m_demo(demo) {
    m_process.setProcessChannelMode(QProcess::ForwardedErrorChannel);
    connect(&m_process, &QProcess::readyReadStandardOutput, this, &Helper::read);
    connect(&m_process, &QProcess::stateChanged, this, [this](QProcess::ProcessState state) {
        if (state == QProcess::Running)
            return;
        emit runningChanged();
        if (state == QProcess::NotRunning)
            emit exited();
    });
}

// Closing its input lets the core finish a last camera write and then leave.
Helper::~Helper() {
    m_process.disconnect(this);
    if (m_process.state() != QProcess::NotRunning) {
        m_process.write("close\n");
        m_process.closeWriteChannel();
        if (!m_process.waitForFinished(2500)) {
            m_process.kill();
            m_process.waitForFinished(200);
        }
    }
}

void Helper::start() {
    if (m_process.state() == QProcess::NotRunning)
        m_process.start(QCoreApplication::applicationDirPath() + "/venusctl",
                        {m_demo ? QStringLiteral("demo") : QStringLiteral("watch")});
}

void Helper::write(const QString &line) {
    if (m_process.state() != QProcess::NotRunning)
        m_process.write(line.toUtf8() + '\n');
}

void Helper::stop() {
    m_process.terminate();
}

void Helper::read() {
    while (m_process.canReadLine()) {
        QByteArray text = m_process.readLine();
        text.chop(1);
        if (text.size() <= longestLine)
            emit line(QString::fromUtf8(text));
    }
    // Only a broken program writes this much without ending a line.
    if (m_process.bytesAvailable() > 2 * longestLine)
        m_process.kill();
}
