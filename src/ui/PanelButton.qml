import QtQuick
import QtQuick.Controls

Button {
    id: action
    property bool primary: false
    property bool plain: false
    property bool selected: false
    property string symbol: ""
    property int symbolSize: theme.font.title
    property string hint: ""
    property int typeSize: theme.font.small
    property color ink: theme.foreground
    readonly property int gap: Math.round(6 * theme.scale)
    implicitHeight: Math.max(typeSize + 14, Math.round(36 * theme.scale))
    implicitWidth: Math.max(implicitHeight, contentItem.implicitWidth + (text ? 20 : 10))
    topInset: 0
    bottomInset: 0
    padding: 0
    topPadding: 0
    bottomPadding: 0
    leftPadding: 3
    rightPadding: 3
    hoverEnabled: true
    opacity: enabled ? 1 : 0.36
    Accessible.name: text || hint
    Accessible.role: Accessible.Button
    HoverHandler { cursorShape: Qt.PointingHandCursor }
    ToolTip.visible: hovered && hint !== ""
    ToolTip.delay: 550
    // A preset name can include markup characters. The shared tooltip uses
    // Qt AutoText, so always escape it when it contains an opening tag.
    ToolTip.text: hint.includes("<") ? "<span>" + hint.replace(/&/g, "&amp;").replace(/</g, "&lt;") + "</span>" : hint
    background: Rectangle {
        radius: Math.min(6, theme.radius)
        color: Qt.alpha(theme.foreground, action.down ? 0.25 : action.selected || action.primary
                        ? action.hovered ? 0.22 : 0.18 : action.hovered ? 0.08 : 0)
        border.width: action.visualFocus ? 2 : action.plain ? 0 : 1
        border.color: action.visualFocus ? theme.foreground : Qt.alpha(theme.foreground, action.hovered ? 0.65 : 0.4)
    }
    contentItem: Item {
        property color color: action.ink
        implicitWidth: caption.implicitWidth + (mark.visible ? mark.width + (action.text ? action.gap : 0) : 0)
        implicitHeight: Math.max(caption.implicitHeight, mark.height)
        Row {
            anchors.centerIn: parent
            spacing: action.gap
            Glyph {
                id: mark
                anchors.verticalCenter: parent.verticalCenter
                name: action.symbol
                ink: action.ink
                width: action.symbolSize
                height: width
            }
            Text {
                id: caption
                visible: !!action.text
                width: Math.max(0, Math.min(implicitWidth, action.availableWidth - (mark.visible ? mark.width + action.gap : 0)))
                anchors.verticalCenter: parent.verticalCenter
                text: action.text
                textFormat: Text.PlainText
                elide: Text.ElideRight
                color: action.ink
                font.family: "monospace"
                font.pixelSize: action.typeSize
            }
        }
    }
}
