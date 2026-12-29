import QtQuick
import QtQuick.Shapes
import "Pixelarticons.js" as Pixelarticons

// Both the native app and Omarchy paint the bundled SVG geometry at
// the current size, without relying on a particular icon font.
Item {
    id: glyph
    property string name: ""
    property color ink: theme.foreground
    property int size: Math.max(1, Math.round(Math.min(width, height)))
    visible: name !== ""
    implicitWidth: theme.font.title
    implicitHeight: implicitWidth
    Accessible.ignored: true
    Shape {
        anchors.centerIn: parent
        width: 24
        height: 24
        scale: glyph.size / 24
        ShapePath {
            fillColor: glyph.ink
            fillRule: ShapePath.WindingFill
            strokeWidth: -1
            PathSvg { path: Pixelarticons.paths[glyph.name] ?? "" }
        }
    }
}
