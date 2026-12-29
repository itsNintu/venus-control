#pragma once
#include <QObject>
#include <QProcess>

// The camera core beside this program, and the lines it exchanges with the
// shared client in ui/Client.qml. The desktop host knows nothing about cameras.
class Helper final : public QObject {
    Q_OBJECT
    Q_PROPERTY(bool running READ running NOTIFY runningChanged)
    Q_PROPERTY(bool demo READ demo CONSTANT)
public:
    explicit Helper(bool demo, QObject *parent = nullptr);
    ~Helper() override;
    bool running() const { return m_process.state() != QProcess::NotRunning; }
    bool demo() const { return m_demo; }
    Q_INVOKABLE void start();
    Q_INVOKABLE void write(const QString &line);
    Q_INVOKABLE void stop();
signals:
    void runningChanged();
    void line(const QString &text);
    void exited();
private:
    void read();
    QProcess m_process;
    bool m_demo;
};
