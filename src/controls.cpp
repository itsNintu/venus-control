#include "controls.h"

#include <QMap>
#include <cmath>

const QMap<QString, int> Controls::ids{
    {"aperture", 560}, {"spot", 563}, {"flicker", 564}, {"shutter", 565}, {"zoom", 566},
    {"iso", 567}, {"wb", 570}, {"ev", 571}, {"contrast", 572}, {"saturation", 573},
    {"sharpness", 574}, {"lock", 578}, {"face", 579}, {"tone", 582}, {"crop", 585}
};

namespace {
bool inRange(QJsonValue val, double low, double high) {
    return val.isDouble() && val.toDouble() >= low && val.toDouble() <= high;
}

bool integer(QJsonValue val, int low, int high) {
    return inRange(val, low, high) && val.toDouble() == val.toInt();
}

bool valid(const QString &key, const QJsonObject &raw) {
    if (key == "face")
        return integer(raw["cur"], 0, 1);
    if (!integer(raw["enable"], 1, 2))
        return false;
    if (key == "crop" || key == "spot") {
        if (!integer(raw["baseWidth"], 1, 16384) || !integer(raw["baseHeight"], 1, 16384))
            return false;
        int width = raw["baseWidth"].toInt(), height = raw["baseHeight"].toInt();
        if (key == "crop")
            return integer(raw["cw"], 1, width) && integer(raw["ch"], 1, height)
                && integer(raw["cx"], 0, width) && integer(raw["cy"], 0, height)
                && inRange(raw["digitalZoom"], 1, 4.001);
        auto box = raw["list"].toArray().at(0).toObject();
        return integer(raw["centerX"], 0, width) && integer(raw["centerY"], 0, height)
            && integer(box["width"], 1, width) && integer(box["height"], 1, height)
            && raw["lock"].isBool() && raw["enableLock"].isDouble();
    }
    if (key == "tone") {
        auto list = raw["list"].toArray();
        if (list.isEmpty() || list.size() > 24 || !raw["open"].isBool())
            return false;
        for (const auto &item : list) {
            QJsonObject entry = item.toObject();
            if (!inRange(entry["color"], 0, 4294967295.) || !integer(entry["phase"], -100, 100)
                || !integer(entry["saturation"], -100, 100) || !integer(entry["value"], -100, 100))
                return false;
        }
        return true;
    }
    if (!integer(raw["isAuto"], 0, 2))
        return false;
    if (raw["list"].isArray()) {
        QJsonArray list = raw["list"].toArray();
        if (list.isEmpty() || list.size() > 512 || !integer(raw["cur"], 0, list.size() - 1))
            return false;
        for (const auto &option : list)
            if (!option.isString() || option.toString().size() > 64)
                return false;
        return true;
    }
    return inRange(raw["min"], -1e6, 1e6) && inRange(raw["max"], -1e6, 1e6)
        && inRange(raw["step"], 0.00001, 1e6) && raw["min"].toDouble() < raw["max"].toDouble()
        && inRange(raw["cur"], raw["min"].toDouble(), raw["max"].toDouble());
}
}

QJsonObject Controls::unpack(const QJsonArray &data) {
    QJsonObject result;
    for (const auto &value : data) {
        auto raw = value.toObject();
        QString key = ids.key(raw["cmd"].toInt(-1));
        if (key.isEmpty() || !valid(key, raw))
            continue;
        if (key == "face")
            raw["enable"] = 1;
        raw.remove("cmdDes");
        result[key] = raw;
    }
    return result;
}

QJsonObject Controls::subset(const QJsonObject &state, const QStringList &keys) {
    QJsonObject result;
    for (const auto &key : keys)
        if (state.contains(key))
            result[key] = state.value(key);
    return result;
}

QJsonObject Controls::snapshot(const QJsonObject &state) {
    QJsonObject result;
    for (const auto &key : state.keys()) {
        QJsonObject raw = state[key].toObject();
        if (key == "crop") {
            result[key] = subset(raw, {"cx", "cy", "cw", "ch", "digitalZoom"});
        } else if (key == "spot") {
            result[key] = subset(raw, {"centerX", "centerY"});
        } else if (key == "tone") {
            QJsonArray list;
            for (const auto &value : raw["list"].toArray())
                list.append(subset(value.toObject(), {"color", "phase", "saturation", "value"}));
            result[key] = QJsonObject{{"open", raw["open"]}, {"list", list}};
        } else {
            result[key] = subset(raw, {"cur", "isAuto"});
        }
    }
    return result;
}

QJsonObject Controls::change(const QJsonObject &state, const QString &key, double value, int automatic) {
    QJsonObject setting = subset(state[key].toObject(), {"cur", "isAuto"});
    setting["cur"] = value;
    if (automatic != -1)
        setting["isAuto"] = automatic;
    return {{key, setting}};
}

QJsonObject Controls::position(const QJsonObject &state, const QString &key, double x, double y) {
    const auto raw = state[key].toObject();
    const bool crop = key == "crop";
    auto setting = snapshot({{key, raw}})[key].toObject();
    auto box = raw["list"].toArray().at(0).toObject();
    auto axis = [](double fraction, int base, int size) {
        int half = size / 2;
        return qBound(half, qRound(qBound(0., fraction, 1.) * base), base - half);
    };
    setting[crop ? "cx" : "centerX"] =
        axis(x, raw["baseWidth"].toInt(), crop ? raw["cw"].toInt() : box["width"].toInt());
    setting[crop ? "cy" : "centerY"] =
        axis(y, raw["baseHeight"].toInt(), crop ? raw["ch"].toInt() : box["height"].toInt());
    return {{key, setting}};
}

