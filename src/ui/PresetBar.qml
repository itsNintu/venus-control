import QtQuick
import QtQuick.Layouts

RowLayout {
    id: bar
    signal save(int slot)
    spacing: Math.round(6 * theme.scale)
    uniformCellSizes: true
    Repeater {
        model: 3
        Rectangle {
            id: tile
            required property int index
            readonly property string name: backend.presets[index] || ""
            readonly property bool filled: name.length > 0
            readonly property bool matches: filled && backend.matches[index]
            Layout.fillWidth: true
            Layout.preferredWidth: 1
            implicitHeight: Math.round(36 * theme.scale)
            radius: Math.min(6, theme.radius)
            color: Qt.alpha(theme.foreground, load.down ? 0.22 : matches ? 0.18 : load.hovered ? 0.08 : 0)
            border.color: load.visualFocus ? theme.foreground : Qt.alpha(theme.foreground, 0.4)
            border.width: load.visualFocus ? 2 : 1
            PanelButton {
                id: load
                objectName: "preset" + tile.index
                anchors.fill: parent
                anchors.rightMargin: update.visible ? update.width : 0
                enabled: backend.online && !backend.busy
                text: tile.name || strings.t("Preset %1").arg(tile.index + 1)
                symbol: tile.filled ? "" : "plus"
                hint: (tile.filled ? strings.t("Recall %1").arg(tile.name) : strings.t("Save current settings"))
                      + "  ·  " + (tile.filled ? "" : "Ctrl+") + (tile.index + 1)
                Accessible.name: strings.t("Preset %1").arg(tile.index + 1) + " · " + hint
                Accessible.selected: tile.matches
                onClicked: tile.filled ? backend.recall(tile.index + 1) : bar.save(tile.index + 1)
                background: Item {}
                leftPadding: 6
                rightPadding: 6
            }
            PanelButton {
                id: update
                objectName: "update" + tile.index
                visible: tile.filled
                enabled: backend.online && !backend.busy
                anchors.right: parent.right
                anchors.rightMargin: 1
                anchors.verticalCenter: parent.verticalCenter
                width: Math.round(25 * theme.scale)
                height: parent.height - 2
                plain: true
                symbol: "pencil"
                symbolSize: theme.font.body
                ink: Qt.alpha(theme.foreground, hovered ? 1 : 0.62)
                hint: strings.t("Replace…") + "  ·  Ctrl+" + (tile.index + 1)
                Accessible.name: strings.t("Replace") + " " + tile.name
                onClicked: bar.save(tile.index + 1)
            }
        }
    }
}
