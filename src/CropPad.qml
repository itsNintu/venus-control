import QtQuick
import QtQuick.Layouts

RowLayout {
    id: framing
    required property var crop
    readonly property real sourceWidth: crop.baseWidth || 1
    readonly property real sourceHeight: crop.baseHeight || 1
    readonly property real cx: (crop.cx || 0) / sourceWidth
    readonly property real cy: (crop.cy || 0) / sourceHeight
    readonly property bool zoomed: crop.digitalZoom > 1 && crop.enable === 1
    readonly property bool ready: zoomed && (!backend.busy || backend.cropPending)
    readonly property bool tight: width < 425
    spacing: tight ? 14 : 21
    function focusMap() {
        map.forceActiveFocus(Qt.ShortcutFocusReason)
    }
    function move(dx: int, dy: int) {
        if (ready)
            backend.place("crop", cx + dx * 0.025, cy + dy * 0.025)
    }
    function center() {
        if (ready)
            backend.place("crop", 0.5, 0.5)
    }

    Rectangle {
        id: map
        objectName: "cropMap"
        Layout.fillWidth: true
        Layout.maximumWidth: 398
        implicitHeight: Math.round(width * 9 / 16)
        LayoutMirroring.enabled: false
        LayoutMirroring.childrenInherit: true
        color: theme.background
        border.color: Qt.alpha(theme.foreground, activeFocus && framing.zoomed ? 0.65 : 0.17)
        radius: Math.min(theme.radius, 5)
        activeFocusOnTab: framing.zoomed
        Accessible.name: strings.t("Digital framing")
        Accessible.description: strings.t("Click or drag to reposition the crop.")
        Accessible.role: Accessible.Pane
        Keys.onLeftPressed: framing.move(-1, 0)
        Keys.onRightPressed: framing.move(1, 0)
        Keys.onUpPressed: framing.move(0, -1)
        Keys.onDownPressed: framing.move(0, 1)
        Keys.onPressed: event => {
            if (event.key === Qt.Key_Home) {
                framing.center()
                event.accepted = true
            }
        }
        Repeater {
            model: 5
            Item {
                required property int index
                anchors.fill: parent
                Rectangle {
                    x: Math.round(parent.width * (parent.index + 1) / 6)
                    width: 1
                    height: parent.height
                    color: Qt.alpha(theme.foreground, parent.index === 2 ? 0.16 : 0.075)
                }
                Rectangle {
                    y: Math.round(parent.height * (parent.index + 1) / 6)
                    width: parent.width
                    height: 1
                    color: Qt.alpha(theme.foreground, parent.index === 2 ? 0.16 : 0.075)
                }
            }
        }
        Rectangle {
            id: region
            objectName: "cropRegion"
            width: parent.width * ((framing.crop.cw || 1) / framing.sourceWidth)
            height: parent.height * ((framing.crop.ch || 1) / framing.sourceHeight)
            x: Math.max(0, Math.min(parent.width - width,
                (pad.dragging ? pad.mouseX - pad.offsetX : parent.width * framing.cx) - width / 2))
            y: Math.max(0, Math.min(parent.height - height,
                (pad.dragging ? pad.mouseY - pad.offsetY : parent.height * framing.cy) - height / 2))
            color: framing.zoomed ? Qt.alpha(theme.foreground, pad.dragging ? 0.20 : 0.105) : "transparent"
            border.color: framing.zoomed ? theme.foreground : Qt.alpha(theme.foreground, 0.24)
            radius: Math.min(theme.radius, 4)
            Repeater {
                model: 4
                Item {
                    required property int index
                    width: 11; height: 11
                    x: index % 2 === 0 ? 0 : parent.width - width
                    y: index < 2 ? 0 : parent.height - height
                    rotation: [0, 90, 270, 180][index]
                    Rectangle { width: parent.width; height: 2; color: framing.zoomed ? theme.foreground : Qt.alpha(theme.foreground, 0.6) }
                    Rectangle { height: parent.height; width: 2; color: framing.zoomed ? theme.foreground : Qt.alpha(theme.foreground, 0.6) }
                }
            }
            Glyph {
                anchors.centerIn: parent
                name: "plus"
                implicitWidth: 21
                ink: Qt.alpha(theme.foreground, framing.zoomed ? 0.98 : 0.65)
            }
        }
        MouseArea {
            id: pad
            objectName: "cropPad"
            enabled: framing.zoomed
            anchors.fill: parent
            cursorShape: dragging ? Qt.ClosedHandCursor : overCrop ? Qt.OpenHandCursor : Qt.CrossCursor
            hoverEnabled: true
            preventStealing: true
            // MouseArea.pressed changes before the press/release handlers.
            // Switch sources only after the grab offset or drop is ready.
            property bool dragging: false
            property real offsetX: 0
            property real offsetY: 0
            readonly property bool overCrop: Math.abs(mouseX - framing.cx * width) <= region.width / 2
                && Math.abs(mouseY - framing.cy * height) <= region.height / 2
            onPressed: mouse => {
                if (!framing.ready) {
                    mouse.accepted = false
                    return
                }
                map.forceActiveFocus(Qt.MouseFocusReason)
                offsetX = overCrop ? mouse.x - framing.cx * width : 0
                offsetY = overCrop ? mouse.y - framing.cy * height : 0
                dragging = true
            }
            onReleased: mouse => {
                if (dragging && framing.ready)
                    backend.place("crop", (mouse.x - offsetX) / width, (mouse.y - offsetY) / height)
                dragging = false
            }
            onCanceled: dragging = false
            onVisibleChanged: if (!visible) dragging = false
            onEnabledChanged: if (!enabled) dragging = false
        }
    }
    GridLayout {
        LayoutMirroring.enabled: false
        LayoutMirroring.childrenInherit: true
        columnSpacing: 4
        rowSpacing: 4
        columns: 3
        Repeater {
            model: [
                [0, -1, 180, strings.t("Move up"), "cropUp"],
                [-1, 0, 90, strings.t("Move left"), "cropLeft"],
                [0, 0, 0, strings.t("Center"), "cropCenter"],
                [1, 0, -90, strings.t("Move right"), "cropRight"],
                [0, 1, 0, strings.t("Move down"), "cropDown"]
            ]
            PanelButton {
                id: arrow
                required property var modelData
                required property int index
                Layout.row: 1 + modelData[1]
                Layout.column: 1 + modelData[0]
                objectName: modelData[4]
                implicitWidth: framing.tight ? 35 : 39
                implicitHeight: implicitWidth
                hint: modelData[3]
                enabled: framing.zoomed
                autoRepeat: index !== 2
                autoRepeatInterval: 170
                autoRepeatDelay: 390
                contentItem: Glyph {
                    name: arrow.index === 2 ? "target" : "chevron-down"
                    rotation: arrow.modelData[2]
                    size: theme.font.title + 3
                }
                onClicked: index === 2 ? framing.center() : framing.move(modelData[0], modelData[1])
            }
        }
    }
}