QJsonObject Controls::tone(const QJsonObject &state, int index, const QString &channel, int value) {
    auto setting = snapshot({{"tone", state["tone"]}})["tone"].toObject();
    auto list = setting["list"].toArray();
    if (channel == "open") {
        setting["open"] = bool(value);
    } else if (index >= 0 && index < list.size()) {
        auto item = list.at(index).toObject();
        item[channel] = value;
        list[index] = item;
        setting["list"] = list;
    }
    return {{"tone", setting}};
}

QJsonArray Controls::commands(const QJsonObject &state, const QJsonObject &patch, QString &error) {
    error.clear();
    QJsonArray result;
    auto current = snapshot(state);
    QStringList keys = patch.keys();
    // Apply exposure lock last when locking and first when unlocking.
    if (keys.removeOne("lock")) {
        if (patch["lock"].toObject()["cur"].toInt())
            keys.append("lock");
        else
            keys.prepend("lock");
    }
    for (const auto &key : keys) {
        QJsonObject raw = state[key].toObject();
        auto desired = patch[key].toObject();
        error = tr("Invalid or unavailable camera control (%1)").arg(key);
        if (!ids.contains(key) || !state.contains(key) || desired.isEmpty()
            || desired.keys() != current[key].toObject().keys())
            return {};
        if (current[key] == patch[key] || (key == "zoom" && patch.contains("crop")))
            continue;
        if (raw["enable"].toInt() != 1 && !(key == "ev" && (patch.contains("iso") || patch.contains("shutter")
                || patch.contains("flicker"))))
            return {};
        QJsonObject cmd{{"cmd", ids[key]}};
        if (key == "spot") {
            if (state["face"].toObject()["cur"].toInt() == 1 && patch["face"].toObject()["cur"].toInt(-1) != 0) {
                error = tr("Turn off face tracking to place the focus point.");
                return {};
            }
            cmd = subset(raw, {"cmd", "baseHeight", "baseWidth", "lock", "enableLock", "errCode"});
            if (!integer(desired["centerX"], 0, raw["baseWidth"].toInt())
                || !integer(desired["centerY"], 0, raw["baseHeight"].toInt()))
                return {};
            cmd["centerX"] = desired["centerX"];
            cmd["centerY"] = desired["centerY"];
        } else if (key == "crop") {
            cmd = subset(raw, {"cmd", "enable", "baseHeight", "baseWidth"});
            for (const auto &field : desired.keys())
                cmd[field] = desired[field];
            if (!valid(key, cmd))
                return {};
            double zoom = cmd["digitalZoom"].toDouble();
            for (auto axis : {"x", "y"}) {
                bool horizontal = axis[0] == 'x';
                int total = cmd[horizontal ? "baseWidth" : "baseHeight"].toInt();
                int size = cmd[horizontal ? "cw" : "ch"].toInt();
                int center = cmd[horizontal ? "cx" : "cy"].toInt();
                if (std::abs(total / zoom - size) > 3 || center < size / 2 || center > total - size / 2)
                    return {};
            }
        } else if (key == "tone") {
            cmd = subset(raw, {"cmd", "enable", "color"});
            auto items = raw["list"].toArray(), changes = desired["list"].toArray();
            if (items.size() != changes.size())
                return {};
            for (int i = 0; i < items.size(); ++i) {
                auto item = items.at(i).toObject(), edit = changes.at(i).toObject();
                if (item["color"] != edit["color"])
                    return {};
                for (auto channel : {"phase", "saturation", "value"})
                    item[channel] = edit.value(channel);
                items[i] = item;
            }
            cmd["list"] = items;
            cmd["open"] = desired["open"];
            if (!valid(key, cmd))
                return {};
        } else {
            if (raw.contains("isAuto")) {
                if (raw["isAuto"].toInt() == 2 ? desired["isAuto"].toInt(-1) != 2 : !integer(desired["isAuto"], 0, 1))
                    return {};
                cmd["isAuto"] = desired["isAuto"];
                raw["isAuto"] = desired["isAuto"];
            }
            cmd["cur"] = desired["cur"];
            raw["cur"] = desired["cur"];
            if (!valid(key, raw))
                return {};
        }
        result.append(cmd);
    }
    error.clear();
    return result;
}

QStringList Controls::affected(const QJsonObject &patch) {
    QStringList keys = patch.keys();
    if (keys.contains("zoom") || keys.contains("crop"))
        keys << "zoom" << "crop";
    if (keys.contains("shutter") || keys.contains("iso") || keys.contains("lock")
        || keys.contains("flicker") || keys.contains("aperture"))
        keys << "shutter" << "iso" << "lock" << "ev" << "aperture";
    if (keys.contains("face"))
        keys << "spot";
    keys.removeDuplicates();
    return keys;
}

QStringList Controls::mismatches(const QJsonObject &state, const QJsonObject &patch) {
    auto actual = snapshot(state);
    QStringList keys;
    for (const auto &key : patch.keys()) {
        auto one = actual[key].toObject(), desired = patch[key].toObject();
        if (one == desired)
            continue;
        // Automatic measurements can move between the write and its verification.
        if (desired["isAuto"].toInt(-1) == 0 && one["isAuto"].toInt(-1) == 0)
            continue;
        if (key == "crop" && !one.isEmpty() && std::abs(one["cx"].toInt() - desired["cx"].toInt()) <= 2
            && std::abs(one["cy"].toInt() - desired["cy"].toInt()) <= 2
            && std::abs(one["digitalZoom"].toDouble() - desired["digitalZoom"].toDouble()) < .001)
            continue;
        if (one.contains("cur") && one["isAuto"] == desired["isAuto"]
            && std::abs(one["cur"].toDouble() - desired["cur"].toDouble()) < .0001)
            continue;
        keys.append(key);
    }
    return keys;
}
