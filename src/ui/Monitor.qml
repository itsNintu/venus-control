import QtQuick

// Use the exact video bounds for hit testing. Camera coordinates stay physical
// even if the panel text and the rest of the controls read right to left.
Item {
    id: monitor
    required property bool focusEnabled
    required property bool grid
    property var c: backend.controls
    readonly property bool canFocus: focusEnabled && c.spot?.enable === 1 && c.face?.cur !== 1
    visible: preview.live
    height: width * 9 / 16
    clip: true
    LayoutMirroring.enabled: false
    LayoutMirroring.childrenInherit: true
    Component.onCompleted: {
        preview.parent = monitor
        preview.anchors.fill = monitor
        preview.z = -1
    }
    Item {
        anchors.fill: parent
        visible: monitor.grid
        Repeater {
            model: 2
            Item {
                required property int index
                anchors.fill: parent
                Rectangle { width: 1; height: parent.height; x: Math.round(parent.width * (parent.index + 1) / 3); color: "#88ffffff" }
                Rectangle { height: 1; width: parent.width; y: Math.round(parent.height * (parent.index + 1) / 3); color: "#88ffffff" }
            }
        }
    }
    MouseArea {
        objectName: "focusPad"
        anchors.fill: parent
        enabled: monitor.canFocus
        cursorShape: Qt.CrossCursor
        onClicked: mouse => { if (!backend.busy) backend.place("spot", mouse.x / width, mouse.y / height) }
    }
    Rectangle {
        visible: monitor.canFocus
        x: parent.width * (monitor.c.spot?.centerX ?? 0) / (monitor.c.spot?.baseWidth ?? 1) - width / 2
        y: parent.height * (monitor.c.spot?.centerY ?? 0) / (monitor.c.spot?.baseHeight ?? 1) - height / 2
        width: 42; height: 42; radius: theme.radius
        color: "transparent"
        border.color: "white"; border.width: 2
        Rectangle {
            anchors.fill: parent
            anchors.margins: -1
            color: "transparent"
            border.color: "#a0000000"
            radius: parent.radius
        }
    }
}
