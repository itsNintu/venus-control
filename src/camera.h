#pragma once

#include "controls.h"
#include "hid.h"

struct Result {
    QJsonObject state;
    QString error;
    bool uncertain = false;
};

class Camera {
    Q_DECLARE_TR_FUNCTIONS(Camera)
public:
    static Result run(const Device &device, const QJsonObject &state = {}, const QJsonObject &patch = {});
    static Result zoomInfo(const Device &device);
    static QJsonObject details(const Device &device);
    static QJsonObject describe(const QJsonArray &data);
    static QJsonObject demoDetails();
    static Result demo(const QJsonObject &state = {}, const QJsonObject &patch = {});
private:
    Result apply(const QJsonObject &state, QJsonObject patch);
    Hid channel;
    QString error;
    bool send(int type, int id, const QJsonArray &objects);
    QJsonArray query(const QJsonArray &request);
    QJsonObject read(const QStringList &keys);
};
